use super::*;

fn occupied_count(store: &ProjectStore) -> u64 {
    store.slots.iter().filter(|s| !s.tombstone).count() as u64
}

fn pending_uncertain_count(store: &ProjectStore) -> u64 {
    store
        .slots
        .iter()
        .filter(|s| {
            !s.tombstone
                && s.materialized
                && matches!(
                    s.delivery,
                    DeliveryState::Pending | DeliveryState::Uncertain
                )
        })
        .count() as u64
}

fn is_settled(slot: &SlotRecord) -> bool {
    matches!(
        slot.delivery,
        DeliveryState::Delivered | DeliveryState::Presented
    ) && !slot.episode_open
}

fn is_settled_but_open(slot: &SlotRecord) -> bool {
    matches!(
        slot.delivery,
        DeliveryState::Delivered | DeliveryState::Presented
    ) && slot.episode_open
}

fn retention_cutoff(at: SystemTime) -> Option<SystemTime> {
    at.checked_sub(Duration::from_secs(candidate_retention_hours() * 3600))
}

fn compact_into_tombstone(slot: &mut SlotRecord, now: SystemTime) {
    slot.watermark = slot
        .candidate
        .take()
        .and_then(|candidate| match candidate.key {
            UsageNoticeKey::ReadHealth {
                project_id,
                source_binding,
                normalized_reason,
                failure_episode_id,
            } => Some(Watermark {
                project_id,
                source_binding,
                normalized_reason,
                failure_episode_id,
                compacted_at: now,
            }),
            _ => None,
        });
    slot.tombstone = true;
    slot.materialized = false;
}

fn compact_one(store: &mut ProjectStore, now: SystemTime) -> bool {
    let mut expired: Vec<usize> = Vec::new();
    if let Some(cutoff) = retention_cutoff(now) {
        for (idx, slot) in store.slots.iter().enumerate() {
            if slot.tombstone || !is_settled(slot) {
                continue;
            }
            if slot.episode_ended_at.is_some_and(|ended| ended < cutoff) {
                expired.push(idx);
            }
        }
    }
    let pick = if let Some(idx) = expired
        .into_iter()
        .max_by_key(|i| store.slots[*i].episode_ended_at)
    {
        idx
    } else {
        let mut settled: Vec<usize> = store
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.tombstone && is_settled(s))
            .map(|(i, _)| i)
            .collect();
        settled.sort_by_key(|i| store.slots[*i].settled_at);
        match settled.first().copied() {
            Some(i) => i,
            None => return false,
        }
    };
    let compacted = compact_slot(store, pick, now);
    retire_watermarks(store);
    compacted
}

fn compact_slot(store: &mut ProjectStore, pick: usize, now: SystemTime) -> bool {
    let compacted_key = match store.slots.get_mut(pick) {
        Some(slot) => {
            compact_into_tombstone(slot, now);
            slot_ident(slot).map(|(_, binding, reason, episode)| {
                (binding.to_string(), reason.to_string(), episode.to_string())
            })
        }
        None => return false,
    };
    if let Some((binding, reason, episode)) = compacted_key {
        let key = (binding.clone(), reason);
        let ended = store.slots.get(pick).is_some_and(|slot| !slot.episode_open);
        if store
            .open_episodes
            .get(&key)
            .is_some_and(|open| (open.closed || ended) && open.failure_episode_id == episode)
        {
            store.open_episodes.remove(&key);
        }
        let still_live = store.slots.iter().any(|slot| {
            !slot.tombstone && slot_ident(slot).is_some_and(|ident| ident.1 == binding.as_str())
        });
        if !still_live {
            store.bindings.remove(&binding);
        }
    }
    store.compacted = store.compacted.saturating_add(1);
    true
}

fn retire_watermarks(store: &mut ProjectStore) {
    let cap = candidate_store_cap() as usize;
    loop {
        let tombstones: Vec<usize> = store
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.tombstone)
            .map(|(index, _)| index)
            .collect();
        if tombstones.len() <= cap {
            break;
        }
        let mut ordered = tombstones;
        ordered.sort_by(|a, b| {
            let left = store.slots[*a]
                .watermark
                .as_ref()
                .map(|w| w.compacted_at)
                .unwrap_or(UNIX_EPOCH);
            let right = store.slots[*b]
                .watermark
                .as_ref()
                .map(|w| w.compacted_at)
                .unwrap_or(UNIX_EPOCH);
            left.cmp(&right)
                .then_with(|| store.slots[*a].slot.cmp(&store.slots[*b].slot))
        });
        let pick = ordered.into_iter().find(|index| {
            let episode = slot_ident(&store.slots[*index]).map(|ident| ident.3.to_string());
            !store
                .open_episodes
                .values()
                .any(|open| !open.closed && Some(&open.failure_episode_id) == episode.as_ref())
        });
        let Some(index) = pick else {
            break;
        };
        store.slots.remove(index);
    }
}

fn settled_but_open_saturation(store: &ProjectStore) -> bool {
    let mut seen = false;
    for slot in store.slots.iter().filter(|s| !s.tombstone) {
        if !is_settled_but_open(slot) {
            return false;
        }
        seen = true;
    }
    seen && occupied_count(store) >= candidate_store_cap()
}

fn try_compact_for_admission(store: &mut ProjectStore, now: SystemTime) -> bool {
    if let Some(cutoff) = retention_cutoff(now) {
        let expired: Vec<usize> = store
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| {
                !slot.tombstone
                    && is_settled(slot)
                    && slot.episode_ended_at.is_some_and(|ended| ended < cutoff)
            })
            .map(|(index, _)| index)
            .collect();
        for index in expired {
            compact_slot(store, index, now);
        }
        retire_watermarks(store);
    }
    if occupied_count(store) < candidate_store_cap() {
        return true;
    }
    if pending_uncertain_count(store) == candidate_store_cap() {
        return false;
    }
    if settled_but_open_saturation(store) {
        return false;
    }
    while occupied_count(store) >= candidate_store_cap() {
        if !compact_one(store, now) {
            return false;
        }
    }
    occupied_count(store) < candidate_store_cap()
}

pub(super) fn admit_new_episode(
    last_success_at: Option<SystemTime>,
    binding: &UsageBinding,
    read: &NormalizedRead,
    reason: &ReadFailureReason,
    attempt_id: &str,
    observed_at: SystemTime,
    store: &mut ProjectStore,
) -> Result<AdmitOutcome, WeftonError> {
    let reason_text = normalized_reason_text(reason);
    if !try_compact_for_admission(store, observed_at) {
        let view = CapacityView {
            reason: VISIBLE_STORE_FULL.into(),
            cap: candidate_store_cap(),
            occupied: occupied_count(store),
            pending_uncertain: pending_uncertain_count(store),
        };
        store.overflow.suppressed = store.overflow.suppressed.saturating_add(1);
        store.overflow.last_binding = binding.opaque_source_binding.clone();
        store.overflow.last_reason = reason_text.clone();
        store.overflow.last_attempt_at = Some(observed_at);
        return Ok(AdmitOutcome::Backpressured(view));
    }
    let failure_episode_id = opaque_id_text(&new_id("hep")?).to_string();
    let slot_no = store.next_slot.max(1);
    store.next_slot = slot_no.saturating_add(1);
    let candidate = build_candidate(&CandidateInput {
        binding,
        reason,
        reason_text: &reason_text,
        stage: read.stage.as_ref(),
        failure_episode_id: &failure_episode_id,
        attempt_id,
        last_success_at,
        observed_at,
    })?;
    let slot = SlotRecord {
        slot: slot_no,
        materialized: true,
        delivery: DeliveryState::Pending,
        tombstone: false,
        episode_open: true,
        episode_ended_at: None,
        settled_at: None,
        candidate: Some(candidate.clone()),
        watermark: None,
    };
    store.slots.push(slot);
    store.open_episodes.insert(
        (binding.opaque_source_binding.clone(), reason_text),
        OpenEpisode {
            failure_episode_id: failure_episode_id.clone(),
            slot: slot_no,
            closed: false,
            last_attempt_at: observed_at,
            attempt_count: 1,
        },
    );
    Ok(AdmitOutcome::Opened(Box::new(candidate)))
}

use super::*;

pub(super) fn reason_action_impl(
    _reason: wefton_usage_rules::read_parse::ReadFailureReason,
) -> crate::health::HealthAction {
    match _reason {
        ReadFailureReason::CredentialAccess => HealthAction {
            action: NextAction::RepairUnknown,
            actor: RequiredActor::Isolation,
        },
        ReadFailureReason::ReadFailure | ReadFailureReason::Timeout | ReadFailureReason::NoData => {
            HealthAction {
                action: NextAction::RetryUsageCheck,
                actor: RequiredActor::Leader,
            }
        }
        ReadFailureReason::ParseFailure => HealthAction {
            action: NextAction::RepairUnknown,
            actor: RequiredActor::ReaderResearch,
        },
        ReadFailureReason::Unsupported | ReadFailureReason::Unverified => HealthAction {
            action: NextAction::ReaderResearch,
            actor: RequiredActor::ReaderResearch,
        },
    }
}

const HEALTH_COMMIT_ATTEMPTS: u32 = 16;

pub(super) fn record_attempt_impl(
    health: &crate::health::HealthEpisodes,
    binding: &wefton_contracts::usage_records::UsageBinding,
    read: &wefton_usage_rules::read_parse::NormalizedRead,
    observed_at: std::time::SystemTime,
    ticket: Option<u64>,
) -> Result<
    Option<wefton_contracts::usage_outcome_records::ReadHealthCandidate>,
    wefton_foundation::core_error::WeftonError,
> {
    let project_id = binding.project_id.as_str();
    let mut attempt = 0u32;
    // Only a caller with a ticket retries a conflicting health write; every
    // other caller keeps the single-attempt behaviour (Conflict is returned).
    let retry_conflict = ticket.is_some();
    loop {
        attempt += 1;
        let mut store = load_store(health, project_id)?;
        let authority = load_binding_authority(health, project_id, &binding.opaque_source_binding)?;
        // The same ticket and the same check in this write: an attempt older
        // than the newest answer or failure taken in changes nothing, so an
        // older success can neither close a newer failure's episode nor
        // reopen its health. Records of an older program without the numbers
        // count as 0.
        if let Some(number) = ticket {
            let (answered, failed) = authority
                .as_ref()
                .map(|(status, _)| (status.answered_seq, status.failed_seq))
                .unwrap_or((0, 0));
            if number <= answered.max(failed) {
                return Ok(None);
            }
        }
        let attempt_id = opaque_id_text(&new_id("at")?).to_string();
        if is_success(read) {
            close_binding_episodes(&mut store, binding, observed_at);
            log_attempt(
                &mut store,
                binding,
                AttemptLog {
                    attempt_id: &attempt_id,
                    at: observed_at,
                    failed: false,
                    reason: None,
                    episode: None,
                    capacity: None,
                },
                authority.as_ref(),
                ticket,
            );
            match save_store(health, project_id, &store) {
                Ok(()) => return Ok(None),
                Err(error)
                    if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                        && retry_conflict
                        && attempt < HEALTH_COMMIT_ATTEMPTS =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        let reason = match read.reason.clone() {
            Some(r) => r,
            None => {
                // An accepted whole answer with empty windows and no failure
                // carries nothing to close or admit, but with a ticket it
                // still writes the ticket alone, so an older failure that
                // arrives later is dropped.
                if let Some(number) = ticket {
                    let (mut status, version) = match authority {
                        Some((status, version)) => (status, Some(version)),
                        None => (
                            BindingStatus {
                                attempt_id: attempt_id.clone(),
                                observed_at,
                                failed: false,
                                reason: None,
                                failure_episode_id: None,
                                last_success_at: None,
                                capacity: None,
                                answered_seq: 0,
                                failed_seq: 0,
                            },
                            None,
                        ),
                    };
                    status.answered_seq = status.answered_seq.max(number);
                    store.pending_authority =
                        Some((binding.opaque_source_binding.clone(), status, version));
                    match save_store(health, project_id, &store) {
                        Ok(()) => return Ok(None),
                        Err(error)
                            if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                                && retry_conflict
                                && attempt < HEALTH_COMMIT_ATTEMPTS =>
                        {
                            continue;
                        }
                        Err(error) => return Err(error),
                    }
                }
                return Ok(None);
            }
        };
        let reason_text = normalized_reason_text(&reason);
        let episode_key = (binding.opaque_source_binding.clone(), reason_text.clone());
        let open_episode = match store.open_episodes.get_mut(&episode_key) {
            Some(open) if !open.closed => {
                open.touch(observed_at);
                Some(open.failure_episode_id.clone())
            }
            _ => None,
        };
        if let Some(episode) = open_episode {
            log_attempt(
                &mut store,
                binding,
                AttemptLog {
                    attempt_id: &attempt_id,
                    at: observed_at,
                    failed: true,
                    reason: Some(&reason_text),
                    episode: Some(&episode),
                    capacity: None,
                },
                authority.as_ref(),
                ticket,
            );
            match save_store(health, project_id, &store) {
                Ok(()) => return Ok(None),
                Err(error)
                    if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                        && retry_conflict
                        && attempt < HEALTH_COMMIT_ATTEMPTS =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        match admit_new_episode(
            authority
                .as_ref()
                .and_then(|(status, _)| status.last_success_at),
            binding,
            read,
            &reason,
            &attempt_id,
            observed_at,
            &mut store,
        )? {
            AdmitOutcome::Opened(candidate) => {
                store.visible = None;
                let episode = key_parts(&candidate).map(|parts| parts.3.to_string());
                log_attempt(
                    &mut store,
                    binding,
                    AttemptLog {
                        attempt_id: &attempt_id,
                        at: observed_at,
                        failed: true,
                        reason: Some(&reason_text),
                        episode: episode.as_deref(),
                        capacity: None,
                    },
                    authority.as_ref(),
                    ticket,
                );
                match save_store(health, project_id, &store) {
                    Ok(()) => return Ok(Some(*candidate)),
                    Err(error)
                        if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                            && retry_conflict
                            && attempt < HEALTH_COMMIT_ATTEMPTS =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            AdmitOutcome::Backpressured(view) => {
                log_attempt(
                    &mut store,
                    binding,
                    AttemptLog {
                        attempt_id: &attempt_id,
                        at: observed_at,
                        failed: true,
                        reason: Some(&reason_text),
                        episode: None,
                        capacity: Some(view.clone()),
                    },
                    authority.as_ref(),
                    ticket,
                );
                store.visible = Some(view);
                match save_store(health, project_id, &store) {
                    Ok(()) => return Ok(None),
                    Err(error)
                        if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                            && retry_conflict
                            && attempt < HEALTH_COMMIT_ATTEMPTS =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

pub(super) fn aliases_accounting_notice_impl(
    candidate: &wefton_contracts::usage_outcome_records::ReadHealthCandidate,
    binding: &str,
    reason: &str,
    failure_episode_id: &str,
) -> bool {
    match &candidate.key {
        UsageNoticeKey::ReadHealth {
            source_binding,
            normalized_reason,
            failure_episode_id: episode,
            ..
        } => {
            source_binding == binding
                && normalized_reason == reason
                && episode == failure_episode_id
        }
        _ => false,
    }
}

pub(super) fn is_success(read: &NormalizedRead) -> bool {
    read.reason.is_none() && !read.windows.is_empty()
}

pub(super) fn normalized_reason_text(reason: &ReadFailureReason) -> String {
    match reason {
        ReadFailureReason::ReadFailure => "read_failure".into(),
        ReadFailureReason::ParseFailure => "parse_failure".into(),
        ReadFailureReason::Timeout => "timeout".into(),
        ReadFailureReason::CredentialAccess => "credential_access".into(),
        ReadFailureReason::Unsupported => "unsupported".into(),
        ReadFailureReason::Unverified => "unverified".into(),
        ReadFailureReason::NoData => "no_data".into(),
    }
}

pub(super) fn key_parts(candidate: &ReadHealthCandidate) -> Option<(&str, &str, &str, &str)> {
    match &candidate.key {
        UsageNoticeKey::ReadHealth {
            project_id,
            source_binding,
            normalized_reason,
            failure_episode_id,
        } => Some((
            project_id.as_str(),
            source_binding.as_str(),
            normalized_reason.as_str(),
            failure_episode_id.as_str(),
        )),
        _ => None,
    }
}

pub(super) fn slot_ident(slot: &SlotRecord) -> Option<(&str, &str, &str, &str)> {
    if let Some(parts) = slot.candidate.as_ref().and_then(key_parts) {
        return Some(parts);
    }
    let w = slot.watermark.as_ref()?;
    Some((
        w.project_id.as_str(),
        w.source_binding.as_str(),
        w.normalized_reason.as_str(),
        w.failure_episode_id.as_str(),
    ))
}

pub(super) fn candidate_last_success(slot: &SlotRecord) -> Option<SystemTime> {
    let evidence = &slot.candidate.as_ref()?.evidence_snapshot;
    evidence.binding_health.as_ref()?.last_success_at
}

fn stage_text(stage: &ReadStage) -> &'static str {
    match stage {
        ReadStage::Launch => "launch",
        ReadStage::Query => "query",
        ReadStage::Parse => "parse",
    }
}

pub(super) fn build_candidate(
    input: &CandidateInput<'_>,
) -> Result<ReadHealthCandidate, WeftonError> {
    let binding = input.binding;
    let action = reason_action(input.reason.clone());
    let cache = if input.last_success_at.is_some() {
        "cache"
    } else {
        "never"
    };
    let body = notice_body(binding, input.reason, input.reason_text, cache, &action);
    let eval_id = opaque_id_text(&new_id("ev")?).to_string();
    Ok(ReadHealthCandidate {
        key: UsageNoticeKey::ReadHealth {
            project_id: binding.project_id.clone(),
            source_binding: binding.opaque_source_binding.clone(),
            normalized_reason: input.reason_text.to_string(),
            failure_episode_id: input.failure_episode_id.to_string(),
        },
        kind: UsageNoticeKind::ReadHealth,
        body,
        evidence_snapshot: CandidateEvidence {
            evaluation_id: eval_id,
            observed_at_utc: input.observed_at,
            readings: Vec::new(),
            binding_health: Some(UsageBindingHealth {
                project_id: binding.project_id.clone(),
                opaque_source_binding: binding.opaque_source_binding.clone(),
                latest_attempt: wefton_contracts::usage_records::ReadAttempt {
                    attempt_id: input.attempt_id.to_string(),
                    observed_at_utc: input.observed_at,
                    status: wefton_contracts::usage_records::ReadAttemptStatus::Failed,
                    reason: Some(input.reason_text.to_string()),
                },
                last_success_at: input.last_success_at,
                failure_episode_id: Some(input.failure_episode_id.to_string()),
            }),
            forecast: None,
            eligibility: None,
            unused_annotations: None,
            evidence_refs: input
                .stage
                .map(|stage| format!("stage:{}", stage_text(stage)))
                .into_iter()
                .collect(),
        },
        created_at_utc: input.observed_at,
        destination_role: NoticeDestinationRole::CurrentLeader,
        initial_wake_request: true,
        reset_at: None,
        latest_presentation_at: None,
    })
}

fn notice_body(
    binding: &UsageBinding,
    reason: &ReadFailureReason,
    reason_text: &str,
    cache: &str,
    _action: &HealthAction,
) -> String {
    let binding = binding.opaque_source_binding.as_str();
    match reason {
        ReadFailureReason::Unsupported | ReadFailureReason::Unverified => format!(
            "usage not readable: binding {binding} reason {reason_text} cache {cache} action reader research actor reader-research"
        ),
        ReadFailureReason::CredentialAccess => format!(
            "usage read failed: binding {binding} reason {reason_text} cache {cache} action repair unknown; isolation to diagnose launch credential access actor isolation"
        ),
        ReadFailureReason::ParseFailure => format!(
            "usage read failed: binding {binding} reason {reason_text} cache {cache} action repair unknown; reader research to pin the output shape actor reader-research"
        ),
        ReadFailureReason::ReadFailure | ReadFailureReason::Timeout | ReadFailureReason::NoData => {
            format!(
                "usage read failed: binding {binding} reason {reason_text} cache {cache} action read usage status actor leader"
            )
        }
    }
}

pub(super) fn close_binding_episodes(
    store: &mut ProjectStore,
    binding: &UsageBinding,
    ended: SystemTime,
) {
    let binding_key = binding.opaque_source_binding.as_str();
    let keys: Vec<(String, String)> = store
        .open_episodes
        .keys()
        .filter(|(b, _)| b == binding_key)
        .cloned()
        .collect();
    for key in keys {
        if let Some(open) = store.open_episodes.get_mut(&key) {
            if open.closed {
                continue;
            }
            open.closed = true;
            if let Some(slot) = store.slots.iter_mut().find(|s| {
                s.candidate.as_ref().is_some_and(|c| match &c.key {
                    UsageNoticeKey::ReadHealth {
                        failure_episode_id, ..
                    } => failure_episode_id == &open.failure_episode_id,
                    _ => false,
                })
            }) {
                slot.episode_open = false;
                slot.episode_ended_at = Some(ended);
            }
        }
    }
}

pub(super) fn log_attempt(
    store: &mut ProjectStore,
    binding: &UsageBinding,
    entry: AttemptLog<'_>,
    authority: Option<&(BindingStatus, u64)>,
    ticket: Option<u64>,
) {
    let key = binding.opaque_source_binding.clone();
    let prior_success = authority.and_then(|(status, _)| status.last_success_at);
    let (mut answered_seq, mut failed_seq) = authority
        .map(|(status, _)| (status.answered_seq, status.failed_seq))
        .unwrap_or((0, 0));
    if let Some(number) = ticket {
        if entry.failed {
            failed_seq = failed_seq.max(number);
        } else {
            answered_seq = answered_seq.max(number);
        }
    }
    let last_success_at = if entry.failed {
        prior_success
    } else {
        Some(prior_success.map_or(entry.at, |at| at.max(entry.at)))
    };
    let status = BindingStatus {
        attempt_id: entry.attempt_id.to_string(),
        observed_at: entry.at,
        failed: entry.failed,
        reason: entry.reason.map(str::to_string),
        failure_episode_id: entry.episode.map(str::to_string),
        last_success_at,
        capacity: entry.capacity.clone(),
        answered_seq,
        failed_seq,
    };
    let owns_slot = store.slots.iter().any(|slot| {
        !slot.tombstone && slot_ident(slot).is_some_and(|ident| ident.1 == key.as_str())
    });
    // A whole question already has a per-binding ticket. Keep its ordering
    // even if the next rejected binding replaces the single overflow slot.
    if ticket.is_some() || entry.capacity.is_none() || owns_slot || authority.is_some() {
        store.pending_authority = Some((key.clone(), status.clone(), authority.map(|(_, v)| *v)));
    }
    let backed = store.bindings.contains_key(&key);
    match (entry.capacity.is_some(), backed, owns_slot) {
        // A ticketed failure is already visible by binding. Leaving a
        // second copy here would mask the next success for that binding.
        (true, false, _) => store.overflow_status = ticket.is_none().then_some((key, status)),
        (true, true, _) | (false, _, true) => {
            store.bindings.insert(key, status);
        }
        _ => {}
    }
}

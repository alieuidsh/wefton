use super::*;

const PROJECT_SCHEMA_VERSION: u64 = 1;

fn project_record_id(project_id: &str) -> String {
    project_id.to_string()
}

pub(super) fn load_store(
    health: &HealthEpisodes,
    project_id: &str,
) -> Result<ProjectStore, WeftonError> {
    let store = health._state.store();
    let id = project_record_id(project_id);
    match store.get(HEALTH_COLLECTION, &id)? {
        Some(record) => decode_store(&record),
        None => Ok(ProjectStore::default()),
    }
}

fn binding_record_id(project_id: &str, binding: &str) -> String {
    format!("{project_id}{BINDING_KEY_SEP}{binding}")
}

pub(super) fn load_binding_authority(
    health: &HealthEpisodes,
    project_id: &str,
    binding: &str,
) -> Result<Option<(BindingStatus, u64)>, WeftonError> {
    let store = health._state.store();
    Ok(store
        .get(
            HEALTH_BINDINGS_COLLECTION,
            &binding_record_id(project_id, binding),
        )?
        .map(|record| (decode_status(&record.fields), record.version)))
}

fn binding_fields(binding: &str, status: &BindingStatus) -> BTreeMap<String, JsonValue> {
    let mut fields = encode_status(status);
    fields.insert("binding".into(), json_str(binding));
    fields.entry("capacity".into()).or_insert(JsonValue::Null);
    fields
}

pub(super) fn save_store(
    health: &HealthEpisodes,
    project_id: &str,
    data: &ProjectStore,
) -> Result<(), WeftonError> {
    let port = health._state.store();
    let id = project_record_id(project_id);
    let fields = encode_store(data)?;
    let project_change = match data.version {
        Some(version) => AuditedChange::Replace {
            collection: HEALTH_COLLECTION.into(),
            record: StoredRecord {
                id: id.clone(),
                version,
                fields: fields.clone(),
            },
        },
        None => AuditedChange::Insert {
            collection: HEALTH_COLLECTION.into(),
            record: InsertRecord {
                id: id.clone(),
                fields: fields.clone(),
            },
        },
    };
    let mut changes = Vec::with_capacity(2);
    if let Some((binding, status, version)) = &data.pending_authority {
        let record_id = binding_record_id(project_id, binding);
        let record_fields = binding_fields(binding, status);
        changes.push(match *version {
            Some(version) => AuditedChange::Replace {
                collection: HEALTH_BINDINGS_COLLECTION.into(),
                record: StoredRecord {
                    id: record_id,
                    version,
                    fields: record_fields,
                },
            },
            None => AuditedChange::Insert {
                collection: HEALTH_BINDINGS_COLLECTION.into(),
                record: InsertRecord {
                    id: record_id,
                    fields: record_fields,
                },
            },
        });
    }
    changes.push(project_change);
    port.commit_batch(&changes)?;
    Ok(())
}

pub(super) fn project_ids_in_collection(
    health: &HealthEpisodes,
) -> Result<Vec<String>, WeftonError> {
    let rows = health._state.store().list(HEALTH_COLLECTION, &|_| true)?;
    Ok(rows.into_iter().map(|r| r.id).collect())
}

fn encode_store(data: &ProjectStore) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    validate_project_bound(data)?;
    let mut map = BTreeMap::new();
    map.insert("schema_version".into(), json_u64(PROJECT_SCHEMA_VERSION));
    map.insert("compacted".into(), json_u64(data.compacted));
    map.insert("next_slot".into(), json_u64(data.next_slot.max(1)));
    map.insert(
        "slots".into(),
        JsonValue::Array(data.slots.iter().map(encode_slot).collect()),
    );
    let mut episodes = BTreeMap::new();
    for ((binding, reason), ep) in &data.open_episodes {
        let key = format!("{binding}\0{reason}");
        episodes.insert(
            key,
            JsonValue::Object(BTreeMap::from([
                (
                    "failure_episode_id".into(),
                    json_str(&ep.failure_episode_id),
                ),
                ("slot".into(), json_u64(ep.slot)),
                ("closed".into(), JsonValue::Bool(ep.closed)),
                ("last_attempt_at".into(), json_time(ep.last_attempt_at)),
                ("attempt_count".into(), json_u64(ep.attempt_count)),
            ])),
        );
    }
    map.insert("episodes".into(), JsonValue::Object(episodes));
    map.insert(
        "overflow".into(),
        JsonValue::Object(BTreeMap::from([
            ("suppressed".into(), json_u64(data.overflow.suppressed)),
            ("last_binding".into(), json_str(&data.overflow.last_binding)),
            ("last_reason".into(), json_str(&data.overflow.last_reason)),
            (
                "last_attempt_at".into(),
                json_opt_time(data.overflow.last_attempt_at),
            ),
        ])),
    );
    map.insert(
        "visible".into(),
        data.visible
            .as_ref()
            .map(encode_capacity)
            .unwrap_or(JsonValue::Null),
    );
    let mut bindings = BTreeMap::new();
    for (key, status) in &data.bindings {
        bindings.insert(key.clone(), JsonValue::Object(encode_status(status)));
    }
    map.insert("bindings".into(), JsonValue::Object(bindings));
    map.insert(
        "overflow_status".into(),
        match &data.overflow_status {
            Some((binding, status)) => {
                let mut map = encode_status(status);
                map.insert("binding".into(), json_str(binding));
                JsonValue::Object(map)
            }
            None => JsonValue::Null,
        },
    );
    Ok(map)
}

fn encode_capacity(view: &CapacityView) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("reason".into(), json_str(&view.reason)),
        ("cap".into(), json_u64(view.cap)),
        ("occupied".into(), json_u64(view.occupied)),
        ("pending_uncertain".into(), json_u64(view.pending_uncertain)),
    ]))
}

fn encode_status(status: &BindingStatus) -> BTreeMap<String, JsonValue> {
    let mut map: BTreeMap<String, JsonValue> = BTreeMap::from([
        ("attempt_id".into(), json_str(&status.attempt_id)),
        ("observed_at".into(), json_time(status.observed_at)),
        (
            "status".into(),
            json_str(if status.failed { "failed" } else { "success" }),
        ),
        ("reason".into(), json_opt_str(status.reason.as_deref())),
        (
            "failure_episode_id".into(),
            json_opt_str(status.failure_episode_id.as_deref()),
        ),
        (
            "last_success_at".into(),
            json_opt_time(status.last_success_at),
        ),
        ("answered_seq".into(), json_u64(status.answered_seq)),
        ("failed_seq".into(), json_u64(status.failed_seq)),
    ]);
    if let Some(view) = &status.capacity {
        map.insert("capacity".into(), encode_capacity(view));
    }
    map
}

fn encode_slot(slot: &SlotRecord) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("slot".into(), json_u64(slot.slot)),
        ("materialized".into(), JsonValue::Bool(slot.materialized)),
        (
            "delivery".into(),
            json_str(match slot.delivery {
                DeliveryState::Pending => "pending",
                DeliveryState::Uncertain => "uncertain",
                DeliveryState::Delivered => "delivered",
                DeliveryState::Presented => "presented",
            }),
        ),
        ("tombstone".into(), JsonValue::Bool(slot.tombstone)),
        ("episode_open".into(), JsonValue::Bool(slot.episode_open)),
        (
            "episode_ended_at".into(),
            json_opt_time(slot.episode_ended_at),
        ),
        ("settled_at".into(), json_opt_time(slot.settled_at)),
        (
            "failure_episode_id".into(),
            json_opt_str(slot_ident(slot).map(|ident| ident.3)),
        ),
        (
            "compacted_at".into(),
            json_opt_time(slot.watermark.as_ref().map(|w| w.compacted_at)),
        ),
        (
            "evidence_refs".into(),
            match slot.candidate.as_ref() {
                Some(c) => json_str_list(&c.evidence_snapshot.evidence_refs),
                None => JsonValue::Null,
            },
        ),
        (
            "last_success_at".into(),
            json_opt_time(candidate_last_success(slot)),
        ),
        (
            "body".into(),
            json_opt_str(slot.candidate.as_ref().map(|c| c.body.as_str())),
        ),
        (
            "created_at".into(),
            json_opt_time(slot.candidate.as_ref().map(|c| c.created_at_utc)),
        ),
        (
            "evaluation_id".into(),
            json_opt_str(
                slot.candidate
                    .as_ref()
                    .map(|c| c.evidence_snapshot.evaluation_id.as_str()),
            ),
        ),
        (
            "evidence_observed_at".into(),
            json_opt_time(
                slot.candidate
                    .as_ref()
                    .map(|c| c.evidence_snapshot.observed_at_utc),
            ),
        ),
        (
            "attempt_id".into(),
            json_opt_str(slot.candidate.as_ref().and_then(|c| {
                c.evidence_snapshot
                    .binding_health
                    .as_ref()
                    .map(|h| h.latest_attempt.attempt_id.as_str())
            })),
        ),
        (
            "initial_wake_request".into(),
            json_opt_bool(slot.candidate.as_ref().map(|c| c.initial_wake_request)),
        ),
        (
            "destination_role".into(),
            json_opt_str(slot.candidate.as_ref().map(|c| match c.destination_role {
                NoticeDestinationRole::CurrentLeader => "current_leader",
            })),
        ),
        (
            "project_id".into(),
            json_opt_str(slot_ident(slot).map(|ident| ident.0)),
        ),
        (
            "source_binding".into(),
            json_opt_str(slot_ident(slot).map(|ident| ident.1)),
        ),
        (
            "normalized_reason".into(),
            json_opt_str(slot_ident(slot).map(|ident| ident.2)),
        ),
    ]))
}

fn invalid_slot() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
        message: "malformed health slot".into(),
        details: BTreeMap::new(),
    }
}

fn validate_project_bound(data: &ProjectStore) -> Result<(), WeftonError> {
    let cap = candidate_store_cap() as usize;
    let tombstones = data.slots.iter().filter(|slot| slot.tombstone).count();
    if tombstones > cap
        || data.slots.len() - tombstones > cap
        || data.open_episodes.len() > cap
        || data.bindings.len() > cap
    {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message: "usage health project row exceeds candidate store cap; the stored row was left unchanged: delete the pre-release usage health data for this project from the local data store and retry".into(),
            details: BTreeMap::new(),
        });
    }
    Ok(())
}

fn decode_store(record: &StoredRecord) -> Result<ProjectStore, WeftonError> {
    let version = record.fields.get("schema_version");
    if version != Some(&json_u64(PROJECT_SCHEMA_VERSION)) {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            message: format!(
                "unsupported usage health project schema version (expected {PROJECT_SCHEMA_VERSION}); the stored row was left unchanged: delete the pre-release usage health data for this project from the local data store and retry"
            ),
            details: BTreeMap::new(),
        });
    }
    let mut out = ProjectStore {
        compacted: field_u64(&record.fields, "compacted"),
        next_slot: field_u64(&record.fields, "next_slot").max(1),
        version: Some(record.version),
        ..Default::default()
    };
    if let Some(JsonValue::Array(items)) = record.fields.get("slots") {
        for item in items {
            let slot_map = match item {
                JsonValue::Object(map) => map,
                _ => return Err(invalid_slot()),
            };
            for key in [
                "episode_ended_at",
                "settled_at",
                "compacted_at",
                "last_success_at",
                "created_at",
                "evidence_observed_at",
            ] {
                if let Some(value) = slot_map.get(key)
                    && !matches!(value, JsonValue::Null)
                    && json_field_opt_time(slot_map, key).is_none()
                {
                    return Err(invalid_slot());
                }
            }
            out.slots.push(decode_slot(item).ok_or_else(invalid_slot)?);
        }
    }
    if let Some(JsonValue::Object(map)) = record.fields.get("episodes") {
        for (key, value) in map {
            let parts: Vec<&str> = key.split('\0').collect();
            if parts.len() != 2 {
                continue;
            }
            let ep = decode_episode(value);
            out.open_episodes
                .insert((parts[0].to_string(), parts[1].to_string()), ep);
        }
    }
    if let Some(JsonValue::Object(map)) = record.fields.get("overflow") {
        out.overflow.suppressed = json_field_u64(map, "suppressed");
        out.overflow.last_binding = json_field_str(map, "last_binding");
        out.overflow.last_reason = json_field_str(map, "last_reason");
        out.overflow.last_attempt_at = json_field_opt_time(map, "last_attempt_at");
    }
    if let Some(JsonValue::Object(map)) = record.fields.get("visible") {
        out.visible = Some(decode_capacity(map));
    }
    if let Some(JsonValue::Object(map)) = record.fields.get("bindings") {
        for (key, value) in map {
            if let JsonValue::Object(status) = value {
                out.bindings.insert(key.clone(), decode_status(status));
            }
        }
    }
    if let Some(JsonValue::Object(map)) = record.fields.get("overflow_status") {
        let binding = json_field_str(map, "binding");
        if !binding.is_empty() {
            out.overflow_status = Some((binding, decode_status(map)));
        }
    }
    validate_project_bound(&out)?;
    if out.next_slot == 1 {
        let max_slot = out.slots.iter().map(|s| s.slot).max().unwrap_or(0);
        out.next_slot = max_slot.saturating_add(1).max(1);
    }
    Ok(out)
}

fn decode_capacity(map: &BTreeMap<String, JsonValue>) -> CapacityView {
    CapacityView {
        reason: json_field_str(map, "reason"),
        cap: json_field_u64(map, "cap"),
        occupied: json_field_u64(map, "occupied"),
        pending_uncertain: json_field_u64(map, "pending_uncertain"),
    }
}

fn decode_status(map: &BTreeMap<String, JsonValue>) -> BindingStatus {
    let optional_text = |key: &str| match json_field_str(map, key).as_str() {
        "" => None,
        text => Some(text.to_string()),
    };
    BindingStatus {
        attempt_id: json_field_str(map, "attempt_id"),
        observed_at: json_field_opt_time(map, "observed_at").unwrap_or(UNIX_EPOCH),
        failed: json_field_str(map, "status") != "success",
        reason: optional_text("reason"),
        failure_episode_id: optional_text("failure_episode_id"),
        last_success_at: json_field_opt_time(map, "last_success_at"),
        capacity: match map.get("capacity") {
            Some(JsonValue::Object(view)) => Some(decode_capacity(view)),
            _ => None,
        },
        // Records of an older program without the numbers count as 0.
        answered_seq: json_field_u64(map, "answered_seq"),
        failed_seq: json_field_u64(map, "failed_seq"),
    }
}

fn decode_slot(value: &JsonValue) -> Option<SlotRecord> {
    let map = match value {
        JsonValue::Object(m) => m,
        _ => return None,
    };
    let delivery = match json_field_str(map, "delivery").as_str() {
        "uncertain" => DeliveryState::Uncertain,
        "delivered" => DeliveryState::Delivered,
        "presented" => DeliveryState::Presented,
        _ => DeliveryState::Pending,
    };
    let failure_episode_id = json_field_str(map, "failure_episode_id");
    let project_id = json_field_str(map, "project_id");
    let source_binding = json_field_str(map, "source_binding");
    let normalized_reason = json_field_str(map, "normalized_reason");
    let body = json_field_str(map, "body");
    let created_at = json_field_opt_time(map, "created_at");
    let evaluation_id = json_field_str(map, "evaluation_id");
    let evidence_observed_at = json_field_opt_time(map, "evidence_observed_at").or(created_at);
    let attempt_id = json_field_str(map, "attempt_id");
    let destination_role = match json_field_str(map, "destination_role").as_str() {
        "current_leader" | "" => NoticeDestinationRole::CurrentLeader,
        _ => NoticeDestinationRole::CurrentLeader,
    };
    let initial_wake = map
        .get("initial_wake_request")
        .and_then(|v| match v {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        })
        .unwrap_or(true);
    let tombstone = map
        .get("tombstone")
        .and_then(|v| match v {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        })
        .unwrap_or(false);
    let last_success_at = json_field_opt_time(map, "last_success_at");
    let evidence_refs: Vec<String> = match map.get("evidence_refs") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let watermark = if tombstone && !failure_episode_id.is_empty() {
        Some(Watermark {
            project_id: project_id.clone(),
            source_binding: source_binding.clone(),
            normalized_reason: normalized_reason.clone(),
            failure_episode_id: failure_episode_id.clone(),
            compacted_at: json_field_opt_time(map, "compacted_at").unwrap_or(UNIX_EPOCH),
        })
    } else {
        None
    };
    let candidate = if failure_episode_id.is_empty() || tombstone {
        None
    } else {
        let created_at_utc = created_at.unwrap_or(UNIX_EPOCH);
        let observed = evidence_observed_at.unwrap_or(created_at_utc);
        Some(ReadHealthCandidate {
            key: UsageNoticeKey::ReadHealth {
                project_id: project_id.clone(),
                source_binding: source_binding.clone(),
                normalized_reason: normalized_reason.clone(),
                failure_episode_id: failure_episode_id.clone(),
            },
            kind: UsageNoticeKind::ReadHealth,
            body,
            evidence_snapshot: CandidateEvidence {
                evaluation_id: evaluation_id.clone(),
                observed_at_utc: observed,
                readings: Vec::new(),
                binding_health: if attempt_id.is_empty() {
                    None
                } else {
                    Some(UsageBindingHealth {
                        project_id: project_id.clone(),
                        opaque_source_binding: source_binding.clone(),
                        latest_attempt: wefton_contracts::usage_records::ReadAttempt {
                            attempt_id: attempt_id.clone(),
                            observed_at_utc: observed,
                            status: wefton_contracts::usage_records::ReadAttemptStatus::Failed,
                            reason: Some(normalized_reason.clone()),
                        },
                        last_success_at,
                        failure_episode_id: Some(failure_episode_id.clone()),
                    })
                },
                forecast: None,
                eligibility: None,
                unused_annotations: None,
                evidence_refs,
            },
            created_at_utc,
            destination_role,
            initial_wake_request: initial_wake,
            reset_at: None,
            latest_presentation_at: None,
        })
    };
    Some(SlotRecord {
        slot: json_field_u64(map, "slot"),
        materialized: map
            .get("materialized")
            .and_then(|v| match v {
                JsonValue::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false),
        delivery,
        tombstone,
        episode_open: map
            .get("episode_open")
            .and_then(|v| match v {
                JsonValue::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false),
        episode_ended_at: json_field_opt_time(map, "episode_ended_at"),
        settled_at: json_field_opt_time(map, "settled_at"),
        candidate,
        watermark,
    })
}

fn decode_episode(value: &JsonValue) -> OpenEpisode {
    let map = match value {
        JsonValue::Object(m) => m,
        _ => {
            return OpenEpisode {
                failure_episode_id: String::new(),
                slot: 0,
                closed: true,
                last_attempt_at: UNIX_EPOCH,
                attempt_count: 0,
            };
        }
    };
    OpenEpisode {
        failure_episode_id: json_field_str(map, "failure_episode_id"),
        slot: json_field_u64(map, "slot"),
        closed: map
            .get("closed")
            .and_then(|v| match v {
                JsonValue::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false),
        last_attempt_at: json_field_opt_time(map, "last_attempt_at").unwrap_or(UNIX_EPOCH),
        attempt_count: json_field_u64(map, "attempt_count").max(1),
    }
}

fn json_str(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn json_str_list(items: &[String]) -> JsonValue {
    JsonValue::Array(items.iter().map(|r| json_str(r)).collect())
}

fn json_opt_str(value: Option<&str>) -> JsonValue {
    match value {
        Some(s) if !s.is_empty() => JsonValue::String(s.to_string()),
        _ => JsonValue::Null,
    }
}

fn json_opt_bool(value: Option<bool>) -> JsonValue {
    match value {
        Some(b) => JsonValue::Bool(b),
        None => JsonValue::Null,
    }
}

fn json_u64(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn json_time(at: SystemTime) -> JsonValue {
    let d = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    JsonValue::Object(BTreeMap::from([
        ("secs".into(), json_u64(d.as_secs())),
        ("nanos".into(), json_u64(d.subsec_nanos() as u64)),
    ]))
}

fn json_opt_time(at: Option<SystemTime>) -> JsonValue {
    match at {
        Some(t) => json_time(t),
        None => JsonValue::Null,
    }
}

fn field_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> u64 {
    fields.get(key).and_then(json_as_u64).unwrap_or(0)
}

fn json_field_u64(map: &BTreeMap<String, JsonValue>, key: &str) -> u64 {
    map.get(key).and_then(json_as_u64).unwrap_or(0)
}

fn json_field_str(map: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match map.get(key) {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn json_field_opt_time(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<SystemTime> {
    match map.get(key) {
        Some(JsonValue::Object(obj)) => {
            let secs = obj.get("secs").and_then(json_as_u64)?;
            let nanos = obj.get("nanos").and_then(json_as_u64).unwrap_or(0);
            if nanos >= 1_000_000_000 {
                return None;
            }
            UNIX_EPOCH.checked_add(Duration::new(secs, nanos as u32))
        }
        Some(value) => {
            let secs = json_as_u64(value)?;
            UNIX_EPOCH.checked_add(Duration::from_secs(secs))
        }
        None => None,
    }
}

fn json_as_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(v)) => Some(*v),
        JsonValue::Number(JsonNumber::Signed(v)) if *v >= 0 => Some(*v as u64),
        _ => None,
    }
}

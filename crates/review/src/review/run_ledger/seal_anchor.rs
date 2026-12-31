//! Run-ledger sealing: bundles, anchors and completion preparation.

use super::chain_export::anchor_matches_current;
use super::*;

/// Seal collected evidence into one hash-chained export bundle.
pub fn seal(
    project: &str,
    task_id: &str,
    exported_at: std::time::SystemTime,
    bodies: &[ChainedBody],
) -> Result<JsonValue, WeftonError> {
    let mut records = Vec::with_capacity(bodies.len());
    let mut prev = genesis_hash(project, task_id, &exported_at)?;
    for (index, chained) in bodies.iter().enumerate() {
        let seq = u64::try_from(index).map_err(|_| {
            refuse(
                wefton_foundation::core_error::ErrorCode::LimitExceeded,
                "ledger has more records than the chain supports",
                "ledger_too_large",
            )
        })?;
        let hash = record_hash(&prev, seq, &chained.kind, &chained.body)?;
        records.push(JsonValue::Object(BTreeMap::from([
            (
                "seq".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(seq)),
            ),
            ("kind".to_string(), text(&chained.kind)),
            ("prev_hash".to_string(), text(&prev)),
            ("record_hash".to_string(), text(&hash)),
            ("body".to_string(), chained.body.clone()),
        ])));
        prev = hash;
    }
    Ok(JsonValue::Object(BTreeMap::from([
        ("schema".to_string(), text(BUNDLE_SCHEMA)),
        (
            "schema_version".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(BUNDLE_VERSION))),
        ),
        ("project".to_string(), text(project)),
        ("task".to_string(), text(task_id)),
        ("exported_at".to_string(), encode_date(&exported_at)),
        ("records".to_string(), JsonValue::Array(records)),
        ("tip".to_string(), text(&prev)),
        (
            "count".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(bodies.len() as u64)),
        ),
    ])))
}

/// Verify one export bundle: schema, sequence, every link, and the tip.
/// Any edit, deletion, or reorder fails closed.
pub fn verify_bundle(bundle: &JsonValue) -> Result<VerifyReport, WeftonError> {
    let JsonValue::Object(header) = bundle else {
        return Err(bundle_invalid(
            "bundle is not a ledger object",
            "ledger_bundle_shape",
        ));
    };
    if field_string(header, "schema").as_deref() != Some(BUNDLE_SCHEMA) {
        return Err(bundle_invalid(
            "bundle is not a run ledger",
            "ledger_bundle_schema",
        ));
    }
    let project = field_string(header, "project")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| bundle_invalid("bundle has no project", "ledger_bundle_shape"))?;
    let task = field_string(header, "task")
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| bundle_invalid("bundle has no task", "ledger_bundle_shape"))?;
    let tip = field_string(header, "tip")
        .ok_or_else(|| bundle_invalid("bundle has no tip", "ledger_bundle_shape"))?;
    let count = field_u64(header, "count")
        .ok_or_else(|| bundle_invalid("bundle has no count", "ledger_bundle_shape"))?;
    let exported_at = header
        .get("exported_at")
        .and_then(decode_date)
        .ok_or_else(|| bundle_invalid("bundle has no export time", "ledger_bundle_time"))?;
    let records = match header.get("records") {
        Some(JsonValue::Array(records)) => records,
        _ => {
            return Err(bundle_invalid(
                "bundle has no records",
                "ledger_bundle_shape",
            ));
        }
    };
    if records.len() as u64 != count {
        return Err(bundle_invalid(
            "bundle record count does not match its records",
            "ledger_count_mismatch",
        ));
    }
    let mut prev = genesis_hash(&project, &task, &exported_at)?;
    for (index, record) in records.iter().enumerate() {
        let JsonValue::Object(fields) = record else {
            return Err(bundle_invalid(
                "bundle record is not an object",
                "ledger_record_shape",
            ));
        };
        let seq = u64::try_from(index).unwrap_or(u64::MAX);
        if field_u64(fields, "seq") != Some(seq) {
            return Err(bundle_invalid(
                "bundle records are not a contiguous sequence",
                "ledger_sequence_broken",
            ));
        }
        let kind = field_string(fields, "kind")
            .ok_or_else(|| bundle_invalid("bundle record has no kind", "ledger_record_shape"))?;
        if field_string(fields, "prev_hash").as_deref() != Some(prev.as_str()) {
            return Err(bundle_invalid(
                "bundle chain link does not match the previous record",
                "ledger_chain_broken",
            ));
        }
        let body = fields
            .get("body")
            .ok_or_else(|| bundle_invalid("bundle record has no body", "ledger_record_shape"))?;
        let expected = record_hash(&prev, seq, &kind, body)?;
        if field_string(fields, "record_hash").as_deref() != Some(expected.as_str()) {
            return Err(bundle_invalid(
                "bundle record does not match its hash",
                "ledger_record_modified",
            ));
        }
        prev = expected;
    }
    if tip != prev {
        return Err(bundle_invalid(
            "bundle tip does not match its records",
            "ledger_tip_mismatch",
        ));
    }
    if let Some(section) = header.get("after_completion") {
        verify_after_completion(section, &tip, count)?;
    }
    Ok(VerifyReport {
        project,
        task,
        records: count,
        tip,
    })
}

/// Verify the post-seal section against the sealed tip and count: its
/// sequence continues where the sealed records stopped, every link holds,
/// and its tip matches. A missing section is a legacy bundle, not a fault.
fn verify_after_completion(
    section: &JsonValue,
    sealed_tip: &str,
    sealed_count: u64,
) -> Result<(), WeftonError> {
    let JsonValue::Object(fields) = section else {
        return Err(bundle_invalid(
            "after-completion section is not an object",
            "ledger_after_shape",
        ));
    };
    let records = match fields.get("records") {
        Some(JsonValue::Array(records)) => records,
        _ => {
            return Err(bundle_invalid(
                "after-completion section has no records",
                "ledger_after_shape",
            ));
        }
    };
    let count = field_u64(fields, "count").ok_or_else(|| {
        bundle_invalid(
            "after-completion section has no count",
            "ledger_after_shape",
        )
    })?;
    if records.len() as u64 != count {
        return Err(bundle_invalid(
            "after-completion count does not match its records",
            "ledger_count_mismatch",
        ));
    }
    let tip = field_string(fields, "tip").ok_or_else(|| {
        bundle_invalid("after-completion section has no tip", "ledger_after_shape")
    })?;
    let mut prev = sealed_tip.to_string();
    for (offset, record) in records.iter().enumerate() {
        let JsonValue::Object(entry) = record else {
            return Err(bundle_invalid(
                "after-completion record is not an object",
                "ledger_record_shape",
            ));
        };
        let seq = sealed_count.saturating_add(u64::try_from(offset).unwrap_or(u64::MAX));
        if field_u64(entry, "seq") != Some(seq) {
            return Err(bundle_invalid(
                "after-completion records are not a contiguous sequence",
                "ledger_sequence_broken",
            ));
        }
        let kind = field_string(entry, "kind").ok_or_else(|| {
            bundle_invalid("after-completion record has no kind", "ledger_record_shape")
        })?;
        if field_string(entry, "prev_hash").as_deref() != Some(prev.as_str()) {
            return Err(bundle_invalid(
                "after-completion chain link does not match the previous record",
                "ledger_chain_broken",
            ));
        }
        let body = entry.get("body").ok_or_else(|| {
            bundle_invalid("after-completion record has no body", "ledger_record_shape")
        })?;
        let expected = record_hash(&prev, seq, &kind, body)?;
        if field_string(entry, "record_hash").as_deref() != Some(expected.as_str()) {
            return Err(bundle_invalid(
                "after-completion record does not match its hash",
                "ledger_record_modified",
            ));
        }
        prev = expected;
    }
    if tip != prev {
        return Err(bundle_invalid(
            "after-completion tip does not match its records",
            "ledger_tip_mismatch",
        ));
    }
    Ok(())
}

/// Append an export anchor for the task. Anchors are append-only: every
/// export or run completion adds a row linked to the previous tip, so
/// history rewrites stay visible.
pub fn append_anchor(
    store: &dyn StorePort,
    task_id: &str,
    tip: &str,
    count: u64,
    exported_at: std::time::SystemTime,
    not_recorded: u64,
) -> Result<String, WeftonError> {
    let at = exported_at
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let id = format!("anchor:{task_id}:{}:{:09}", at.as_secs(), at.subsec_nanos());
    if store.get(LEDGER_ANCHORS_COLLECTION, &id)?.is_some() {
        return Err(refuse(
            wefton_foundation::core_error::ErrorCode::Conflict,
            "an anchor already exists for this export time",
            "ledger_anchor_conflict",
        ));
    }
    let prev_tip = latest_anchor(store, task_id)?.map(|anchor| anchor.tip);
    let fields = anchor_fields(
        task_id,
        tip,
        count,
        exported_at,
        prev_tip.as_deref(),
        not_recorded,
        None,
    );
    let body_hash = chain_body_hash(&fields)?;
    let mut fields = fields;
    fields.insert("ledgerBodyHash".to_string(), text(&body_hash));
    // A lost chain number runs again inside `commit_chained`; the export
    // time above is checked before the commit.
    commit_chained(
        store,
        wefton_state_ports::store::AuditedChange::Insert {
            collection: LEDGER_ANCHORS_COLLECTION.to_string(),
            record: InsertRecord {
                id: id.clone(),
                fields,
            },
        },
        LEDGER_ANCHORS_COLLECTION,
        &id,
        &body_hash,
        &[(task_id, "anchor")],
    )?;
    Ok(id)
}

fn anchor_fields(
    task_id: &str,
    tip: &str,
    count: u64,
    exported_at: std::time::SystemTime,
    prev_tip: Option<&str>,
    not_recorded: u64,
    sealed: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::from([
        ("task_id".to_string(), text(task_id)),
        ("tip".to_string(), text(tip)),
        (
            "count".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(count)),
        ),
        ("exported_at".to_string(), encode_date(&exported_at)),
        (
            "prev_tip".to_string(),
            prev_tip.map_or(JsonValue::Null, text),
        ),
    ]);
    if not_recorded > 0 {
        fields.insert(
            "turns_not_recorded".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(not_recorded)),
        );
    }
    if let Some(sealed) = sealed {
        fields.insert(
            "sealedBodyHashes".to_string(),
            JsonValue::Object(
                sealed
                    .iter()
                    .map(|(key, hash)| (key.clone(), text(hash)))
                    .collect(),
            ),
        );
    }
    fields
}

fn anchor_id(task_id: &str, exported_at: std::time::SystemTime) -> String {
    let at = exported_at
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("anchor:{task_id}:{}:{:09}", at.as_secs(), at.subsec_nanos())
}

/// Build the completion anchor as audited changes (anchor row, chain entry,
/// head move) without writing anything, so a close can commit them in its
/// own transaction. Verification (whole chain, plus the legacy anchor
/// comparison when the run has no chain yet) happens here, before commit.
pub fn prepare_completion(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    exported_at: std::time::SystemTime,
) -> Result<PreparedCompletion, WeftonError> {
    let prepared = prepare_completion_inner(store, project, task_id, exported_at);
    if let Err(error) = &prepared {
        let reason = match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.clone(),
            _ => "ledger_chain_broken".to_string(),
        };
        record_chain_failure(store, project, task_id, &reason, exported_at);
    }
    prepared
}

fn prepare_completion_inner(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    exported_at: std::time::SystemTime,
) -> Result<PreparedCompletion, WeftonError> {
    verify_chain(store, project, task_id)?;
    // A run that was already completed stays bound to its seal: evidence
    // that is collected but not chained (the task's own fields, messages)
    // must still rebuild the sealed snapshot, or nothing is sealed again.
    if let Some(anchor) = latest_anchor(store, task_id)?
        && !anchor_matches_current(store, project, task_id, &anchor)?
    {
        return Err(sealed_run_changed());
    }
    let bodies = collect(store, project, task_id)?;
    let not_recorded = turns_not_recorded(&bodies);
    let bundle = seal(project, task_id, exported_at, &bodies)?;
    let (tip, count) = bundle_tip_count(&bundle)?;
    let id = anchor_id(task_id, exported_at);
    if store.get(LEDGER_ANCHORS_COLLECTION, &id)?.is_some() {
        return Err(refuse(
            wefton_foundation::core_error::ErrorCode::Conflict,
            "an anchor already exists for this export time",
            "ledger_anchor_conflict",
        ));
    }
    let prev_tip = latest_anchor(store, task_id)?.map(|anchor| anchor.tip);
    let sealed = sealed_body_hashes(&bodies)?;
    let fields = anchor_fields(
        task_id,
        &tip,
        count,
        exported_at,
        prev_tip.as_deref(),
        not_recorded,
        Some(&sealed),
    );
    let body_hash = chain_body_hash(&fields)?;
    let mut fields = fields;
    fields.insert("ledgerBodyHash".to_string(), text(&body_hash));
    let (links, _, _) = wefton_state_ports::store::ledger_chain::chain_changes(
        store,
        task_id,
        &[wefton_state_ports::store::ledger_chain::ChainLink {
            kind: "anchor",
            source_collection: LEDGER_ANCHORS_COLLECTION,
            source_id: &id,
            body_hash: &body_hash,
        }],
    )?;
    let mut changes = vec![wefton_state_ports::store::AuditedChange::Insert {
        collection: LEDGER_ANCHORS_COLLECTION.to_string(),
        record: InsertRecord {
            id: id.clone(),
            fields,
        },
    }];
    changes.extend(links);
    Ok(PreparedCompletion {
        bundle,
        tip,
        count,
        anchor_id: id,
        changes,
    })
}

/// A prepared completion anchor for a close to commit atomically.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedCompletion {
    pub bundle: JsonValue,
    pub tip: String,
    pub count: u64,
    pub anchor_id: String,
    pub changes: Vec<wefton_state_ports::store::AuditedChange>,
}

/// Identity key of one collected body inside the sealed map.
fn body_identity_key(kind: &str, sort_key: &str) -> String {
    format!("{kind}\0{sort_key}")
}

/// Content hash of one collected body: kind, sort key and canonical body.
fn body_identity_hash(kind: &str, sort_key: &str, body: &JsonValue) -> Result<String, WeftonError> {
    let (canonical, _) =
        wefton_foundation::core_error::canonical_body_digest(body).map_err(|_| {
            refuse(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "ledger record body is not hashable",
                "ledger_body_unhashable",
            )
        })?;
    let mut input = Vec::with_capacity(canonical.len() + 128);
    input.extend_from_slice(kind.as_bytes());
    input.push(0);
    input.extend_from_slice(sort_key.as_bytes());
    input.push(0);
    input.extend_from_slice(&canonical);
    Ok(wefton_foundation::sha256_hex(&input))
}

fn sealed_body_hashes(bodies: &[ChainedBody]) -> Result<BTreeMap<String, String>, WeftonError> {
    let mut hashes = BTreeMap::new();
    for body in bodies {
        hashes.insert(
            body_identity_key(&body.kind, &body.sort_key),
            body_identity_hash(&body.kind, &body.sort_key, &body.body)?,
        );
    }
    Ok(hashes)
}

/// Split live bodies into the sealed snapshot and post-seal additions.
/// A sealed body whose content changed, or a sealed body that is gone, is
/// refused as tampering; bodies the seal never contained are additions.
pub(super) fn partition_new_bodies(
    live: Vec<ChainedBody>,
    sealed: &BTreeMap<String, String>,
) -> Result<(Vec<ChainedBody>, Vec<ChainedBody>), WeftonError> {
    let mut kept = Vec::with_capacity(live.len());
    let mut added = Vec::new();
    for body in live {
        let key = body_identity_key(&body.kind, &body.sort_key);
        match sealed.get(&key) {
            None => added.push(body),
            Some(want) => {
                let got = body_identity_hash(&body.kind, &body.sort_key, &body.body)?;
                if got != *want {
                    return Err(sealed_run_changed());
                }
                kept.push(body);
            }
        }
    }
    if kept.len() != sealed.len() {
        return Err(sealed_run_changed());
    }
    Ok((kept, added))
}

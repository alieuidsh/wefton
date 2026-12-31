//! Run-ledger chain verification, export and live verification.

use super::evidence::collect_view;
use super::seal_anchor::partition_new_bodies;
use super::*;

fn decode_anchor(row: &StoredRecord) -> Option<LedgerAnchor> {
    let sealed_body_hashes = match row.fields.get("sealedBodyHashes") {
        None => None,
        Some(JsonValue::Object(entries)) => Some(
            entries
                .iter()
                .filter_map(|(key, hash)| match hash {
                    JsonValue::String(hash) => Some((key.clone(), hash.clone())),
                    _ => None,
                })
                .collect(),
        ),
        Some(_) => None,
    };
    Some(LedgerAnchor {
        id: row.id.clone(),
        task_id: field_string(&row.fields, "task_id")?,
        tip: field_string(&row.fields, "tip")?,
        count: field_u64(&row.fields, "count")?,
        exported_at: row.fields.get("exported_at").and_then(decode_date)?,
        prev_tip: field_string(&row.fields, "prev_tip"),
        turns_not_recorded: field_u64(&row.fields, "turns_not_recorded").unwrap_or(0),
        sealed_body_hashes,
    })
}

/// Read the run's latest seal, if any. Only an anchor that is linked into
/// the run's chain with its written hash counts: a row merely present in
/// the anchors collection is never taken for a seal.
pub fn latest_anchor(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<Option<LedgerAnchor>, WeftonError> {
    let linked: BTreeMap<String, String> = store
        .list(LEDGER_CHAIN_COLLECTION, &|_| true)?
        .iter()
        .filter(|row| field_string(&row.fields, "task_id").as_deref() == Some(task_id))
        .filter_map(decode_chain_entry)
        .filter(|entry| entry.source_collection == LEDGER_ANCHORS_COLLECTION)
        .map(|entry| (entry.source_id, entry.body_hash))
        .collect();
    let mut latest: Option<LedgerAnchor> = None;
    for row in store.list(LEDGER_ANCHORS_COLLECTION, &|_| true)? {
        let Some(anchor) = decode_anchor(&row) else {
            continue;
        };
        if anchor.task_id != task_id {
            continue;
        }
        let Some(written) = linked.get(&row.id) else {
            continue;
        };
        if field_string(&row.fields, "ledgerBodyHash").as_deref() != Some(written.as_str())
            || chain_body_hash(&row.fields)? != *written
        {
            continue;
        }
        let newer = latest
            .as_ref()
            .is_none_or(|prev| anchor.exported_at >= prev.exported_at);
        if newer {
            latest = Some(anchor);
        }
    }
    Ok(latest)
}

/// The next chain position for a run: sequence and previous hash, read
/// from the chain head (genesis when nothing is chained yet).
pub fn chain_next(store: &dyn StorePort, task_id: &str) -> Result<(u64, String), WeftonError> {
    match store.get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))? {
        Some(head) => {
            let count = field_u64(&head.fields, "count")
                .ok_or_else(|| chain_broken("ledger chain head has no count"))?;
            let tip = field_string(&head.fields, "tip")
                .ok_or_else(|| chain_broken("ledger chain head has no tip"))?;
            Ok((count, tip))
        }
        None => Ok((0, chain_genesis(task_id))),
    }
}

/// Build the chain entry audited change for one row about to be written in
/// the same audited batch, plus the entry's row hash.
pub fn chain_entry_change(
    task_id: &str,
    seq: u64,
    kind: &str,
    source_collection: &str,
    source_id: &str,
    prev_hash: &str,
    body_hash: &str,
) -> (wefton_state_ports::store::AuditedChange, String) {
    let row_hash = chain_row_hash(
        task_id,
        seq,
        kind,
        source_collection,
        source_id,
        prev_hash,
        body_hash,
    );
    (
        wefton_state_ports::store::AuditedChange::Insert {
            collection: LEDGER_CHAIN_COLLECTION.to_string(),
            record: InsertRecord {
                id: chain_entry_id(task_id, seq),
                fields: BTreeMap::from([
                    ("task_id".to_string(), text(task_id)),
                    (
                        "seq".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(seq)),
                    ),
                    ("kind".to_string(), text(kind)),
                    ("source_collection".to_string(), text(source_collection)),
                    ("source_id".to_string(), text(source_id)),
                    ("prev_hash".to_string(), text(prev_hash)),
                    ("row_hash".to_string(), text(&row_hash)),
                    ("body_hash".to_string(), text(body_hash)),
                ]),
            },
        },
        row_hash,
    )
}

/// Build the chain head audited change pointing at a new tip, as an insert
/// or a replace of the existing head row.
pub fn chain_head_change(
    store: &dyn StorePort,
    task_id: &str,
    tip: &str,
    count: u64,
) -> Result<wefton_state_ports::store::AuditedChange, WeftonError> {
    let fields = BTreeMap::from([
        ("task_id".to_string(), text(task_id)),
        ("tip".to_string(), text(tip)),
        (
            "count".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(count)),
        ),
    ]);
    match store.get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))? {
        Some(mut head) => {
            head.fields = fields;
            Ok(wefton_state_ports::store::AuditedChange::Replace {
                collection: LEDGER_CHAIN_COLLECTION.to_string(),
                record: head,
            })
        }
        None => Ok(wefton_state_ports::store::AuditedChange::Insert {
            collection: LEDGER_CHAIN_COLLECTION.to_string(),
            record: InsertRecord {
                id: chain_head_id(task_id),
                fields,
            },
        }),
    }
}

/// Verify the run's whole write-time chain from its first entry: entry
/// linkage and head, every entry's source row present with its written
/// hash, every anchor's `prev_tip` link, and no chained row left unlinked.
/// Rows written before chaining existed (no `ledgerBodyHash`, no entry)
/// are legacy: they are covered by bundle and anchor hashes, not here.
pub fn verify_chain(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<(), WeftonError> {
    let mut entries: Vec<ChainEntry> = Vec::new();
    for row in store.list(LEDGER_CHAIN_COLLECTION, &|_| true)? {
        if row.id == chain_head_id(task_id) {
            continue;
        }
        let Some(entry) = decode_chain_entry(&row) else {
            continue;
        };
        if field_string(&row.fields, "task_id").as_deref() != Some(task_id) {
            continue;
        }
        entries.push(entry);
    }
    // Anchors participate in every state of the chain, legacy or not:
    // their prev_tip sequence must be unbroken and ordered.
    let mut anchors: Vec<LedgerAnchor> = Vec::new();
    for row in store.list(LEDGER_ANCHORS_COLLECTION, &|_| true)? {
        if let Some(anchor) = decode_anchor(&row)
            && anchor.task_id == task_id
        {
            anchors.push(anchor);
        }
    }
    anchors.sort_by(|a, b| (a.exported_at, &a.id).cmp(&(b.exported_at, &b.id)));
    let mut expected_prev: Option<String> = None;
    for anchor in &anchors {
        if anchor.prev_tip != expected_prev {
            return Err(chain_broken(
                "anchor history does not link to the previous tip",
            ));
        }
        expected_prev = Some(anchor.tip.clone());
    }
    if entries.is_empty() {
        // A head without entries is damage. With no chain at all, marked
        // rows are still checked: a first write whose link never landed is
        // a verification failure, not a legacy run.
        if store
            .get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))?
            .is_some()
        {
            return Err(chain_broken("ledger chain head has no entries"));
        }
        return check_unlinked_rows(store, project, task_id, &BTreeSet::new());
    }
    let head = store
        .get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))?
        .ok_or_else(|| chain_broken("ledger chain head is missing"))?;
    entries.sort_by_key(|entry| entry.seq);
    let mut prev = chain_genesis(task_id);
    for (index, entry) in entries.iter().enumerate() {
        if entry.seq != index as u64 || entry.prev_hash != prev {
            return Err(chain_broken(
                "ledger chain entries are not a contiguous sequence",
            ));
        }
        let expected = chain_row_hash(
            task_id,
            entry.seq,
            &entry.kind,
            &entry.source_collection,
            &entry.source_id,
            &entry.prev_hash,
            &entry.body_hash,
        );
        if expected != entry.row_hash {
            return Err(chain_broken("ledger chain entry does not match its hash"));
        }
        let row = store
            .get(&entry.source_collection, &entry.source_id)?
            .ok_or_else(|| chain_broken("ledger chain entry's record is missing"))?;
        if field_string(&row.fields, "ledgerBodyHash").as_deref() != Some(entry.body_hash.as_str())
        {
            return Err(chain_broken(
                "ledger record no longer carries its written hash",
            ));
        }
        if chain_body_hash(&row.fields)? != entry.body_hash {
            return Err(chain_broken(
                "ledger record was edited after it was written",
            ));
        }
        prev = entry.row_hash.clone();
    }
    if field_u64(&head.fields, "count") != Some(entries.len() as u64)
        || field_string(&head.fields, "tip").as_deref() != Some(prev.as_str())
    {
        return Err(chain_broken("ledger chain head does not match its entries"));
    }
    // A row that carries a written hash but has no entry is a crash-window
    // or unlinked write: fail closed instead of blessing it.
    let linked: BTreeSet<(&str, &str)> = entries
        .iter()
        .map(|entry| (entry.source_collection.as_str(), entry.source_id.as_str()))
        .collect();
    check_unlinked_rows(store, project, task_id, &linked)
}

/// Fail when any chained-collection row of this run has no matching chain
/// entry, whether or not it carries a written hash (`ledgerBodyHash`).
fn check_unlinked_rows(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    linked: &BTreeSet<(&str, &str)>,
) -> Result<(), WeftonError> {
    let chained_rows: Vec<(String, Vec<StoredRecord>)> = vec![
        (
            crate::review::ledger::QUALITY_EVENTS_COLLECTION.to_string(),
            verdict_chain_rows(store, project, task_id)?,
        ),
        (
            "quality-events".to_string(),
            verdict_chain_rows_hyphen(store, project, task_id)?,
        ),
        (
            HOST_RUN_RECORDS_COLLECTION.to_string(),
            store
                .list(HOST_RUN_RECORDS_COLLECTION, &|_| true)?
                .into_iter()
                .filter(|row| {
                    turn_in_scope(row, task_id)
                        && (matches!(row.fields.get("ledgerBodyHash"), Some(JsonValue::String(_)))
                            || field_string(&row.fields, "projectId").as_deref() == Some(project)
                                && field_string(&row.fields, "action").as_deref()
                                    == Some("send_turn"))
                })
                .collect(),
        ),
        (
            LEDGER_ANCHORS_COLLECTION.to_string(),
            store
                .list(LEDGER_ANCHORS_COLLECTION, &|_| true)?
                .into_iter()
                .filter(|row| field_string(&row.fields, "task_id").as_deref() == Some(task_id))
                .collect(),
        ),
        (
            BLIND_REVIEWS_COLLECTION.to_string(),
            store
                .list(BLIND_REVIEWS_COLLECTION, &|_| true)?
                .into_iter()
                .filter(|row| field_string(&row.fields, "task_id").as_deref() == Some(task_id))
                .collect(),
        ),
        (
            RUNTIME_ADMISSIONS_COLLECTION.to_string(),
            store
                .list(RUNTIME_ADMISSIONS_COLLECTION, &|_| true)?
                .into_iter()
                .filter(|row| field_string(&row.fields, "taskId").as_deref() == Some(task_id))
                .collect(),
        ),
        (
            APPROVALS_COLLECTION.to_string(),
            store
                .list(APPROVALS_COLLECTION, &|_| true)?
                .into_iter()
                .filter(|row| {
                    field_string(&row.fields, "projectId").as_deref() == Some(project)
                        && field_string(&row.fields, "consumedTaskId").as_deref() == Some(task_id)
                })
                .collect(),
        ),
        (
            ACTION_AUDIT_COLLECTION.to_string(),
            store
                .list(ACTION_AUDIT_COLLECTION, &|_| true)?
                .into_iter()
                .filter(|row| {
                    field_string(&row.fields, "projectId").as_deref() == Some(project)
                        && field_string(&row.fields, "taskId").as_deref() == Some(task_id)
                })
                .collect(),
        ),
    ];
    // Every collection read here is written chained and only chained, so a
    // row of this run with no link, marked or not, is never trusted: it
    // fails verification by name.
    for (collection, rows) in chained_rows {
        for row in rows {
            let linked = linked.contains(&(collection.as_str(), row.id.as_str()))
                || (collection == "quality_events" || collection == "quality-events")
                    && (linked.contains(&("quality_events", row.id.as_str()))
                        || linked.contains(&("quality-events", row.id.as_str())));
            if !linked {
                return Err(row_unlinked(&collection, &row.id));
            }
        }
    }
    Ok(())
}

fn verdict_chain_rows(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    Ok(store
        .list(crate::review::ledger::QUALITY_EVENTS_COLLECTION, &|_| true)?
        .into_iter()
        .filter(|row| {
            field_string(&row.fields, "project_id").as_deref() == Some(project)
                && field_string(&row.fields, "task_id").as_deref() == Some(task_id)
        })
        .collect())
}

fn verdict_chain_rows_hyphen(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    Ok(store
        .list("quality-events", &|_| true)?
        .into_iter()
        .filter(|row| {
            field_string(&row.fields, "project_id").as_deref() == Some(project)
                && field_string(&row.fields, "task_id").as_deref() == Some(task_id)
        })
        .collect())
}

/// One sealed and anchored run: the export bundle plus its anchor position.
#[derive(Debug, Clone, PartialEq)]
pub struct SealedRun {
    pub bundle: JsonValue,
    pub tip: String,
    pub count: u64,
    pub anchor_id: String,
}

/// Collect the run's recorded evidence, seal it and append the anchor.
pub fn seal_and_anchor(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    exported_at: std::time::SystemTime,
) -> Result<SealedRun, WeftonError> {
    let bodies = collect(store, project, task_id)?;
    let bundle = seal(project, task_id, exported_at, &bodies)?;
    let (tip, count) = bundle_tip_count(&bundle)?;
    let anchor_id = append_anchor(
        store,
        task_id,
        &tip,
        count,
        exported_at,
        turns_not_recorded(&bodies),
    )?;
    Ok(SealedRun {
        bundle,
        tip,
        count,
        anchor_id,
    })
}

/// The rows chained into the run after one anchor: verified later appends
/// that the anchor's sealed snapshot does not contain.
fn rows_chained_after(
    store: &dyn StorePort,
    task_id: &str,
    anchor: &LedgerAnchor,
) -> Result<BTreeSet<(String, String)>, WeftonError> {
    let mut entries: Vec<ChainEntry> = store
        .list(LEDGER_CHAIN_COLLECTION, &|_| true)?
        .iter()
        .filter(|row| field_string(&row.fields, "task_id").as_deref() == Some(task_id))
        .filter_map(decode_chain_entry)
        .collect();
    entries.sort_by_key(|entry| entry.seq);
    let Some(sealed_at) = entries
        .iter()
        .find(|entry| {
            entry.source_collection == LEDGER_ANCHORS_COLLECTION && entry.source_id == anchor.id
        })
        .map(|entry| entry.seq)
    else {
        return Ok(BTreeSet::new());
    };
    let mut later = BTreeSet::new();
    for entry in entries.into_iter().filter(|entry| entry.seq > sealed_at) {
        if entry.source_collection == LEDGER_ANCHORS_COLLECTION {
            continue;
        }
        // The two quality-event spellings alias to one stored row.
        if entry.source_collection == "quality_events"
            || entry.source_collection == "quality-events"
        {
            later.insert(("quality_events".to_string(), entry.source_id.clone()));
            later.insert(("quality-events".to_string(), entry.source_id.clone()));
        } else {
            later.insert((entry.source_collection, entry.source_id));
        }
    }
    Ok(later)
}

/// The run's evidence as it stood at one anchor: everything collected now
/// except rows chained after the anchor, with the anchor's own sealed
/// not-recorded count. The second value counts the later rows left out.
fn bodies_at_anchor(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    anchor: &LedgerAnchor,
) -> Result<(Vec<ChainedBody>, u64), WeftonError> {
    let exclude = rows_chained_after(store, task_id, anchor)?;
    let later = exclude
        .iter()
        .filter(|(collection, _)| collection != "quality-events")
        .count() as u64;
    let view = View {
        exclude,
        turns_not_recorded: Some(anchor.turns_not_recorded),
    };
    Ok((collect_view(store, project, task_id, &view)?, later))
}

pub(super) fn anchor_matches_current(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    anchor: &LedgerAnchor,
) -> Result<bool, WeftonError> {
    let bodies = match anchor.sealed_body_hashes.as_ref() {
        None => bodies_at_anchor(store, project, task_id, anchor)?.0,
        Some(sealed) => {
            let live = collect_view(
                store,
                project,
                task_id,
                &View {
                    exclude: BTreeSet::new(),
                    turns_not_recorded: Some(anchor.turns_not_recorded),
                },
            )?;
            let Ok((kept, _)) = partition_new_bodies(live, sealed) else {
                return Ok(false);
            };
            kept
        }
    };
    let mut prev = genesis_hash(project, task_id, &anchor.exported_at)?;
    for (index, chained) in bodies.iter().enumerate() {
        let seq = u64::try_from(index).unwrap_or(u64::MAX);
        prev = record_hash(&prev, seq, &chained.kind, &chained.body)?;
    }
    Ok(bodies.len() as u64 == anchor.count && prev == anchor.tip)
}

/// One export of a run. Export never seals: a completed run is exported as
/// the snapshot its completion sealed, an open run as an unsealed view.
#[derive(Debug, Clone, PartialEq)]
pub struct RunExport {
    pub bundle: JsonValue,
    pub tip: String,
    pub count: u64,
    /// Whether the bundle is the snapshot sealed at completion.
    pub sealed: bool,
    /// Verified records chained after the seal, not part of this bundle.
    pub later_records: u64,
    /// Turn records the bundle reports as not recorded.
    pub turns_not_recorded: u64,
    /// Post-seal additions, chained after the sealed tip in the bundle's
    /// `after_completion` section. Empty for open runs and legacy anchors.
    pub after_completion: Vec<ChainedBody>,
}

/// Export one run without writing an anchor. The write-time chain is
/// verified first. Once the run is completed (a completion anchor exists)
/// the live records must still rebuild the sealed snapshot; a mismatch is
/// refused and audited, and the bundle is that sealed snapshot. An open run
/// exports its current records, labeled not sealed.
pub fn export_run(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    now: std::time::SystemTime,
) -> Result<RunExport, WeftonError> {
    let exported = export_run_inner(store, project, task_id, now);
    if let Err(error) = &exported
        && let Some(JsonValue::String(reason)) = error.details.get("reason")
        && (reason.starts_with("ledger_chain") || reason == "ledger_anchor_mismatch")
    {
        record_chain_failure(store, project, task_id, reason, now);
    }
    exported
}

fn export_run_inner(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    now: std::time::SystemTime,
) -> Result<RunExport, WeftonError> {
    verify_chain(store, project, task_id)?;
    let Some(anchor) = latest_anchor(store, task_id)? else {
        let bodies = collect(store, project, task_id)?;
        let bundle = seal(project, task_id, now, &bodies)?;
        let (tip, count) = bundle_tip_count(&bundle)?;
        return Ok(RunExport {
            bundle,
            tip,
            count,
            sealed: false,
            later_records: 0,
            turns_not_recorded: turns_not_recorded(&bodies),
            after_completion: Vec::new(),
        });
    };
    if let Some(sealed) = anchor.sealed_body_hashes.as_ref() {
        let live = collect_view(
            store,
            project,
            task_id,
            &View {
                exclude: BTreeSet::new(),
                turns_not_recorded: Some(anchor.turns_not_recorded),
            },
        )?;
        let (bodies, added) = partition_new_bodies(live, sealed)?;
        let bundle = seal(project, task_id, anchor.exported_at, &bodies)?;
        let (tip, count) = bundle_tip_count(&bundle)?;
        if tip != anchor.tip || count != anchor.count {
            return Err(sealed_run_changed());
        }
        let bundle = seal_after_completion(bundle, &tip, count, &added)?;
        return Ok(RunExport {
            bundle,
            tip,
            count,
            sealed: true,
            later_records: added.len() as u64,
            turns_not_recorded: turns_not_recorded(&bodies),
            after_completion: added,
        });
    }
    let (bodies, later_records) = bodies_at_anchor(store, project, task_id, &anchor)?;
    let bundle = seal(project, task_id, anchor.exported_at, &bodies)?;
    let (tip, count) = bundle_tip_count(&bundle)?;
    if tip != anchor.tip || count != anchor.count {
        return Err(sealed_run_changed());
    }
    Ok(RunExport {
        bundle,
        tip,
        count,
        sealed: true,
        later_records,
        turns_not_recorded: turns_not_recorded(&bodies),
        after_completion: Vec::new(),
    })
}

/// Chain post-seal additions after the sealed tip as the bundle's
/// `after_completion` section. The sealed `tip`/`count` stay the anchor's,
/// so the section is additive: verifiers that ignore it still check the
/// sealed snapshot. An empty addition list leaves the bundle untouched.
fn seal_after_completion(
    bundle: JsonValue,
    sealed_tip: &str,
    sealed_count: u64,
    added: &[ChainedBody],
) -> Result<JsonValue, WeftonError> {
    if added.is_empty() {
        return Ok(bundle);
    }
    let JsonValue::Object(mut header) = bundle else {
        return Err(bundle_invalid(
            "sealed bundle is not an object",
            "ledger_bundle_shape",
        ));
    };
    let mut records = Vec::with_capacity(added.len());
    let mut prev = sealed_tip.to_string();
    for (offset, chained) in added.iter().enumerate() {
        let seq = sealed_count
            .checked_add(u64::try_from(offset).unwrap_or(u64::MAX))
            .ok_or_else(|| {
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
    header.insert(
        "after_completion".to_string(),
        JsonValue::Object(BTreeMap::from([
            ("records".to_string(), JsonValue::Array(records)),
            ("tip".to_string(), text(&prev)),
            (
                "count".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(added.len() as u64)),
            ),
        ])),
    );
    Ok(JsonValue::Object(header))
}

/// Completion and export entry point: verify the whole write-time chain —
/// and, when an anchor already exists, that the live run still matches it —
/// before sealing anything. A failed verification is recorded in the audit
/// collection and refused; nothing is resealed over it.
pub fn seal_completion(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    exported_at: std::time::SystemTime,
) -> Result<SealedRun, WeftonError> {
    let mut last = None;
    let mut prepared = prepare_completion(store, project, task_id, exported_at)?;
    for _ in 0..wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES {
        match store.commit_batch(&prepared.changes) {
            Ok(_) => {
                last = None;
                break;
            }
            Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Unsupported => {
                for change in &prepared.changes {
                    apply_audited_change(store, change)?;
                }
                last = None;
                break;
            }
            Err(error) if wefton_state_ports::store::ledger_chain::chain_contended(&error) => {
                last = Some(error);
                prepared = prepare_completion(store, project, task_id, exported_at)?;
            }
            Err(error) => return Err(error),
        }
    }
    if let Some(error) = last {
        return Err(error);
    }
    Ok(SealedRun {
        bundle: prepared.bundle,
        tip: prepared.tip,
        count: prepared.count,
        anchor_id: prepared.anchor_id,
    })
}

fn apply_audited_change(
    store: &dyn StorePort,
    change: &wefton_state_ports::store::AuditedChange,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    match change {
        AuditedChange::Insert { collection, record } => {
            store.insert(collection, record)?;
        }
        AuditedChange::Replace { collection, record } => {
            store.update(collection, &record.id, Some(record.version), &mut |row| {
                *row = record.clone();
                Ok(Some(row.clone()))
            })?;
        }
        AuditedChange::Delete {
            collection,
            id,
            version,
        } => {
            store.delete(collection, id, Some(*version))?;
        }
        AuditedChange::Fence { .. } => {
            return Err(refuse(
                wefton_foundation::core_error::ErrorCode::Unsupported,
                "fenced changes are not ledger rows",
                "ledger_change_unsupported",
            ));
        }
    }
    Ok(())
}

/// Verify the live run: the whole write-time chain from its first entry,
/// then the rebuilt bundle chain against the latest anchor.
pub fn verify_live(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<VerifyReport, WeftonError> {
    verify_chain(store, project, task_id)?;
    let anchor = latest_anchor(store, task_id)?.ok_or_else(|| {
        refuse(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "no export anchor for this run; export it first",
            "ledger_anchor_missing",
        )
    })?;
    if !anchor_matches_current(store, project, task_id, &anchor)? {
        return Err(sealed_run_changed());
    }
    Ok(VerifyReport {
        project: project.to_string(),
        task: task_id.to_string(),
        records: anchor.count,
        tip: anchor.tip,
    })
}

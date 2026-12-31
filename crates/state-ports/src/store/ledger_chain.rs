//! Write-time hash chaining for ledger rows, shared by every crate that
//! writes run evidence (verdicts, turn records, admission records,
//! anchors). Each run has one chain in the `ledger-chain` collection of its
//! project store: an entry row per ledger row preserving that row's hash,
//! plus a head row pinning the entry count and tip. Rows carry their own
//! written hash in `ledgerBodyHash`; verification recomputes it from the
//! stored row, so edits and deletions after the write are detectable.

use std::collections::BTreeMap;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

use crate::store::{InsertRecord, ReadRow, StorePort};

/// Collection holding per-run chain entry and head rows.
pub const LEDGER_CHAIN_COLLECTION: &str = "ledger-chain";

const CHAIN_DOMAIN: &str = "ledger-chain-v1";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn field_string(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn field_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

fn chain_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([("reason".to_string(), text(reason))]),
    }
}

/// The chain genesis for one run.
pub fn chain_genesis(task_id: &str) -> String {
    let mut input = Vec::with_capacity(64);
    input.extend_from_slice(CHAIN_DOMAIN.as_bytes());
    input.push(0);
    input.extend_from_slice(b"genesis");
    input.push(0);
    input.extend_from_slice(task_id.as_bytes());
    wefton_foundation::sha256_hex(&input)
}

/// Id of the run's chain head row.
pub fn chain_head_id(task_id: &str) -> String {
    format!("head:{task_id}")
}

/// Id of the chain entry row at one sequence position.
pub fn chain_entry_id(task_id: &str, seq: u64) -> String {
    format!("entry:{task_id}:{seq:010}")
}

/// Hash of one ledger row's fields as written, excluding the chain field
/// itself. Recomputed at verification from the stored row.
pub fn chain_body_hash(fields: &BTreeMap<String, JsonValue>) -> Result<String, WeftonError> {
    let filtered: BTreeMap<String, JsonValue> = fields
        .iter()
        .filter(|(key, _)| key.as_str() != "ledgerBodyHash")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let (canonical, _) =
        wefton_foundation::core_error::canonical_body_digest(&JsonValue::Object(filtered))
            .map_err(|_| {
                chain_error(
                    ErrorCode::IntegrityFailure,
                    "ledger row is not hashable",
                    "ledger_body_unhashable",
                )
            })?;
    let mut input = Vec::with_capacity(canonical.len() + 32);
    input.extend_from_slice(CHAIN_DOMAIN.as_bytes());
    input.push(0);
    input.extend_from_slice(&canonical);
    Ok(wefton_foundation::sha256_hex(&input))
}

/// Hash linking one row into its run's chain.
pub fn chain_row_hash(
    task_id: &str,
    seq: u64,
    kind: &str,
    source_collection: &str,
    source_id: &str,
    prev_hash: &str,
    body_hash: &str,
) -> String {
    let mut input = Vec::with_capacity(256);
    for part in [
        CHAIN_DOMAIN,
        task_id,
        &seq.to_string(),
        kind,
        source_collection,
        source_id,
        prev_hash,
        body_hash,
    ] {
        input.extend_from_slice(part.as_bytes());
        input.push(0);
    }
    wefton_foundation::sha256_hex(&input)
}

fn apply_change(
    store: &dyn StorePort,
    change: &crate::store::AuditedChange,
) -> Result<(), WeftonError> {
    use crate::store::AuditedChange;
    match change {
        AuditedChange::Insert { collection, record } => {
            store.insert(collection, record)?;
            Ok(())
        }
        AuditedChange::Replace { collection, record } => {
            store.update(collection, &record.id, Some(record.version), &mut |row| {
                *row = record.clone();
                Ok(Some(row.clone()))
            })?;
            Ok(())
        }
        AuditedChange::Delete {
            collection,
            id,
            version,
        } => {
            store.delete(collection, id, Some(*version))?;
            Ok(())
        }
        AuditedChange::Fence { .. } => Err(chain_error(
            ErrorCode::Unsupported,
            "fenced changes are not ledger rows",
            "ledger_change_unsupported",
        )),
    }
}

/// One written row to link into a run's chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainLink<'a> {
    pub kind: &'a str,
    pub source_collection: &'a str,
    pub source_id: &'a str,
    pub body_hash: &'a str,
}

/// How many times a writer rebuilds the chain number after another writer
/// took the one it read. Each try reads the head again inside the write.
pub const CHAIN_WRITE_TRIES: usize = 32;

/// True when a write failed because another writer moved this run's chain.
pub fn chain_contended(error: &WeftonError) -> bool {
    if error.code != ErrorCode::Conflict {
        return false;
    }
    if error.details.get("reason").and_then(|value| match value {
        JsonValue::String(reason) => Some(reason.as_str()),
        _ => None,
    }) == Some("ledger_chain_contended")
    {
        return true;
    }
    error.message.contains("ledger-chain/")
}

/// What a direct chain writer reports when every try lost its number: what
/// is true and what to do, never the store's row text. A Conflict the runner
/// treats as retryable: the failed batch wrote nothing, so the next round's
/// write commits cleanly on the advanced head.
pub fn chain_exhausted() -> WeftonError {
    let mut error = chain_error(
        ErrorCode::Conflict,
        "Another writer kept updating this task's review ledger; nothing was written, try the write again",
        "ledger_chain_contended",
    );
    error
        .details
        .insert("committed".to_string(), JsonValue::Bool(false));
    error
}

/// Wait before re-reading a lost chain number: a little longer each time
/// (1ms doubling, capped at 32ms) with a random part up to as much again,
/// so a herd of writers spreads instead of colliding on every try. At most
/// about 1.5s over all tries. Sleeps on the store's timer when it has one.
pub fn chain_retry_pause(store: &dyn StorePort, attempt: u32) {
    let base = 1u64 << attempt.min(5);
    let jitter = mix_seq(attempt) % (base + 1);
    let pause = Duration::from_millis(base + jitter);
    if let Some(timer) = store.reservation_timer() {
        timer.sleep(pause);
    } else {
        std::thread::sleep(pause);
    }
}

/// Spread for the retry pause without a clock (state-ports takes no std
/// clock): a process-wide sequence mixed with the attempt, so writers
/// that collide once pause differently next time.
static PAUSE_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0x9E37_79B9_7F4A_7C15);

fn mix_seq(attempt: u32) -> u64 {
    let seq = PAUSE_SEQ.fetch_add(0x9E37_79B9_7F4A_7C15, std::sync::atomic::Ordering::Relaxed);
    let mut x = seq.wrapping_add(u64::from(attempt).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    x ^= x >> 29;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 32)
}

fn head_read(task_id: &str, head: &Option<crate::store::StoredRecord>) -> ReadRow {
    ReadRow {
        collection: LEDGER_CHAIN_COLLECTION.to_string(),
        id: chain_head_id(task_id),
        version: head.as_ref().map(|head| head.version),
    }
}

/// Build the chain entries and the single head move that link `rows`, in
/// order, into one run's chain. Nothing is written: the caller commits these
/// changes in the SAME storage transaction as the rows themselves, so no
/// stored state exists where a row is written but unlinked. Returns the
/// changes, each row's chain hash, and the head row the numbers were read
/// from, so the write can refuse a head that moved.
pub fn chain_changes(
    store: &dyn StorePort,
    task_id: &str,
    rows: &[ChainLink<'_>],
) -> Result<(Vec<crate::store::AuditedChange>, Vec<String>, ReadRow), WeftonError> {
    let mut changes = Vec::with_capacity(rows.len() + 1);
    let mut hashes = Vec::with_capacity(rows.len());
    if rows.is_empty() {
        return Ok((changes, hashes, head_read(task_id, &None)));
    }
    let head = store.get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))?;
    let read = head_read(task_id, &head);
    let (mut seq, mut prev_hash) = match &head {
        Some(head) => {
            let count = field_u64(&head.fields, "count").ok_or_else(|| {
                chain_error(
                    ErrorCode::IntegrityFailure,
                    "ledger chain head has no count",
                    "ledger_chain_broken",
                )
            })?;
            let tip = field_string(&head.fields, "tip").ok_or_else(|| {
                chain_error(
                    ErrorCode::IntegrityFailure,
                    "ledger chain head has no tip",
                    "ledger_chain_broken",
                )
            })?;
            (count, tip)
        }
        None => (0, chain_genesis(task_id)),
    };
    for row in rows {
        let row_hash = chain_row_hash(
            task_id,
            seq,
            row.kind,
            row.source_collection,
            row.source_id,
            &prev_hash,
            row.body_hash,
        );
        changes.push(crate::store::AuditedChange::Insert {
            collection: LEDGER_CHAIN_COLLECTION.to_string(),
            record: InsertRecord {
                id: chain_entry_id(task_id, seq),
                fields: BTreeMap::from([
                    ("task_id".to_string(), text(task_id)),
                    (
                        "seq".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(seq)),
                    ),
                    ("kind".to_string(), text(row.kind)),
                    ("source_collection".to_string(), text(row.source_collection)),
                    ("source_id".to_string(), text(row.source_id)),
                    ("prev_hash".to_string(), text(&prev_hash)),
                    ("row_hash".to_string(), text(&row_hash)),
                    ("body_hash".to_string(), text(row.body_hash)),
                ]),
            },
        });
        hashes.push(row_hash.clone());
        prev_hash = row_hash;
        seq += 1;
    }
    let head_fields = BTreeMap::from([
        ("task_id".to_string(), text(task_id)),
        ("tip".to_string(), text(&prev_hash)),
        (
            "count".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(seq)),
        ),
    ]);
    changes.push(match head {
        Some(mut head) => {
            head.fields = head_fields;
            crate::store::AuditedChange::Replace {
                collection: LEDGER_CHAIN_COLLECTION.to_string(),
                record: head,
            }
        }
        None => crate::store::AuditedChange::Insert {
            collection: LEDGER_CHAIN_COLLECTION.to_string(),
            record: InsertRecord {
                id: chain_head_id(task_id),
                fields: head_fields,
            },
        },
    });
    Ok((changes, hashes, read))
}

/// Apply a batch that already carries its own chain changes (built with
/// [`chain_changes`]) on a store without batch commits: the same writes in
/// order. An interrupted sequence leaves a marked row without its link,
/// which verification fails closed on.
pub fn apply_chained_sequential(
    store: &dyn StorePort,
    changes: &[crate::store::AuditedChange],
) -> Result<(), WeftonError> {
    for change in changes {
        apply_change(store, change)?;
    }
    Ok(())
}

/// Commit one ledger row together with its chain link(s) and head move in
/// ONE storage transaction, so no stored state exists where the row is
/// written but unlinked. `links` names the (task, kind) chain for each run
/// the row belongs to. Stores without batch commits fall back to sequential
/// writes, which verification still fails closed on if interrupted.
pub fn commit_chained(
    store: &dyn StorePort,
    source: crate::store::AuditedChange,
    source_collection: &str,
    source_id: &str,
    body_hash: &str,
    links: &[(&str, &str)],
) -> Result<Vec<String>, WeftonError> {
    commit_chained_with_extra(
        store,
        source,
        source_collection,
        source_id,
        body_hash,
        links,
        &|| Ok(Vec::new()),
    )
}

/// [`commit_chained`] plus extra changes committed in the same transaction,
/// e.g. an index row for the written row. Rebuilt from a fresh read on
/// every try, like the chain numbers, so a conflicted try never replays a
/// stale version.
pub fn commit_chained_with_extra(
    store: &dyn StorePort,
    source: crate::store::AuditedChange,
    source_collection: &str,
    source_id: &str,
    body_hash: &str,
    links: &[(&str, &str)],
    extra: &dyn Fn() -> Result<Vec<crate::store::AuditedChange>, WeftonError>,
) -> Result<Vec<String>, WeftonError> {
    for attempt in 0..CHAIN_WRITE_TRIES {
        if attempt > 0 {
            chain_retry_pause(store, attempt as u32 - 1);
        }
        let extra_changes = extra()?;
        let mut changes = vec![source.clone()];
        changes.extend(extra_changes.iter().cloned());
        let mut hashes = Vec::with_capacity(links.len());
        let mut reads = Vec::with_capacity(links.len());
        for (task_id, kind) in links {
            let (chain, linked, read) = chain_changes(
                store,
                task_id,
                &[ChainLink {
                    kind,
                    source_collection,
                    source_id,
                    body_hash,
                }],
            )?;
            changes.extend(chain);
            hashes.extend(linked);
            reads.push(read);
        }
        match store.commit_batch_reading(&reads, &changes) {
            Ok(_) => return Ok(hashes),
            Err(error) if error.code == ErrorCode::Unsupported => {
                apply_change(store, &source)?;
                // Best effort: an index row is a cache the next write
                // or the migration rebuilds; the row itself is durable.
                for change in &extra_changes {
                    let _ = apply_change(store, change);
                }
                let mut out = Vec::with_capacity(links.len());
                for (task_id, kind) in links {
                    out.push(chain_append(
                        store,
                        task_id,
                        kind,
                        source_collection,
                        source_id,
                        body_hash,
                    )?);
                }
                return Ok(out);
            }
            Err(error) if chain_contended(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Err(chain_exhausted())
}

/// Append one written ledger row to its run's chain and return the row's
/// chain hash. A contended sequence retries against the advanced head
/// instead of forking the chain; exhausting the retries fails closed.
pub fn chain_append(
    store: &dyn StorePort,
    task_id: &str,
    kind: &str,
    source_collection: &str,
    source_id: &str,
    body_hash: &str,
) -> Result<String, WeftonError> {
    for attempt in 0..CHAIN_WRITE_TRIES {
        if attempt > 0 {
            chain_retry_pause(store, attempt as u32 - 1);
        }
        let head = store.get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))?;
        let (seq, prev_hash) = match &head {
            Some(head) => {
                let count = field_u64(&head.fields, "count").ok_or_else(|| {
                    chain_error(
                        ErrorCode::IntegrityFailure,
                        "ledger chain head has no count",
                        "ledger_chain_broken",
                    )
                })?;
                let tip = field_string(&head.fields, "tip").ok_or_else(|| {
                    chain_error(
                        ErrorCode::IntegrityFailure,
                        "ledger chain head has no tip",
                        "ledger_chain_broken",
                    )
                })?;
                (count, tip)
            }
            None => (0, chain_genesis(task_id)),
        };
        let row_hash = chain_row_hash(
            task_id,
            seq,
            kind,
            source_collection,
            source_id,
            &prev_hash,
            body_hash,
        );
        let entry_id = chain_entry_id(task_id, seq);
        match store.get(LEDGER_CHAIN_COLLECTION, &entry_id)? {
            Some(existing) => {
                let same = field_string(&existing.fields, "row_hash").as_deref()
                    == Some(row_hash.as_str())
                    && field_string(&existing.fields, "source_id").as_deref() == Some(source_id)
                    && field_string(&existing.fields, "source_collection").as_deref()
                        == Some(source_collection);
                if !same {
                    continue;
                }
                if head.as_ref().is_some_and(|head| {
                    field_string(&head.fields, "tip").as_deref() == Some(row_hash.as_str())
                }) {
                    return Ok(row_hash);
                }
            }
            None => {
                // Another writer can take this number between the check and
                // the insert: entry ids are sequence numbers, so a conflict
                // is always contention. Read the advanced head again.
                match store.insert(
                    LEDGER_CHAIN_COLLECTION,
                    &InsertRecord {
                        id: entry_id,
                        fields: BTreeMap::from([
                            ("task_id".to_string(), text(task_id)),
                            (
                                "seq".to_string(),
                                JsonValue::Number(JsonNumber::Unsigned(seq)),
                            ),
                            ("kind".to_string(), text(kind)),
                            ("source_collection".to_string(), text(source_collection)),
                            ("source_id".to_string(), text(source_id)),
                            ("prev_hash".to_string(), text(&prev_hash)),
                            ("row_hash".to_string(), text(&row_hash)),
                            ("body_hash".to_string(), text(body_hash)),
                        ]),
                    },
                ) {
                    Ok(_) => {}
                    Err(error) if error.code == ErrorCode::Conflict => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        let head_fields = BTreeMap::from([
            ("task_id".to_string(), text(task_id)),
            ("tip".to_string(), text(&row_hash)),
            (
                "count".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(seq + 1)),
            ),
        ]);
        match head {
            None => {
                if store
                    .insert(
                        LEDGER_CHAIN_COLLECTION,
                        &InsertRecord {
                            id: chain_head_id(task_id),
                            fields: head_fields,
                        },
                    )
                    .is_err()
                {
                    continue;
                }
            }
            Some(head) => {
                let fields = head_fields.clone();
                if store
                    .update(
                        LEDGER_CHAIN_COLLECTION,
                        &chain_head_id(task_id),
                        Some(head.version),
                        &mut |row| {
                            row.fields = fields.clone();
                            Ok(Some(row.clone()))
                        },
                    )
                    .is_err()
                {
                    continue;
                }
            }
        }
        return Ok(row_hash);
    }
    Err(chain_exhausted())
}

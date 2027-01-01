use std::collections::BTreeMap;
use std::time::Duration;

use wefton_contracts::project_memory::{
    MAX_MEMORY_ENTRIES, MAX_MEMORY_ENTRY_BYTES, MAX_MEMORY_TOTAL_BYTES, MemoryEntry, prune_to_caps,
    sort_entries_oldest_first,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::redact::{held_value_registry, scrub_secrets};
use wefton_state_ports::audit::sanitize_audit_event;
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, LockOptions, StatePorts, StoredRecord,
};

pub const COLLECTION: &str = "project-memory";

/// Authenticated caller identity for project memory operations.
/// Never constructed from untrusted `--actor` CLI text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCaller {
    /// Authenticated local host operator (derived from OS user identity).
    HostOperator(String),
    /// Authenticated sandboxed agent bound by the host worker channel to one project.
    ChannelAgent {
        project_id: String,
        agent_id: String,
    },
}

impl MemoryCaller {
    pub fn actor(&self) -> String {
        match self {
            Self::HostOperator(actor) => actor.clone(),
            Self::ChannelAgent { agent_id, .. } => format!("agent:{agent_id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAddResult {
    pub entry: MemoryEntry,
    pub pruned_ids: Vec<String>,
}

fn error(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        code,
        &format!("{en} / {zh}"),
        &details,
        &held_value_registry(),
    )
}

fn text_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn unsigned_u64(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match map.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Some(*v),
        Some(JsonValue::Number(JsonNumber::Signed(v))) if *v >= 0 => u64::try_from(*v).ok(),
        _ => None,
    }
}

fn unsigned_field(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<usize> {
    unsigned_u64(map, key).and_then(|v| usize::try_from(v).ok())
}

fn memory_caps(project_record: &StoredRecord) -> (usize, usize) {
    let section = match project_record.fields.get("policy") {
        Some(JsonValue::Object(policy)) => match policy.get("limits") {
            Some(JsonValue::Object(limits)) => match limits.get("project_memory") {
                Some(JsonValue::Object(mem)) => Some(mem),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    let Some(section) = section else {
        return (MAX_MEMORY_ENTRIES, MAX_MEMORY_TOTAL_BYTES);
    };
    let max_entries = unsigned_field(section, "max_entries")
        .map(|n| n.clamp(1, MAX_MEMORY_ENTRIES))
        .unwrap_or(MAX_MEMORY_ENTRIES);
    let max_total = unsigned_field(section, "max_total_bytes")
        .map(|n| n.clamp(MAX_MEMORY_ENTRY_BYTES, MAX_MEMORY_TOTAL_BYTES))
        .unwrap_or(MAX_MEMORY_TOTAL_BYTES);
    (max_entries, max_total)
}

fn decode_entry(record: &StoredRecord) -> Option<MemoryEntry> {
    let text = text_field(&record.fields, "text")?;
    let author = text_field(&record.fields, "author").unwrap_or_else(|| "unknown".into());
    let created_at = text_field(&record.fields, "createdAt").unwrap_or_default();
    let seq = unsigned_u64(&record.fields, "seq").unwrap_or(0);
    Some(MemoryEntry {
        id: record.id.clone(),
        text,
        author,
        created_at,
        seq,
    })
}

fn require_project(state: &dyn StatePorts, project_id: &str) -> Result<StoredRecord, WeftonError> {
    state.store().get("projects", project_id)?.ok_or_else(|| {
        error(
            ErrorCode::NotFound,
            "project_not_found",
            &format!("project `{project_id}` was not found"),
            &format!("找不到專案 `{project_id}`"),
        )
    })
}

fn authorize_caller(
    state: &dyn StatePorts,
    project_id: &str,
    caller: &MemoryCaller,
    allow_agent: bool,
) -> Result<(), WeftonError> {
    match caller {
        MemoryCaller::HostOperator(actor) => {
            // The host operator identity is derived from the OS user, never
            // from `--actor` text; agents arrive as ChannelAgent. No live
            // holder is known here, so this answers exactly the person
            // question through may_lead.
            if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor,
                leader_id: None,
            }) {
                return Ok(());
            }
            Err(error(
                ErrorCode::Forbidden,
                "project_memory_forbidden",
                "authenticated host human identity is required for project memory",
                "專案記憶體需要經驗證的主機操作者身分",
            ))
        }
        MemoryCaller::ChannelAgent {
            project_id: bound_project,
            agent_id,
        } => {
            if !allow_agent {
                // Removing stays host-only: the memory API takes no clock,
                // so no live lease can be judged here, and a bare role is
                // never the seat. Refused for every agent, as before.
                return Err(error(
                    ErrorCode::Forbidden,
                    "project_memory_remove_host_only",
                    "removing project memory entries is host-only",
                    "移除專案記憶體項目僅限主機操作",
                ));
            }
            if bound_project != project_id || agent_id.is_empty() {
                return Err(error(
                    ErrorCode::Forbidden,
                    "project_memory_forbidden",
                    "agent may only access project memory for its own project",
                    "代理程式僅可存取所屬專案的記憶體",
                ));
            }
            if let Ok(Some(record)) = state.project_store(project_id)?.get("agents", agent_id) {
                let same_project =
                    text_field(&record.fields, "projectId").as_deref() == Some(project_id);
                let retired = text_field(&record.fields, "status")
                    .is_some_and(|status| status.eq_ignore_ascii_case("retired"));
                if same_project && !retired {
                    return Ok(());
                }
            }
            Err(error(
                ErrorCode::Forbidden,
                "project_memory_forbidden",
                "only an active agent in this project may access project memory",
                "只有此專案中啟用中的代理可以存取專案記憶體",
            ))
        }
    }
}

fn obligation_key(label: &str) -> String {
    let hex: String = label
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("audit.obligation/{hex}")
}

fn build_obligation(
    label: &str,
    actor: &str,
    action: &str,
    project_id: &str,
    target: &str,
    mut data: BTreeMap<String, JsonValue>,
) -> Result<AuditObligation, WeftonError> {
    let key = obligation_key(label);
    data.insert("outboxKey".to_string(), JsonValue::String(key.clone()));
    let held = held_value_registry();
    let event = sanitize_audit_event(
        actor,
        action,
        &JsonValue::String(project_id.to_string()),
        &JsonValue::String(target.to_string()),
        &JsonValue::Object(data),
        &held,
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

pub fn list_memory(
    state: &dyn StatePorts,
    project_id: &str,
    caller: &MemoryCaller,
) -> Result<Vec<MemoryEntry>, WeftonError> {
    let _ = require_project(state, project_id)?;
    authorize_caller(state, project_id, caller, true)?;
    let store = state.project_store(project_id)?;
    let stored = store.list(COLLECTION, &|_| true)?;
    let mut entries: Vec<MemoryEntry> = stored.iter().filter_map(decode_entry).collect();
    sort_entries_oldest_first(&mut entries);
    Ok(entries)
}

pub fn add_memory(
    state: &dyn StatePorts,
    clock: &dyn ClockPort,
    project_id: &str,
    caller: &MemoryCaller,
    raw_text: &str,
) -> Result<MemoryAddResult, WeftonError> {
    let project_record = require_project(state, project_id)?;
    authorize_caller(state, project_id, caller, true)?;

    let trimmed = raw_text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MEMORY_ENTRY_BYTES {
        return Err(error(
            ErrorCode::InvalidInput,
            "project_memory_text_invalid",
            &format!("memory entry text must be 1 to {MAX_MEMORY_ENTRY_BYTES} UTF-8 bytes"),
            &format!("專案記憶體內容必須為 1 至 {MAX_MEMORY_ENTRY_BYTES} 位元組的 UTF-8 文字"),
        ));
    }
    let held = held_value_registry();
    let scrubbed = scrub_secrets(trimmed, &held);
    let scrubbed = scrubbed.trim().to_string();
    if scrubbed.is_empty() || scrubbed.len() > MAX_MEMORY_ENTRY_BYTES {
        return Err(error(
            ErrorCode::InvalidInput,
            "project_memory_text_invalid",
            &format!("redacted memory entry must be 1 to {MAX_MEMORY_ENTRY_BYTES} UTF-8 bytes"),
            &format!("去敏後的專案記憶體內容必須為 1 至 {MAX_MEMORY_ENTRY_BYTES} 位元組"),
        ));
    }

    let actor = caller.actor();
    let store = state.project_store(project_id)?;
    let lock = store.acquire_file_lock(
        std::path::Path::new("project-memory.lock"),
        &LockOptions {
            timeout: Duration::from_secs(10),
            stale_after: Duration::from_secs(60),
        },
    )?;

    let result = (|| -> Result<MemoryAddResult, WeftonError> {
        let id = opaque_id_text(&new_id("mem")?).to_string();
        let created_at = crate::project_store_time::format_iso(clock.now()).ok_or_else(|| {
            error(
                ErrorCode::InvalidInput,
                "project_memory_clock_invalid",
                "system clock out of range",
                "系統時鐘超出範圍",
            )
        })?;

        let existing_records = store.list(COLLECTION, &|_| true)?;
        let mut versions = BTreeMap::new();
        let mut entries = Vec::with_capacity(existing_records.len() + 1);
        let mut max_seq = 0u64;
        for record in &existing_records {
            versions.insert(record.id.clone(), record.version);
            if let Some(entry) = decode_entry(record) {
                max_seq = max_seq.max(entry.seq);
                entries.push(entry);
            }
        }
        let seq = max_seq.saturating_add(1);
        let new_entry = MemoryEntry {
            id: id.clone(),
            text: scrubbed.clone(),
            author: actor.clone(),
            created_at: created_at.clone(),
            seq,
        };
        entries.push(new_entry.clone());

        let (max_entries, max_total_bytes) = memory_caps(&project_record);
        let pruned = prune_to_caps(&mut entries, max_entries, max_total_bytes);
        // Fair pruning can exhaust this author's older notes and still
        // select the incoming one. It has no stored version to delete.
        if pruned.iter().any(|entry| entry.id == id) {
            return Err(error(
                ErrorCode::LimitExceeded,
                "project_memory_capacity_exceeded",
                "The new note cannot fit alongside other authors' notes. Shorten it and try again.",
                "新記憶與其他作者的記憶合計超過容量。請縮短內容後重試。",
            ));
        }

        let fields = BTreeMap::from([
            ("text".to_string(), JsonValue::String(scrubbed.clone())),
            ("author".to_string(), JsonValue::String(actor.clone())),
            (
                "createdAt".to_string(),
                JsonValue::String(created_at.clone()),
            ),
            (
                "seq".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(seq)),
            ),
        ]);
        let mut changes = Vec::with_capacity(1 + pruned.len());
        changes.push(AuditedChange::Insert {
            collection: COLLECTION.to_string(),
            record: InsertRecord {
                id: id.clone(),
                fields,
            },
        });
        let mut pruned_ids = Vec::with_capacity(pruned.len());
        for old in &pruned {
            if let Some(&version) = versions.get(&old.id) {
                changes.push(AuditedChange::Delete {
                    collection: COLLECTION.to_string(),
                    id: old.id.clone(),
                    version,
                });
                pruned_ids.push(old.id.clone());
            }
        }

        let mut obligations = Vec::with_capacity(2);
        obligations.push(build_obligation(
            &format!("pm:add:{project_id}:{id}"),
            &actor,
            "project.memory.add",
            project_id,
            &id,
            BTreeMap::from([
                ("entryId".into(), JsonValue::String(id.clone())),
                (
                    "bytes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(scrubbed.len() as u64)),
                ),
            ]),
        )?);
        if !pruned_ids.is_empty() {
            obligations.push(build_obligation(
                &format!("pm:pruned:{project_id}:{id}"),
                &actor,
                "project.memory.pruned",
                project_id,
                COLLECTION,
                BTreeMap::from([
                    (
                        "prunedCount".into(),
                        JsonValue::Number(JsonNumber::Unsigned(pruned_ids.len() as u64)),
                    ),
                    (
                        "prunedIds".into(),
                        JsonValue::Array(
                            pruned_ids
                                .iter()
                                .map(|pid| JsonValue::String(pid.clone()))
                                .collect(),
                        ),
                    ),
                ]),
            )?);
        }

        // Single atomic transaction committing insert, prune deletes, and audit obligations.
        crate::project_store::settle_audited_commit(
            store.commit_audited_at_head(&changes, &obligations),
        )?;

        Ok(MemoryAddResult {
            entry: new_entry,
            pruned_ids,
        })
    })();
    let _ = lock.release();
    result
}

pub fn remove_memory(
    state: &dyn StatePorts,
    project_id: &str,
    caller: &MemoryCaller,
    entry_id: &str,
) -> Result<MemoryEntry, WeftonError> {
    let _ = require_project(state, project_id)?;
    authorize_caller(state, project_id, caller, false)?;
    let actor = caller.actor();
    let store = state.project_store(project_id)?;
    let lock = store.acquire_file_lock(
        std::path::Path::new("project-memory.lock"),
        &LockOptions {
            timeout: Duration::from_secs(10),
            stale_after: Duration::from_secs(60),
        },
    )?;

    let result = (|| -> Result<MemoryEntry, WeftonError> {
        let Some(stored) = store.get(COLLECTION, entry_id)? else {
            return Err(error(
                ErrorCode::NotFound,
                "project_memory_not_found",
                &format!("project memory entry `{entry_id}` was not found"),
                &format!("找不到專案記憶體項目 `{entry_id}`"),
            ));
        };
        let entry = decode_entry(&stored).ok_or_else(|| {
            error(
                ErrorCode::IntegrityFailure,
                "project_memory_corrupt",
                "stored project memory entry is malformed",
                "儲存的專案記憶體項目格式損毀",
            )
        })?;
        let op_nonce = opaque_id_text(&new_id("pmrm")?).to_string();
        let changes = [AuditedChange::Delete {
            collection: COLLECTION.to_string(),
            id: entry_id.to_string(),
            version: stored.version,
        }];
        let obligations = [build_obligation(
            &format!("pm:remove:{project_id}:{entry_id}:{op_nonce}"),
            &actor,
            "project.memory.remove",
            project_id,
            entry_id,
            BTreeMap::from([("entryId".into(), JsonValue::String(entry_id.to_string()))]),
        )?];
        crate::project_store::settle_audited_commit(
            store.commit_audited_at_head(&changes, &obligations),
        )?;
        Ok(entry)
    })();
    let _ = lock.release();
    result
}

#[cfg(test)]
#[path = "project_memory_tests.rs"]
mod tests;

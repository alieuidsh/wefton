//! Compare the prompt bytes sent by one seat with a separate fingerprint of
//! their inputs. Only the hashes and pending turn IDs are stored.

use super::l1_staging::PreparedL1Launch;
use std::time::Duration;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_session_rules::role_context::PackInput;
use wefton_state_ports::store::{
    AdvisoryLock, AuditedChange, InsertRecord, LockOptions, StorePort, StoredRecord,
};

const COLLECTION: &str = "prompt-prefixes";
const NOTICES: &str = "prompt-prefix-notices";
const PAGE: usize = 128;

pub(super) fn seat_fields(pack: &mut PackInput) -> usize {
    let stable = |(name, value): &(String, String)| {
        matches!(
            name.as_str(),
            "rights.fs"
                | "rights.workspace"
                | "rights.network"
                | "sources"
                | "precheck"
                | "tiers"
                | "retention"
                | "checks"
                | "large_files"
        ) && value.len() <= pack.inline_cap_chars.min(pack.pack_ceiling_bytes / 8)
            || name == "project_memory"
                && value.chars().count()
                    <= wefton_session_rules::project_memory::MEMORY_PACK_MAX_BYTES
                && !value.starts_with("project memory unavailable:")
    };
    pack.fields.sort_by_key(|field| !stable(field));
    pack.fields.iter().take_while(|field| stable(field)).count()
}

pub(super) fn source_digest(
    runtime: &str,
    pack: &PackInput,
    seat_fields: usize,
    l1: Option<&PreparedL1Launch>,
) -> String {
    let mut fields: Vec<_> = pack.fields[..seat_fields].iter().collect();
    fields.sort_unstable();
    let l1 = l1.map(|l1| {
        serde_json::json!({
            "profile": l1.profile,
            "role_text": l1.l1_text,
            "pointer": l1.pointer_line,
            "details": l1.inline_details(),
            "staged": l1.staged.is_some(),
        })
    });
    let sources = serde_json::json!({
        "runtime": runtime,
        "role": pack.role,
        "role_prompt": l1,
        "fields": fields,
    });
    wefton_foundation::sha256_hex(sources.to_string().as_bytes())
}

pub(super) fn record(
    store: &dyn StorePort,
    agent: &str,
    turn: &str,
    sources: String,
    prompt: &str,
) -> Result<(), WeftonError> {
    let actual = JsonValue::String(wefton_foundation::sha256_hex(prompt.as_bytes()));
    let sources = JsonValue::String(sources);
    // A lost acknowledgement can leave the baseline and notice committed.
    // Re-read both before another attempt, never resend the turn.
    match save(store, agent, turn, sources.clone(), actual.clone()) {
        Err(error) if !wefton_foundation::core_error::is_schema_write_refusal(&error) => {
            save(store, agent, turn, sources, actual)
        }
        result => result,
    }
}

fn save(
    store: &dyn StorePort,
    agent: &str,
    turn: &str,
    sources: JsonValue,
    actual: JsonValue,
) -> Result<(), WeftonError> {
    let Some(mut row) = store.get(COLLECTION, agent)? else {
        store.insert(
            COLLECTION,
            &InsertRecord {
                id: agent.into(),
                fields: [("sources".into(), sources), ("prefix".into(), actual)].into(),
            },
        )?;
        return Ok(());
    };
    let same_sources = row.fields.get("sources") == Some(&sources);
    if same_sources && row.fields.get("prefix") == Some(&actual) {
        return Ok(());
    }
    row.fields.insert("sources".into(), sources);
    row.fields.insert("prefix".into(), actual);
    if !same_sources {
        store.update(COLLECTION, agent, Some(row.version), &mut |_| {
            Ok(Some(row.clone()))
        })?;
        return Ok(());
    }
    let mut changes = vec![AuditedChange::Replace {
        collection: COLLECTION.into(),
        record: row,
    }];
    if store.get(NOTICES, turn)?.is_none() {
        changes.push(AuditedChange::Insert {
            collection: NOTICES.into(),
            record: InsertRecord {
                id: turn.into(),
                fields: [("agent".into(), JsonValue::String(agent.into()))].into(),
            },
        });
    }
    store.commit_batch(&changes)?;
    Ok(())
}

pub(super) fn report_unavailable(
    store: &dyn StorePort,
    turn: &wefton_contracts::turn_contract::TurnRequest,
    at_ms: u64,
) -> Result<(), WeftonError> {
    use wefton_state_ports::leader_inbox;
    let id = &turn.turn_id;
    let agent = &turn.agent_id;
    leader_inbox::tell(store, || {
        Ok(vec![leader_inbox::enqueue(
            store,
            &turn.project_id,
            leader_inbox::Notice {
                id: format!("prompt-prefix/{id}"),
                kind: "prompt_prefix_unavailable".into(),
                agent: agent.clone(),
                text: format!(
                    "Could not check the prompt prefix for {agent} on turn {id}. / 無法檢查 {agent} 在回合 {id} 的提示詞前綴。"
                ),
                at_ms,
            },
        )?])
    })
}

pub struct PrefixNotices<'a> {
    store: &'a dyn StorePort,
    rows: Vec<StoredRecord>,
    lock: Box<dyn AdvisoryLock>,
}

impl PrefixNotices<'_> {
    pub fn turns(&self) -> impl Iterator<Item = (&str, &str)> {
        self.rows
            .iter()
            .filter_map(|row| match row.fields.get("agent") {
                Some(JsonValue::String(agent)) => Some((agent.as_str(), row.id.as_str())),
                _ => None,
            })
    }

    /// One transaction acknowledges the page only after status flushes it.
    pub fn acknowledge(self) -> Result<(), WeftonError> {
        let changes: Vec<_> = self
            .rows
            .into_iter()
            .map(|row| AuditedChange::Delete {
                collection: NOTICES.into(),
                id: row.id,
                version: row.version,
            })
            .collect();
        self.store.commit_batch(&changes)?;
        self.lock.release()
    }
}

pub fn pending_notices(store: &dyn StorePort) -> Result<Option<PrefixNotices<'_>>, WeftonError> {
    if store.list_page(NOTICES, "", 1)?.is_empty() {
        return Ok(None);
    }
    let lock = store.acquire_file_lock(
        std::path::Path::new("prompt-prefix-status.lock"),
        &LockOptions {
            timeout: Duration::from_secs(2),
            stale_after: Duration::from_secs(30),
        },
    )?;
    let rows = store.list_page(NOTICES, "", PAGE)?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some(PrefixNotices { store, rows, lock }))
}

#[cfg(test)]
#[test]
fn skill_changes_leave_prompt_prefix_byte_identical() {
    use wefton_session_rules::role_context::{PackInput, Rights, render_pack_with_prefix};
    let pack = |skills: &str| PackInput {
        role: "worker".into(),
        project_id: "p".into(),
        agent_id: "a".into(),
        rights: Rights {
            fs: "read".into(),
            workspace: "work".into(),
            network: "off".into(),
        },
        fields: vec![
            ("skills".into(), skills.into()),
            ("sources".into(), "network off".into()),
        ],
        dead_ends: None,
        must_read: vec![],
        required: vec![],
        index: vec![],
        inline_cap_chars: 8000,
        pack_ceiling_bytes: 49152,
    };
    let render = |mut pack: PackInput| {
        let stable = seat_fields(&mut pack);
        render_pack_with_prefix(&pack, stable)
    };
    let first = render(pack("alpha, beta"));
    let second = render(pack("gamma"));
    assert_eq!(
        &first.text[..first.prefix_bytes],
        &second.text[..second.prefix_bytes]
    );
    assert!(first.text.contains("alpha, beta"));
    assert!(second.text.contains("gamma"));
}

#[cfg(test)]
#[path = "prompt_prefix_cachehit_tests.rs"]
mod cachehit_r2;

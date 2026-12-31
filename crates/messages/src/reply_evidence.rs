use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::messages::reply_evidence as evidence;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary};
use wefton_state_ports::store::{
    InsertRecord, StatePorts, project_lock::ProjectLock, reservation::timed_out,
};

const SAVE_LOCK_WAIT: Duration = Duration::from_millis(200);

pub fn failure_text(reason: &str) -> String {
    format!("The full answer could not be saved ({reason}). / 無法保存完整回覆（{reason}）。")
}

pub fn write_refused(reason: &str) -> bool {
    matches!(
        reason,
        "evidence_unavailable" | wefton_foundation::disk_full::FULL_REASON
    )
}

#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub project: &'a str,
    pub turn: &'a str,
    pub agent: &'a str,
    pub message: &'a str,
    pub task: Option<&'a str>,
    pub at: SystemTime,
}

/// Reserves a name for the turn, then publishes the complete file atomically.
pub fn save(
    state: &dyn StatePorts,
    source: Source<'_>,
    clean: &str,
) -> Result<evidence::SavedReply, &'static str> {
    save_with_reply_id(state, source, clean, source.turn)
}

pub fn save_with_reply_id(
    state: &dyn StatePorts,
    source: Source<'_>,
    clean: &str,
    reply_id: &str,
) -> Result<evidence::SavedReply, &'static str> {
    let result = save_inner(state, source, clean);
    if let Err(reason) = result
        && write_refused(reason)
    {
        let text = failure_text(reason);
        wefton_foundation::eprintln_clean!("{text}");
        if let Err(error) = tell_leader(state, source, reply_id, &text) {
            wefton_foundation::eprintln_clean!(
                "reply evidence notice could not be queued: {}",
                error.message
            );
        }
    }
    result
}

fn tell_leader(
    state: &dyn StatePorts,
    source: Source<'_>,
    reply_id: &str,
    text: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::leader_inbox::{Notice, enqueue, tell};
    use wefton_state_ports::store::AuditedChange;
    const NOTICES: &str = "reply-evidence-notices";
    if !evidence::valid_id(source.project) || !evidence::valid_id(source.turn) {
        return Ok(());
    }
    let store = state.project_store(source.project)?;
    let at_ms = source.at.duration_since(UNIX_EPOCH).map_or(0, |duration| {
        u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
    });
    tell(store, || {
        if store.get(NOTICES, source.turn)?.is_some() {
            return Ok(Vec::new());
        }
        Ok(vec![
            AuditedChange::Insert {
                collection: NOTICES.into(),
                record: InsertRecord {
                    id: source.turn.into(),
                    fields: Default::default(),
                },
            },
            enqueue(
                store,
                source.project,
                Notice {
                    id: format!("reply-evidence-failure:{}", source.turn),
                    kind: "reply_evidence_failure".into(),
                    agent: source.agent.into(),
                    text: format!("Reply {reply_id} (turn {}). {text}", source.turn),
                    at_ms,
                },
            )?,
        ])
    })
}

fn save_inner(
    state: &dyn StatePorts,
    source: Source<'_>,
    clean: &str,
) -> Result<evidence::SavedReply, &'static str> {
    let canonical = evidence::path(source.project, source.turn).ok_or("invalid_id")?;
    let kept = &clean.as_bytes()[..clean.floor_char_boundary(evidence::MAX_BYTES)];
    let reason_of = |error: WeftonError| -> &'static str {
        match error.details.get("reason") {
            Some(JsonValue::String(r)) if r == wefton_foundation::disk_full::FULL_REASON => {
                wefton_foundation::disk_full::FULL_REASON
            }
            _ if timed_out(&error) => evidence::BUSY,
            _ if error.code == ErrorCode::Conflict => "evidence_conflict",
            _ => "evidence_unavailable",
        }
    };
    let lock = match ProjectLock::acquire_within(state.store(), source.project, SAVE_LOCK_WAIT) {
        Ok(lock) => Some(lock),
        Err(error) if timed_out(&error) => None,
        Err(error) => return Err(reason_of(error)),
    };
    let store = state.project_store(source.project).map_err(reason_of)?;
    let mut fields: std::collections::BTreeMap<String, JsonValue> =
        std::collections::BTreeMap::from([
            ("agentId".into(), JsonValue::String(source.agent.into())),
            ("messageId".into(), JsonValue::String(source.message.into())),
        ]);
    if let Some(task_id) = source.task {
        fields.insert("taskId".into(), JsonValue::String(task_id.into()));
    }
    let existing = store
        .get(evidence::COLLECTION, source.turn)
        .map_err(reason_of)?;
    let root = crate::msg_failures::open_data_dir(state)
        .map_err(reason_of)?
        .ok_or("evidence_unavailable")?;
    if existing
        .as_ref()
        .is_none_or(|row| !row.fields.contains_key(evidence::REMOVED_AT))
    {
        let base = Path::new(evidence::DIRECTORY);
        let project = base.join(source.project);
        let directory = project.join(evidence::REPLIES);
        for path in [base, &project, &directory] {
            ensure_dir(root.as_ref(), path).map_err(reason_of)?;
        }
        for path in [&project, base, Path::new("")] {
            root.sync_directory(path).map_err(reason_of)?;
        }
    }
    let binding = match existing {
        Some(row) => row,
        None => {
            if lock.is_none() {
                let id = wefton_foundation::core_ids::new_id("reply").map_err(reason_of)?;
                fields.insert(
                    evidence::FILE_ID.into(),
                    JsonValue::String(wefton_foundation::core_ids::opaque_id_text(&id).into()),
                );
            } else if root.stat(&canonical).map_err(reason_of)?.is_some()
                && root
                    .read_bounded(&canonical, kept.len() + 1)
                    .map_err(reason_of)?
                    != kept
            {
                return Err("evidence_conflict");
            }
            let record = InsertRecord {
                id: source.turn.into(),
                fields: fields.clone(),
            };
            match store.insert(evidence::COLLECTION, &record) {
                Ok(commit) => commit.value,
                Err(error) if error.code == ErrorCode::Conflict => store
                    .get(evidence::COLLECTION, source.turn)
                    .map_err(reason_of)?
                    .ok_or("evidence_conflict")?,
                Err(error) => return Err(reason_of(error)),
            }
        }
    };
    if ["agentId", "messageId"]
        .iter()
        .any(|key| binding.fields.get(*key) != fields.get(*key))
    {
        return Err("evidence_conflict");
    }
    let target = evidence::bound_path(source.project, &binding).ok_or("invalid_id")?;
    let saved =
        evidence::SavedReply::from_binding(source.project, &binding, kept.len() < clean.len())
            .ok_or("invalid_id")?;
    if binding.fields.contains_key(evidence::REMOVED_AT) {
        if root.stat(&target).map_err(reason_of)?.is_some()
            && root
                .read_bounded(&target, kept.len() + 1)
                .map_err(reason_of)?
                != kept
        {
            return Err("evidence_conflict");
        }
        return Ok(saved);
    }
    if !publish_reply(root.as_ref(), &target, kept).map_err(reason_of)? {
        return Err("evidence_conflict");
    }
    Ok(saved)
}

fn publish_reply(
    root: &dyn FilesystemBoundary,
    target: &Path,
    kept: &[u8],
) -> Result<bool, WeftonError> {
    let matches = || {
        let Some(identity) = root.stat(target)? else {
            return Ok(false);
        };
        if root.read_bounded(target, kept.len() + 1)? != kept {
            return Ok(false);
        }
        // A prior publisher may have stopped after the rename and before
        // flushing its destination directory.
        root.acquire_owned(target, &identity, "reply-evidence")?
            .sync()?;
        Ok(true)
    };
    if root.stat(target)?.is_some() {
        return matches();
    }
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(bad_id)?;
    let id = wefton_foundation::core_ids::new_id("reply")?;
    let temp = target.with_file_name(format!(
        ".{name}.tmp-{}",
        wefton_foundation::core_ids::opaque_id_text(&id)
    ));
    let mut file = root.create_file(&temp, kept, 0o600)?;
    let mut renamed = false;
    let result = (|| {
        file.sync()?;
        let mut destination = root.new_rename_destination(target)?;
        file.rename(destination.as_mut())?;
        renamed = true;
        file.sync()
    })();
    if !renamed {
        let _ = file.remove();
    }
    match result {
        Ok(()) => Ok(true),
        Err(error) if error.code == ErrorCode::Conflict => matches(),
        Err(error) => Err(error),
    }
}

fn bad_id() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Invalid saved reply path / 已保留回覆路徑無效".into(),
        details: Default::default(),
    }
}

fn ensure_dir(root: &dyn FilesystemBoundary, path: &Path) -> Result<(), WeftonError> {
    match root.stat(path)? {
        Some(identity) if identity.kind == EntryKind::Directory => Ok(()),
        Some(_) => Err(bad_id()),
        None => match root.create_private_directory(path) {
            Err(error)
                if error.code == ErrorCode::Conflict
                    && root
                        .stat(path)?
                        .is_some_and(|id| id.kind == EntryKind::Directory) =>
            {
                Ok(())
            }
            result => result.map(|_| ()),
        },
    }
}

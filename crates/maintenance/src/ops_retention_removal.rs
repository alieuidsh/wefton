//! A manual removal has exactly one private destination. Before the rename
//! the original must pass all checks again. After it only the recorded
//! identity at the private name can be finished, even if the original
//! working folder has already been recreated.
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text, validate_id};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary};
use wefton_state_ports::store::{
    InsertRecord, StatePorts, StorePort, StoredRecord, default_lock_options,
};

const COLLECTION: &str = "retention-removal";
const COPY: &str = "copy";
const MANUAL: &str = "manual";

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Cannot verify interrupted removal / 無法驗證中斷的移除作業".into(),
        details: [(
            "reason".into(),
            JsonValue::String("retention_removal_invalid".into()),
        )]
        .into(),
    }
}

fn stage(id: &str) -> PathBuf {
    PathBuf::from(format!(".wefton-removing-{id}"))
}

fn decode(row: &StoredRecord) -> Result<(PathBuf, EntryIdentity), WeftonError> {
    let number = |key| match row.fields.get(key) {
        Some(JsonValue::Number(v)) => v.as_u64().ok_or_else(invalid),
        _ => Err(invalid()),
    };
    let Some(JsonValue::String(id)) = row.fields.get("removalId") else {
        return Err(invalid());
    };
    if !id.starts_with("removal_") || validate_id(id).is_err() {
        return Err(invalid());
    }
    let kind = match row.fields.get("directory") {
        Some(JsonValue::Bool(true)) => EntryKind::Directory,
        Some(JsonValue::Bool(false)) if row.id == MANUAL => EntryKind::File,
        _ => return Err(invalid()),
    };
    let nanos = number("nanos")?;
    if nanos >= 1_000_000_000 {
        return Err(invalid());
    }
    let birth_time = UNIX_EPOCH
        .checked_add(Duration::new(number("seconds")?, nanos as u32))
        .ok_or_else(invalid)?;
    Ok((
        stage(id),
        EntryIdentity {
            device: number("device")?,
            inode: number("inode")?,
            birth_time,
            kind,
        },
    ))
}

fn recover(
    store: &dyn StorePort,
    boundary: &dyn FilesystemBoundary,
    row: StoredRecord,
) -> Result<(), WeftonError> {
    let (path, expected) = decode(&row)?;
    if let Some(actual) = boundary.stat(&path)? {
        if actual != expected {
            return Err(invalid());
        }
        boundary.retire_entry(None, &path, &expected, None, &row.id)?;
    }
    store.delete(COLLECTION, &row.id, Some(row.version))?;
    Ok(())
}

fn remove(
    store: &dyn StorePort,
    boundary: &dyn FilesystemBoundary,
    source: &Path,
    expected: &EntryIdentity,
    part: &str,
) -> Result<(), WeftonError> {
    let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    let birth = expected
        .birth_time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    let id = new_id("removal")?;
    let name = opaque_id_text(&id);
    let target = stage(name);
    if boundary.stat(&target)?.is_some() {
        return Err(invalid());
    }
    let record = store.insert(
        COLLECTION,
        &InsertRecord {
            id: part.into(),
            fields: [
                ("removalId".into(), JsonValue::String(name.into())),
                ("device".into(), number(expected.device)),
                ("inode".into(), number(expected.inode)),
                ("seconds".into(), number(birth.as_secs())),
                ("nanos".into(), number(birth.subsec_nanos().into())),
                (
                    "directory".into(),
                    JsonValue::Bool(expected.kind == EntryKind::Directory),
                ),
            ]
            .into(),
        },
    )?;
    boundary.retire_entry(Some(source), &target, expected, None, part)?;
    store.delete(COLLECTION, part, Some(record.value.version))?;
    Ok(())
}

/// Manual prune already owns maintenance.lock.
pub(crate) fn recover_manual(
    store: &dyn StorePort,
    boundary: &dyn FilesystemBoundary,
) -> Result<(), WeftonError> {
    if let Some(row) = store.get(COLLECTION, MANUAL)? {
        recover(store, boundary, row)?;
    }
    Ok(())
}

pub(crate) fn remove_manual(
    store: &dyn StorePort,
    boundary: &dyn FilesystemBoundary,
    path: &Path,
    expected: &EntryIdentity,
) -> Result<(), WeftonError> {
    // An earlier file of this pass may have stopped half way on a busy
    // store and been left for later: finish it before its record is reused.
    recover_manual(store, boundary)?;
    remove(store, boundary, path, expected, MANUAL)
}

fn copies(
    state: &dyn StatePorts,
    project: &str,
    data: &Path,
    source: Option<(&Path, &EntryIdentity)>,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    let mut options = default_lock_options();
    options.timeout = Duration::ZERO;
    let lock = state
        .store()
        .acquire_file_lock(&data.join("locks/copy-removal.lock"), &options)?;
    let result = (|| {
        let pending = store.get(COLLECTION, COPY)?;
        if pending.is_none() && source.is_none() {
            return Ok(());
        }
        let boundary = crate::ops_cleanup::open_boundary(state, data)?;
        let result = (|| {
            if let Some(row) = pending {
                recover(store, boundary.as_ref(), row)?;
            }
            if let Some((path, expected)) = source {
                let relative = path.strip_prefix(data).map_err(|_| invalid())?;
                remove(store, boundary.as_ref(), relative, expected, COPY)?;
            }
            Ok(())
        })();
        result.and(boundary.close())
    })();
    result.and(lock.release())
}

pub(crate) fn recover_copies(
    state: &dyn StatePorts,
    project: &str,
    data: &Path,
) -> Result<(), WeftonError> {
    copies(state, project, data, None)
}

pub(crate) fn remove_copy(
    state: &dyn StatePorts,
    project: &str,
    data: &Path,
    path: &Path,
    expected: &EntryIdentity,
) -> Result<(), WeftonError> {
    copies(state, project, data, Some((path, expected)))
}

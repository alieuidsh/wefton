use std::{collections::BTreeMap, path::Path, time::UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{
    filesystem::{EntryIdentity, EntryKind},
    store::{InsertRecord, StatePorts},
};

const TABLE: &str = "windows-writer-allocations";

fn refused() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "The private writer allocation could not be verified / 無法驗證寫入者的私人工作區"
            .into(),
        details: [(
            "reason".into(),
            JsonValue::String("win_writer_allocation_unconfirmed".into()),
        )]
        .into(),
    }
}

pub fn directory_key(identity: &EntryIdentity) -> Result<String, WeftonError> {
    if identity.kind != EntryKind::Directory {
        return Err(refused());
    }
    let birth = identity
        .birth_time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| refused())?;
    Ok(format!(
        "ntfs-v1:{:x}:{:x}:{}",
        identity.device,
        identity.inode,
        birth.as_nanos()
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterAllocation {
    pub path: String,
    pub repository: String,
    pub branch: String,
    pub base: String,
    pub root: String,
    pub parent: String,
    pub metadata: String,
    pub integration: String,
}

fn key(path: &str) -> String {
    wefton_foundation::sha256_hex(path.to_lowercase().as_bytes())
}

pub(crate) fn record(
    state: &dyn StatePorts,
    project: &str,
    writer: &super::WriterWorktree,
) -> Result<(), WeftonError> {
    let Some(allocation) = super::ownership::allocation(state.filesystem(), writer)? else {
        return Ok(());
    };
    let id = key(&allocation.path);
    let store = state.project_store(project)?;
    let fields: BTreeMap<_, _> = [
        ("path", allocation.path),
        ("repository", allocation.repository),
        ("branch", allocation.branch),
        ("base", allocation.base),
        ("rootIdentity", allocation.root),
        ("parentIdentity", allocation.parent),
        ("metadataIdentity", allocation.metadata),
        ("integrationIdentity", allocation.integration),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), JsonValue::String(value)))
    .collect();
    if let Some(previous) = store.get(TABLE, &id)? {
        store.update(TABLE, &id, Some(previous.version), &mut |row| {
            row.fields.clone_from(&fields);
            Ok(Some(row.clone()))
        })?;
    } else {
        store.insert(TABLE, &InsertRecord { id, fields })?;
    }
    Ok(())
}

pub fn read_allocation(
    state: &dyn StatePorts,
    project: &str,
    path: &str,
) -> Result<WriterAllocation, WeftonError> {
    let row = state
        .project_store(project)?
        .get(TABLE, &key(path))?
        .ok_or_else(refused)?;
    let get = |key| match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value.clone()),
        _ => Err(refused()),
    };
    let current = WriterAllocation {
        path: get("path")?,
        repository: get("repository")?,
        branch: get("branch")?,
        base: get("base")?,
        root: get("rootIdentity")?,
        parent: get("parentIdentity")?,
        metadata: get("metadataIdentity")?,
        integration: get("integrationIdentity")?,
    };
    let root = Path::new(path);
    let repo = Path::new(&current.repository);
    let fs = state.filesystem();
    let identity = |path: &Path| {
        let pin = fs.checked_path(path, false)?;
        pin.check()?;
        pin.check_parents()?;
        directory_key(&pin.identity().ok_or_else(refused)?)
    };
    if current.path != path
        || identity(root)? != current.root
        || identity(root.parent().ok_or_else(refused)?)? != current.parent
        || identity(&root.join(".git"))? != current.metadata
        || identity(&repo.join(".git"))? != current.integration
        || current.root == current.integration
    {
        return Err(refused());
    }
    Ok(current)
}

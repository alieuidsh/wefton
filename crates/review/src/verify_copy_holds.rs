use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

static HOLD_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub const HOLD_COLLECTION: &str = "check-copy-holds";

pub const MAX_PENDING_HOLDS: usize = 64;

pub const REASON_ALLOCATED: &str = "allocated";
pub const REASON_RUNNING: &str = "running";
pub const REASON_UNCONFIRMED: &str = "cleanup-unconfirmed";
pub const REASON_RELEASE_FAILED: &str = "release-failed";

pub trait CheckClosureSource: Send + Sync {
    fn closure_confirmed(&self, hold: &CopyHoldRecord) -> Result<bool, WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyIdentity {
    pub device: u64,
    pub inode: u64,
    pub birth_nanos: u64,
    pub kind: String,
}

impl CopyIdentity {
    pub fn from_entry(identity: &EntryIdentity) -> Self {
        let nanos = identity
            .birth_time
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Self {
            device: identity.device,
            inode: identity.inode,
            birth_nanos: u64::try_from(nanos).unwrap_or(u64::MAX),
            kind: match identity.kind {
                EntryKind::File => "file".into(),
                EntryKind::Directory => "directory".into(),
            },
        }
    }
}

pub fn ledger_full() -> WeftonError {
    WeftonError {
        code: ErrorCode::LimitExceeded,
        message: "check copy hold ledger is full".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("copy_hold_ledger_full".into()),
        )]),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckTaskPhase {
    BeforeReport,
    Reported,
}

pub trait CheckCancelSource: Send + Sync {
    fn cancelled(&self, cancel_ref: &str, phase: CheckTaskPhase) -> Result<bool, WeftonError>;

    fn hold_read_connection(&self) -> Option<Box<dyn std::any::Any>> {
        None
    }
}

pub struct TaskCancelSource {
    state: Arc<dyn StatePorts>,
}

impl TaskCancelSource {
    pub fn new(state: Arc<dyn StatePorts>) -> Self {
        Self { state }
    }
}

impl CheckCancelSource for TaskCancelSource {
    fn hold_read_connection(&self) -> Option<Box<dyn std::any::Any>> {
        self.state.store().hold_read_connection()
    }

    fn cancelled(&self, cancel_ref: &str, phase: CheckTaskPhase) -> Result<bool, WeftonError> {
        Ok(match self.state.store().get("tasks", cancel_ref)? {
            None => true,
            Some(task) => !matches!(
                task.fields.get("state"),
                Some(JsonValue::String(state)) if match phase {
                    CheckTaskPhase::BeforeReport => matches!(state.as_str(), "ASSIGNED" | "IN_PROGRESS"),
                    CheckTaskPhase::Reported => state == "REPORTED",
                }
            ),
        })
    }
}

pub fn hold_id(path: &std::path::Path) -> String {
    let mut digest = Sha256::new();
    digest.update(b"wefton-check-copy-hold-v1\0");
    digest.update(path.to_string_lossy().as_bytes());
    let hex: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("hold_{}", &hex[..32])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyHoldRecord {
    pub id: String,
    pub path: PathBuf,
    pub reason: String,
    pub cancel_ref: Option<String>,
    pub identity: Option<CopyIdentity>,
}

impl CopyHoldRecord {
    pub fn new(path: PathBuf, reason: &str, cancel_ref: Option<String>) -> Self {
        Self {
            id: hold_id(&path),
            path,
            reason: reason.to_string(),
            cancel_ref,
            identity: None,
        }
    }

    pub fn with_identity(mut self, identity: CopyIdentity) -> Self {
        self.identity = Some(identity);
        self
    }
}

pub trait CopyHoldLedger: Send + Sync {
    fn record(&self, hold: &CopyHoldRecord) -> Result<(), WeftonError>;
    fn pending(&self) -> Result<Vec<CopyHoldRecord>, WeftonError>;
    fn clear(&self, id: &str) -> Result<(), WeftonError>;
}

pub struct StateCopyHolds {
    state: Arc<dyn StatePorts>,
}

impl StateCopyHolds {
    pub fn new(state: Arc<dyn StatePorts>) -> Self {
        Self { state }
    }
}

fn text(value: Option<&JsonValue>) -> Option<String> {
    match value {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn put_identity(
    fields: &mut std::collections::BTreeMap<String, JsonValue>,
    identity: &CopyIdentity,
) {
    for (name, value) in [
        ("device", identity.device.to_string()),
        ("inode", identity.inode.to_string()),
        ("birthNanos", identity.birth_nanos.to_string()),
        ("kind", identity.kind.clone()),
    ] {
        fields.insert(name.into(), JsonValue::String(value));
    }
}

fn read_identity(row: &StoredRecord) -> Option<CopyIdentity> {
    let number = |name: &str| text(row.fields.get(name))?.parse::<u64>().ok();
    Some(CopyIdentity {
        device: number("device")?,
        inode: number("inode")?,
        birth_nanos: number("birthNanos")?,
        kind: text(row.fields.get("kind"))?,
    })
}

impl CopyHoldLedger for StateCopyHolds {
    fn record(&self, hold: &CopyHoldRecord) -> Result<(), WeftonError> {
        let store = self.state.store();
        let _process_lock = HOLD_WRITE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let store_lock = store.acquire_file_lock(
            std::path::Path::new("check-copy-holds.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )?;
        let result = (|| {
            if store.get(HOLD_COLLECTION, &hold.id)?.is_some() {
                let reason = hold.reason.clone();
                let identity = hold.identity.clone();
                store.update(HOLD_COLLECTION, &hold.id, None, &mut |row| {
                    row.fields
                        .insert("reason".into(), JsonValue::String(reason.clone()));
                    if let (Some(identity), false) = (&identity, row.fields.contains_key("device"))
                    {
                        put_identity(&mut row.fields, identity);
                    }
                    Ok(Some(row.clone()))
                })?;
                return Ok(());
            }
            if store.list(HOLD_COLLECTION, &|_| true)?.len() >= MAX_PENDING_HOLDS {
                return Err(ledger_full());
            }
            let mut fields: std::collections::BTreeMap<String, JsonValue> = [
                (
                    "path".to_string(),
                    JsonValue::String(hold.path.to_string_lossy().into_owned()),
                ),
                ("reason".to_string(), JsonValue::String(hold.reason.clone())),
                (
                    "cancelRef".to_string(),
                    hold.cancel_ref
                        .clone()
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
            ]
            .into_iter()
            .collect();
            if let Some(identity) = &hold.identity {
                put_identity(&mut fields, identity);
            }
            store.insert(
                HOLD_COLLECTION,
                &InsertRecord {
                    id: hold.id.clone(),
                    fields,
                },
            )?;
            Ok(())
        })();
        match store_lock.release() {
            Ok(()) => result,
            Err(error) if result.is_ok() => Err(error),
            Err(_) => result,
        }
    }

    fn pending(&self) -> Result<Vec<CopyHoldRecord>, WeftonError> {
        let rows = self.state.store().list(HOLD_COLLECTION, &|_| true)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                Some(CopyHoldRecord {
                    path: PathBuf::from(text(row.fields.get("path"))?),
                    reason: text(row.fields.get("reason")).unwrap_or_default(),
                    cancel_ref: text(row.fields.get("cancelRef")),
                    identity: read_identity(&row),
                    id: row.id,
                })
            })
            .collect())
    }

    fn clear(&self, id: &str) -> Result<(), WeftonError> {
        match self.state.store().delete(HOLD_COLLECTION, id, None) {
            Err(error) if error.code == ErrorCode::NotFound => Ok(()),
            other => other.map(|_| ()),
        }
    }
}

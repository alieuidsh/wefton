#[path = "install_fakes.rs"]
mod install_fakes;
use install_fakes::Reply;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_setup::install::{
    SetupProgressMarker, refresh_path, request_elevation, request_restart, restart_command,
    write_progress_marker,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

use install_fakes::{Disk, Proc, err};

trait Refusal {
    fn refusal(self) -> WeftonError;
}

impl<T> Refusal for Result<T, WeftonError> {
    fn refusal(self) -> WeftonError {
        match self {
            Ok(_) => panic!("the row needs a refusal, got a success"),
            Err(error) => error,
        }
    }
}

fn step_deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "elevate".to_string(),
        phase: "elevate".to_string(),
        remaining_ms: 120_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

#[derive(Default)]
struct Store {
    records: Mutex<Vec<StoredRecord>>,
}

fn copy_of(record: &StoredRecord) -> StoredRecord {
    StoredRecord {
        id: record.id.clone(),
        version: record.version,
        fields: record.fields.clone(),
    }
}

impl StorePort for Store {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.id == id)
            .map(copy_of))
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "list is not used by these rows",
        ))
    }

    fn insert(
        &self,
        _collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records.lock().unwrap().push(copy_of(&stored));
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        _collection: &str,
        id: &str,
        _expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut records = self.records.lock().unwrap();
        let slot = records
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| err(ErrorCode::NotFound, "missing"))?;
        let mut working = copy_of(slot);
        let replaced = mutator(&mut working)?.unwrap_or(working);
        *slot = copy_of(&replaced);
        Ok(DurableCommit { value: replaced })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "not used"))
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "not used"))
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "not used"))
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "not used"))
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "not used"))
    }
}

struct NoAudit;

impl AuditPort for NoAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "audit is not used"))
    }

    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "audit is not used"))
    }

    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(err(ErrorCode::Unsupported, "audit is not used"))
    }

    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(err(ErrorCode::Unsupported, "audit is not used"))
    }

    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(err(ErrorCode::Unsupported, "audit is not used"))
    }
}

struct NoCredentials;

impl CredentialPort for NoCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "credentials are not used"))
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(err(ErrorCode::Unsupported, "credentials are not used"))
    }
}

struct Ports {
    store: Store,
    audit: NoAudit,
    credentials: NoCredentials,
    fs: Disk,
}

impl StatePorts for Ports {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }

    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }

    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(err(
            ErrorCode::Unsupported,
            "project_store is not used by these rows",
        ))
    }
}

#[test]
fn f17_request_elevation_declined_prompt_is_false() {
    let proc = Proc::new(|_, _| Reply::Exit(1223, String::new()));
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "powershell.exe".to_string(),
        argv: vec!["-File".to_string(), "elevate.ps1".to_string()],
        cwd: PathBuf::from("C:\\"),
        environment: ChildEnvironment::new(),
        deadline: step_deadline(),
    };
    assert!(!request_elevation(&proc, &request).expect("elevation"));
}

#[test]
fn f18_write_progress_marker_records_action_restarts_boot_time() {
    let ports = Ports {
        store: Store::default(),
        audit: NoAudit,
        credentials: NoCredentials,
        fs: Disk::default(),
    };
    let marker = SetupProgressMarker {
        action: "win32-wsl".to_string(),
        restarts: Some(1),
        boot_time: Some(123),
    };
    write_progress_marker(&ports, &marker).expect("marker");
    let records = ports.store.records.lock().unwrap();
    assert_eq!(records.len(), 1);
    let mut expected = BTreeMap::new();
    expected.insert(
        "action".to_string(),
        JsonValue::String("win32-wsl".to_string()),
    );
    expected.insert(
        "restarts".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    expected.insert(
        "bootTime".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(123)),
    );
    assert_eq!(records[0].fields, expected);
}

#[test]
fn f28_restart_command_is_fixed_shutdown() {
    let command = restart_command();
    assert!(command.file.ends_with("System32\\shutdown.exe"));
    assert_eq!(
        command.args,
        vec!["/r".to_string(), "/t".to_string(), "0".to_string()]
    );
}

#[test]
fn f28_request_restart_unconfirmed_spawns_nothing() {
    let proc = Proc::new(|_, _| Reply::Exit(0, String::new()));
    assert!(!request_restart(false, &proc).expect("restart"));
    assert!(proc.spawns().is_empty());
}

#[test]
fn f28_request_restart_confirmed_spawns_fixed_command_once() {
    let proc = Proc::new(|_, _| Reply::Exit(0, String::new()));
    // The restart command is Windows-only; off Windows a confirmed
    // restart starts nothing.
    #[cfg(windows)]
    {
        assert!(request_restart(true, &proc).expect("restart"));
        let spawns = proc.spawns();
        assert_eq!(spawns.len(), 1);
        let command = restart_command();
        assert_eq!(spawns[0].0, command.file);
        assert_eq!(spawns[0].1, command.args);
    }
    #[cfg(not(windows))]
    {
        assert!(!request_restart(true, &proc).expect("restart"));
        assert!(proc.spawns().is_empty());
    }
}

#[test]
fn f28_refresh_path_query_failure_is_not_an_error() {
    let proc = Proc::new(|_, _| Reply::SpawnFail);
    let mut env: ChildEnvironment = BTreeMap::new();
    env.insert("Path".to_string(), "C:\\Tools".to_string());
    let before = env.clone();
    assert_eq!(
        refresh_path(&proc, &mut env).expect("refresh"),
        Vec::<String>::new()
    );
    assert_eq!(env, before);
}

#[test]
fn f17_request_elevation_spawn_failure_is_an_error() {
    let proc = Proc::new(|_, _| Reply::SpawnFail);
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: "powershell.exe".to_string(),
        argv: vec!["-File".to_string(), "elevate.ps1".to_string()],
        cwd: PathBuf::from("C:\\"),
        environment: ChildEnvironment::new(),
        deadline: step_deadline(),
    };
    let failed = request_elevation(&proc, &request);
    assert_eq!(failed.refusal().code, ErrorCode::IoError);
}

#[test]
fn f28_request_restart_confirmed_for_install_path() {
    let proc = Proc::new(|_, _| Reply::Exit(0, String::new()));
    // The restart command is Windows-only; off Windows a confirmed
    // restart starts nothing.
    #[cfg(windows)]
    {
        assert!(request_restart(true, &proc).expect("restart"));
        let spawns = proc.spawns();
        assert_eq!(spawns.len(), 1);
        let command = restart_command();
        assert_eq!(spawns[0].0, command.file);
        assert_eq!(spawns[0].1, command.args);
    }
    #[cfg(not(windows))]
    {
        assert!(!request_restart(true, &proc).expect("restart"));
        assert!(proc.spawns().is_empty());
    }
}

#[test]
fn f28_request_restart_spawn_failure_is_an_error() {
    let proc = Proc::new(|_, _| Reply::SpawnFail);
    // Off Windows nothing is spawned, so no spawn can fail.
    #[cfg(windows)]
    {
        let failed = request_restart(true, &proc);
        assert_eq!(failed.refusal().code, ErrorCode::IoError);
    }
    #[cfg(not(windows))]
    {
        assert!(!request_restart(true, &proc).expect("restart"));
        assert!(proc.spawns().is_empty());
    }
}

#[test]
fn f28_refresh_path_returns_new_entries() {
    let proc = Proc::new(|_, _| Reply::Exit(0, "    Path    REG_SZ    C:\\Extra\n".to_string()));
    let mut env: ChildEnvironment = BTreeMap::new();
    env.insert("Path".to_string(), "C:\\Tools".to_string());
    let added = refresh_path(&proc, &mut env).expect("refresh");
    assert_eq!(added, vec!["C:\\Extra".to_string()]);
    assert_eq!(
        env.get("Path").map(String::as_str),
        Some("C:\\Tools;C:\\Extra")
    );
}

#[test]
fn f18_write_progress_marker_shaped_actions_succeed() {
    for action in ["", " ", "../x", "資料夾重啟"] {
        let ports = Ports {
            store: Store::default(),
            audit: NoAudit,
            credentials: NoCredentials,
            fs: Disk::default(),
        };
        let marker = SetupProgressMarker {
            action: action.to_string(),
            restarts: Some(0),
            boot_time: Some(123),
        };
        write_progress_marker(&ports, &marker).expect("marker");
        let records = ports.store.records.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].fields.get("action"),
            Some(&JsonValue::String(action.to_string()))
        );
        assert_eq!(
            records[0].fields.get("restarts"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
        );
        assert_eq!(
            records[0].fields.get("bootTime"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(123)))
        );
    }
}

#[test]
fn f28_refresh_path_rejoins_drive_letter_entries_with_semicolons() {
    let proc =
        Proc::new(|_, _| Reply::Exit(0, "    Path    REG_SZ    C:\\One;D:\\Two\n".to_string()));
    let mut env: ChildEnvironment = BTreeMap::new();
    env.insert("Path".to_string(), "C:\\Tools".to_string());
    let added = refresh_path(&proc, &mut env).expect("refresh");
    assert_eq!(added, vec!["C:\\One".to_string(), "D:\\Two".to_string()]);
    assert_eq!(
        env.get("Path").map(String::as_str),
        Some("C:\\Tools;C:\\One;D:\\Two")
    );
}

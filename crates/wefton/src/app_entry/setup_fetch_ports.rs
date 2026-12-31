//! Read-only port bundle for `wefton setup fetch --check`: never creates
//! directories, writes files, or opens network connections.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wefton_artifacts::native_release::acquire::check::{
    RuntimeUpdateCheck, check_admitted_updates, not_admitted_row,
};
use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest, HttpTransferResult};
use wefton_feature_ports::plugins::ManifestEntry;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::{HostFilesystemAdapter, host_filesystem_adapter};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, CredentialFileMetadata, DisposableCopy, EntryStat, FilesystemBoundary,
    FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

use super::runtime_fetch::{RuntimeFetchPort, RuntimeListInputs};
use super::runtime_isolated::NoIsolatedLaunch;
use super::setup_fetch::{SetupFetchInputs, ValidatedFetch, run_setup_fetch_in};

fn read_only_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_owned(),
        details: BTreeMap::new(),
    }
}

struct ReadOnlyCheckStore;

impl StorePort for ReadOnlyCheckStore {
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(None)
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn commit_batch(&self, _changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn commit_audited(
        &self,
        _changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn commit_audited_at_head(
        &self,
        _changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn visit(
        &self,
        _collection: &str,
        _visitor: &mut dyn FnMut(&StoredRecord) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct ReadOnlyCheckAudit;

impl AuditPort for ReadOnlyCheckAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(read_only_error(
            ErrorCode::Unsupported,
            "check does not verify audit",
        ))
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
}

struct ReadOnlyCheckCredentials;

impl CredentialPort for ReadOnlyCheckCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
}

struct CheckFilesystem {
    live: Option<HostFilesystemAdapter>,
}

impl CheckFilesystem {
    fn live(&self) -> Result<&HostFilesystemAdapter, WeftonError> {
        self.live
            .as_ref()
            .ok_or_else(|| read_only_error(ErrorCode::NotFound, "data directory does not exist"))
    }
}

impl FilesystemPort for CheckFilesystem {
    fn credential_file_metadata(&self, path: &Path) -> Result<CredentialFileMetadata, WeftonError> {
        self.live()?.credential_file_metadata(path)
    }
    fn entry_stat(&self, path: &Path) -> Result<EntryStat, WeftonError> {
        self.live()?.entry_stat(path)
    }
    fn entry_stat_with_len(&self, path: &Path) -> Result<(EntryStat, u64), WeftonError> {
        self.live()?.entry_stat_with_len(path)
    }
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        self.live()?.bound_data_root()
    }
    fn current_host_scope(
        &self,
    ) -> Result<wefton_contracts::platform_records::PlatformScope, WeftonError> {
        self.live()?.current_host_scope()
    }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        self.live()?.real_path(path)
    }
    fn probe_path(&self, path: &Path) -> Result<Option<(PathBuf, bool)>, WeftonError> {
        self.live()?.probe_path(path)
    }
    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        self.live()?.readable_dir(path)
    }
    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.live()?.checked_path(path, allow_missing)
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        self.live()?.acquire(request)
    }
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<DisposableCopy, WeftonError> {
        Err(read_only_error(ErrorCode::Forbidden, "check is read-only"))
    }
    fn disk_space(&self, path: &Path) -> Result<(u64, u64), WeftonError> {
        self.live()?.disk_space(path)
    }
}

struct ReadOnlyCheckState {
    store: ReadOnlyCheckStore,
    audit: ReadOnlyCheckAudit,
    filesystem: CheckFilesystem,
    credentials: ReadOnlyCheckCredentials,
}

// Full state composition relays audit obligations and opens writable
// SQLite connections. A human runtime-only dry run needs just inventory.
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn update_check_state(
    context: &wefton_feature_ports::commands::GlobalContext,
    _: &Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<wefton_cli::compose::StateFactoryOutput, WeftonError> {
    use wefton_state_ports::filesystem::LocalFolderGuard;
    let root = &context.data_dir;
    let guard = Arc::new(wefton_host_state::core_synced_folders::SyncedFolderGuard);
    guard.assert_local_folder(root)?;
    let filesystem = host_filesystem_adapter(root)?;
    let tokens = Arc::new(wefton_host_state::agent_tokens::host_agent_tokens(root));
    Ok((
        wefton_state_ports::compose::StateInputs {
            state: Arc::new(ReadOnlyCheckState::new(Some(filesystem.clone()))),
            filesystem: Arc::new(filesystem),
            folder_guard: guard,
            token_issuer: tokens.clone(),
            token_verifier: tokens,
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: root.clone(),
        },
        Vec::new(),
    ))
}

impl ReadOnlyCheckState {
    fn new(live: Option<HostFilesystemAdapter>) -> Self {
        Self {
            store: ReadOnlyCheckStore,
            audit: ReadOnlyCheckAudit,
            filesystem: CheckFilesystem { live },
            credentials: ReadOnlyCheckCredentials,
        }
    }
}

impl StatePorts for ReadOnlyCheckState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
}

struct NoopHttp;

impl HttpPort for NoopHttp {
    fn transfer_from_hosts(
        &self,
        _request: &HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<HttpTransferResult, WeftonError> {
        Err(read_only_error(
            ErrorCode::Forbidden,
            "check does not use the network",
        ))
    }
    fn transfer(&self, _request: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
        Err(read_only_error(
            ErrorCode::Forbidden,
            "check does not use the network",
        ))
    }
}

struct NoListFetch;

impl RuntimeFetchPort for NoListFetch {
    fn fetch(&self, _url: &str, _max_bytes: u64) -> Result<Vec<u8>, String> {
        Err("check does not fetch the runtime list".to_owned())
    }
}

/// Stable reasons for `setup fetch --check` data-dir failures.
pub(crate) const DATA_DIR_NOT_DIRECTORY: &str = "data_dir_not_directory";
pub(crate) const DATA_DIR_UNREADABLE: &str = "data_dir_unreadable";

/// Stable reason when an update check cannot read the runtime registry.
pub(crate) const REASON_REGISTRY_UNREADABLE: &str = "runtime_registry_unreadable";

/// Map any inventory read failure to a static bilingual diagnostic with a
/// stable reason, shared by both update-check entries (`setup fetch --check`
/// and the maintenance `runtime-updates` part). The underlying detail is
/// English-only and may name paths, so it is replaced rather than appended;
/// the error code is preserved.
pub(crate) fn registry_read_error(error: &WeftonError) -> WeftonError {
    WeftonError {
        code: error.code,
        message: "cannot read the runtime registry / 無法讀取執行環境註冊表".to_owned(),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(REASON_REGISTRY_UNREADABLE.to_owned()),
        )]),
    }
}

pub(crate) fn run_read_only_fetch_check(
    validated: ValidatedFetch,
    argv: &[String],
    data_dir: &Path,
    table_text: &str,
    windows_rules: bool,
    out: &mut dyn Write,
) -> Result<i32, WeftonError> {
    // Only a missing root reads as empty inventory; a file where the dir
    // belongs, or any other metadata failure, is surfaced instead of
    // silently reading empty.
    let live = match std::fs::metadata(data_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "cannot read the data directory / 無法讀取資料目錄".to_owned(),
                details: BTreeMap::from([(
                    "reason".to_owned(),
                    JsonValue::String(DATA_DIR_UNREADABLE.to_owned()),
                )]),
            });
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "data directory path exists but is not a folder / 資料目錄路徑已存在，但不是資料夾"
                    .to_owned(),
                details: BTreeMap::from([(
                    "reason".to_owned(),
                    JsonValue::String(DATA_DIR_NOT_DIRECTORY.to_owned()),
                )]),
            });
        }
        Ok(_) => {
            let abs = if data_dir.is_absolute() {
                data_dir.to_path_buf()
            } else {
                std::env::current_dir()
                    .map_err(|error| read_only_error(ErrorCode::IoError, &error.to_string()))?
                    .join(data_dir)
            };
            Some(host_filesystem_adapter(&abs)?)
        }
    };
    let state = ReadOnlyCheckState::new(live);
    let clock = wefton_process::clock::NativeClock;
    let http = NoopHttp;
    run_setup_fetch_in(
        SetupFetchInputs {
            argv,
            data_dir,
            table_text,
            actor: None,
            ensure_sandbox: Arc::new(|_| false),
            state: &state,
            clock: &clock,
            http: &http,
            isolated: Arc::new(NoIsolatedLaunch),
            list: RuntimeListInputs::production(Arc::new(NoListFetch)),
            registry: Vec::new(),
            data_dir_identity: String::new(),
            timeout: Duration::from_secs(1),
            windows_rules,
            out,
        },
        None,
        validated,
    )
    .map(|(status, _)| status)
}

fn is_api_route(entry: &ManifestEntry) -> bool {
    entry.id.starts_with("api.")
        || matches!(
            &entry.manifest,
            JsonValue::Object(root) if matches!(
                root.get("metadata"),
                Some(JsonValue::Object(meta))
                    if matches!(meta.get("api_route"), Some(JsonValue::Bool(true)))
                        || matches!(meta.get("id"), Some(JsonValue::String(id)) if id.starts_with("api."))
            )
        )
}

pub(crate) fn admitted_entries(entries: &[ManifestEntry]) -> Vec<&ManifestEntry> {
    let mut admitted: Vec<&ManifestEntry> = entries
        .iter()
        .filter(|entry| entry.state == PluginState::Ready && !is_api_route(entry))
        .collect();
    admitted.sort_by(|a, b| a.id.cmp(&b.id));
    admitted
}

pub(crate) fn check_inventory_rows(
    filter_ids: &[String],
    table_text: &str,
    entries: &[ManifestEntry],
    os: &str,
    arch: &str,
) -> Result<Vec<RuntimeUpdateCheck>, WeftonError> {
    let admitted = admitted_entries(entries);
    if filter_ids.is_empty() {
        let pairs: Vec<(&str, &str)> = admitted
            .iter()
            .map(|entry| (entry.id.as_str(), entry.plugin_version.as_str()))
            .collect();
        return check_admitted_updates(table_text, os, arch, &pairs);
    }
    // Validate the table once even if none of the filtered ids are admitted.
    let _ = check_admitted_updates(table_text, os, arch, &[])?;
    let mut rows = Vec::with_capacity(filter_ids.len());
    for id in filter_ids {
        if let Some(entry) = admitted.iter().find(|entry| &entry.id == id) {
            let mut one = check_admitted_updates(
                table_text,
                os,
                arch,
                &[(entry.id.as_str(), entry.plugin_version.as_str())],
            )?;
            rows.append(&mut one);
        } else {
            rows.push(not_admitted_row(id));
        }
    }
    Ok(rows)
}

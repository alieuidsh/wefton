use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wefton_artifacts::native_release::{
    AcquisitionAdapter, AcquisitionPhase, NativeStageRequest, adapter_for, create_staging,
    phase_bound_ms,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord};

fn detail_reason(err: &WeftonError) -> Option<&str> {
    err.details.get("reason").and_then(|value| match value {
        JsonValue::String(text) => Some(text.as_str()),
        _ => None,
    })
}

use crate::release_rig::*;

fn sample_request(runtime_id: &str, operation_id: &str) -> NativeStageRequest {
    NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope: sample_scope(),
        reason_code: "native_stage".into(),
        runtime_id: runtime_id.into(),
        mode: "cli".into(),
        channel: "stable".into(),
        selected_version: None,
        actor: "human:test".into(),
        operation_id: operation_id.into(),
    }
}

#[derive(Default)]
struct FakeFilesystem {
    roots: HashMap<PathBuf, Arc<Mutex<Vec<PathBuf>>>>,
}

impl FakeFilesystem {
    fn track_root(&mut self, root: PathBuf) -> Arc<Mutex<Vec<PathBuf>>> {
        let created = Arc::new(Mutex::new(Vec::new()));
        self.roots.insert(root.clone(), Arc::clone(&created));
        created
    }
}

impl FilesystemPort for FakeFilesystem {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        unreachable!("entry_stat: not used by this unit")
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        unreachable!("real_path: not used by this unit")
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        unreachable!("readable_dir: not used by this unit")
    }
    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Ok(Box::new(FakePinned))
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        let created = self
            .roots
            .get(&request.registered_source)
            .cloned()
            .unwrap_or_else(|| Arc::new(Mutex::new(Vec::new())));
        Ok(Box::new(FakeBoundary {
            root: request.registered_source.clone(),
            created,
        }))
    }
}

struct FakeStore {
    records: Mutex<HashMap<(String, String), StoredRecord>>,
}

impl FakeStore {
    fn new() -> Self {
        Self {
            records: Mutex::new(HashMap::new()),
        }
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let resolved = match collection {
            "guidance_versions" => "guidance-versions",
            "guidance_heads" => "guidance-heads",
            "budget_reservations" => "budget-reservations",
            "review_copy_bindings" => "review-copy-bindings",
            "review_copy_sequences" => "review-copy-sequences",
            name => name,
        };
        let mut bytes = resolved.bytes();
        if !bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
            || !bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: format!("invalid collection name: {collection}"),
                details: BTreeMap::new(),
            });
        }
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(collection.into(), id.into()))
            .cloned())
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
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records
            .lock()
            .unwrap()
            .insert((collection.into(), record.id.clone()), stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "update unused".into(),
            details: BTreeMap::new(),
        })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "update_many unused".into(),
            details: BTreeMap::new(),
        })
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        unreachable!("delete: not used by this unit")
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "lock unused".into(),
            details: BTreeMap::new(),
        })
    }
}

struct FakeState {
    store: FakeStore,
    filesystem: FakeFilesystem,
    audit: FakeAudit,
    credentials: FakeCredentialPort,
}

impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        unreachable!("project_store: not used by this unit")
    }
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
}

struct FakeHttp;
impl wefton_execution_ports::http::HttpPort for FakeHttp {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
        unreachable!("transfer_from_hosts: not used by this unit")
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "http unused".into(),
            details: BTreeMap::new(),
        })
    }
}

struct StaticAdapter {
    runtime_id: String,
    resolve_err: Option<WeftonError>,
    download_err: Option<WeftonError>,
    last_request: Arc<Mutex<Option<NativeStageRequest>>>,
}

impl AcquisitionAdapter for StaticAdapter {
    fn runtime_id(&self) -> String {
        self.runtime_id.clone()
    }
    fn resolve(
        &self,
        request: &NativeStageRequest,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<wefton_artifacts::native_release::ResolvedRelease, WeftonError> {
        if let Some(err) = &self.resolve_err {
            return Err(err.clone());
        }
        *self.last_request.lock().unwrap() = Some(request.clone());
        Ok(wefton_artifacts::native_release::ResolvedRelease {
            release: request
                .selected_version
                .clone()
                .unwrap_or_else(|| "9.0.0".into()),
            source: "publisher".into(),
            sha256: None,
        })
    }
    fn download(
        &self,
        _release: &wefton_artifacts::native_release::ResolvedRelease,
        stage: &Path,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<PathBuf>, WeftonError> {
        if let Some(err) = &self.download_err {
            return Err(err.clone());
        }
        Ok(vec![stage.join("artifact.bin")])
    }
    fn extract(
        &self,
        stage: &Path,
        _downloads: &[PathBuf],
    ) -> Result<wefton_artifacts::native_release::StagedArtifact, WeftonError> {
        Ok(wefton_artifacts::native_release::StagedArtifact {
            launcher: stage.join("launcher.cmd"),
            executable: stage.join("bin").join("tool.exe"),
            dependencies: vec![stage.join("bin").join("asset.dll")],
        })
    }
}

#[test]
fn a2a_native_release_phase_bounds() {
    assert_eq!(phase_bound_ms(AcquisitionPhase::Metadata), 60_000);
    assert_eq!(phase_bound_ms(AcquisitionPhase::Download), 900_000);
    assert_eq!(phase_bound_ms(AcquisitionPhase::Extraction), 1_200_000);
}

#[test]
fn a2a_native_release_registry_selects_runtime() {
    let codex = Arc::new(StaticAdapter {
        runtime_id: "openai.codex".into(),
        resolve_err: None,
        download_err: None,
        last_request: Arc::new(Mutex::new(None)),
    });
    let grok = Arc::new(StaticAdapter {
        runtime_id: "xai.grok".into(),
        resolve_err: None,
        download_err: None,
        last_request: Arc::new(Mutex::new(None)),
    });
    let selected = adapter_for(&[codex, grok], "xai.grok").expect("adapter");
    assert_eq!(selected.runtime_id(), "xai.grok");
}

#[test]
fn a2a_native_release_adapter_missing_unconfirmed() {
    let codex = Arc::new(StaticAdapter {
        runtime_id: "openai.codex".into(),
        resolve_err: None,
        download_err: None,
        last_request: Arc::new(Mutex::new(None)),
    });
    let grok = Arc::new(StaticAdapter {
        runtime_id: "xai.grok".into(),
        resolve_err: None,
        download_err: None,
        last_request: Arc::new(Mutex::new(None)),
    });
    let Err(err) = adapter_for(&[codex, grok], "pi.pi") else {
        panic!("missing adapter must be unconfirmed");
    };
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(detail_reason(&err), Some("unconfirmed"));
}

fn assert_root_refusal(err: &WeftonError) {
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(err.message == "owned runtimes root is not configured");
    assert_eq!(
        err.details,
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("native_stage_root_missing".into()),
        )])
    );
}

fn assert_segment_refusal(err: &WeftonError) {
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "staging path must stay under the owned root");
    assert_eq!(
        err.details,
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("native_stage_path_invalid".into()),
        )])
    );
}

struct StagingCase {
    name: &'static str,
    root: &'static str,
    runtime: &'static str,
    op: &'static str,
    version: Option<&'static str>,
    root_refusal: bool,
}

const STAGING_CASES: &[StagingCase] = &[
    StagingCase {
        name: "a2a_native_release_staging_path_under_owned_root",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_staging_rejects_traversal_operation",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "../x",
        version: None,
        root_refusal: false,
    },
    StagingCase {
        name: "a2a_native_release_staging_rejects_traversal_runtime",
        root: "/data/wefton",
        runtime: "..\\evil",
        op: "op-1",
        version: None,
        root_refusal: false,
    },
    StagingCase {
        name: "a2a_native_release_staging_cjk_space_root_preserved",
        root: "C:\\測試 folder\\wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_publisher_offline_preserves_known_good",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_stage_order_integrity_before_extract",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "edge_stage_candidate_non_ascii_runtime_id",
        root: "/data/wefton",
        runtime: "運行",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_published_mismatch",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_absent_digest_staged_not_found",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_stage_explicit_version_kept",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: Some("98.0.0"),
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_private_stage_no_foreign_write",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_launcher_outside_stage_rejected",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_dependency_outside_stage_rejected",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
    StagingCase {
        name: "a2a_native_release_download_fails_no_usable_version",
        root: "/data/wefton",
        runtime: "openai.codex",
        op: "op-1",
        version: None,
        root_refusal: true,
    },
];

#[test]
fn a2a_native_release_staging_cases() {
    for case in STAGING_CASES {
        let _case_name = crate::case_name::CaseName(case.name);
        if case.root_refusal {
            let probe = match case.name {
                "a2a_native_release_publisher_offline_preserves_known_good" => "offline",
                "a2a_native_release_published_mismatch" => "mismatch",
                "a2a_native_release_absent_digest_staged_not_found" => "missing",
                "a2a_native_release_launcher_outside_stage_rejected" => "launcher",
                "a2a_native_release_dependency_outside_stage_rejected" => "dependency",
                "a2a_native_release_download_fails_no_usable_version" => "download",
                _ => "success",
            };
            crate::stage_paths::exercise(probe, case.version);
        }
        let (state, created) = staging_state(Path::new(case.root));
        let err = if let Some(version) = case.version {
            let mut request = sample_request(case.runtime, case.op);
            request.selected_version = Some(version.into());
            create_staging(&state, &request.runtime_id, &request.operation_id)
        } else {
            create_staging(&state, case.runtime, case.op)
        }
        .expect_err(case.name);
        if case.root_refusal {
            assert_eq!(err.code, ErrorCode::NotFound, "case {}", case.name);
            assert!(
                err.message == "owned runtimes root is not configured",
                "case {}",
                case.name
            );
            assert_eq!(
                err.details,
                BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("native_stage_root_missing".into()),
                )]),
                "case {}",
                case.name
            );
        } else {
            assert_eq!(err.code, ErrorCode::InvalidInput, "case {}", case.name);
            assert!(
                err.message == "staging path must stay under the owned root",
                "case {}",
                case.name
            );
            assert_eq!(
                err.details,
                BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("native_stage_path_invalid".into()),
                )]),
                "case {}",
                case.name
            );
        }
        assert!(created.lock().unwrap().is_empty(), "case {}", case.name);
    }
}

fn unconfirmed_for(adapters: &[Arc<dyn AcquisitionAdapter>], runtime_id: &str) -> WeftonError {
    let Err(err) = adapter_for(adapters, runtime_id) else {
        panic!("an unregistered runtime id must be unconfirmed");
    };
    err
}

fn static_adapter(
    runtime_id: &str,
    resolve_err: Option<WeftonError>,
) -> Arc<dyn AcquisitionAdapter> {
    Arc::new(StaticAdapter {
        runtime_id: runtime_id.into(),
        resolve_err,
        download_err: None,
        last_request: Arc::new(Mutex::new(None)),
    })
}

#[test]
fn a2a_native_release_adapter_for_input_edges() {
    let registered = vec![
        static_adapter("openai.codex", None),
        static_adapter("xai.grok", None),
    ];
    for runtime_id in ["", "   ", "測試 pi"] {
        let err = unconfirmed_for(&registered, runtime_id);
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(detail_reason(&err), Some("unconfirmed"));
    }
    let err = unconfirmed_for(&[], "xai.grok");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(detail_reason(&err), Some("unconfirmed"));
    let failing = WeftonError {
        code: ErrorCode::IoError,
        message: "second adapter".into(),
        details: BTreeMap::new(),
    };
    let duplicated = vec![
        static_adapter("openai.codex", None),
        static_adapter("openai.codex", Some(failing)),
    ];
    let selected = adapter_for(&duplicated, "openai.codex").expect("adapter");
    let resolved = selected.resolve(&sample_request("openai.codex", "op-1"), &FakeHttp);
    assert_eq!(resolved.expect("first adapter wins").release, "9.0.0");
}

fn staging_state(root: &Path) -> (FakeState, Arc<Mutex<Vec<PathBuf>>>) {
    let mut filesystem = FakeFilesystem::default();
    let created = filesystem.track_root(root.to_path_buf());
    let state = FakeState {
        store: FakeStore::new(),
        filesystem,
        audit: FakeAudit::new(),
        credentials: FakeCredentialPort::new(),
    };
    (state, created)
}

#[test]
fn a2a_native_release_staging_input_edges() {
    let (state, created) = staging_state(Path::new("/data/wefton"));
    for (runtime_id, operation_id) in [("", "op-1"), ("   ", "op-1"), ("openai.codex", "")] {
        let err = create_staging(&state, runtime_id, operation_id).expect_err("invalid segment");
        assert_segment_refusal(&err);
    }
    for _ in 0..2 {
        let err = create_staging(&state, "openai.codex", "op-1").expect_err("root refusal");
        assert_root_refusal(&err);
    }
    assert!(created.lock().unwrap().is_empty());
}

#[test]
fn a2a_native_release_staging_absent_root_not_found() {
    let state = FakeState {
        store: FakeStore::new(),
        filesystem: FakeFilesystem::default(),
        audit: FakeAudit::new(),
        credentials: FakeCredentialPort::new(),
    };
    let err = create_staging(&state, "openai.codex", "op-1").expect_err("root refusal");
    assert_root_refusal(&err);
    assert!(state.filesystem.roots.is_empty());
}

#[test]
fn a2a_native_release_stage_verifier_edges() {
    crate::stage_paths::exercise("mismatch", None);
    let (state, created) = staging_state(Path::new("/data/wefton"));
    let err = create_staging(&state, "openai.codex", "op-1").expect_err("root refusal");
    assert_root_refusal(&err);
    assert!(created.lock().unwrap().is_empty());
}

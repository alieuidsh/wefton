use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use wefton_artifacts::native_release::{
    AcquisitionAdapter, NativeStageRequest, ResolvedRelease, StagedArtifact, create_staging,
    install_verified, move_verified_candidate, register_native_owned_root, stage_candidate,
};
use wefton_artifacts::native_verify::Sha256FileVerifier;
use wefton_foundation::core_error::ErrorCode;
use wefton_state_ports::store::StatePorts;

fn temp_root(prefix: &str) -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new(&format!("p11-install-{prefix}"))
}

fn real_state(root: &std::path::Path) -> Arc<wefton_storage::st_store::StorageStatePorts> {
    let store_dir = root.join("store");
    std::fs::create_dir_all(&store_dir).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: store_dir,
            lock_timeout: std::time::Duration::from_secs(1),
            max_cache_bytes: 0,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: std::time::Duration::from_secs(1),
            max_segment_bytes: 1024,
        },
    );
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ))
}

struct Origin {
    digest: Option<String>,
    bytes: Vec<u8>,
}

impl AcquisitionAdapter for Origin {
    fn runtime_id(&self) -> String {
        "test.runtime".into()
    }
    fn resolve(
        &self,
        request: &NativeStageRequest,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<ResolvedRelease, wefton_foundation::core_error::WeftonError> {
        Ok(ResolvedRelease {
            release: request.selected_version.clone().unwrap_or("1.0.0".into()),
            source: "https://example.test/p11install".into(),
            sha256: self.digest.clone(),
        })
    }
    fn download(
        &self,
        _release: &ResolvedRelease,
        stage: &Path,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<PathBuf>, wefton_foundation::core_error::WeftonError> {
        let path = stage.join("artifact.bin");
        std::fs::write(&path, &self.bytes).unwrap();
        Ok(vec![path])
    }
    fn extract(
        &self,
        stage: &Path,
        downloads: &[PathBuf],
    ) -> Result<StagedArtifact, wefton_foundation::core_error::WeftonError> {
        assert_eq!(downloads.len(), 1);
        let mut dependencies = Vec::new();
        let executable = if self.bytes == b"nested" {
            std::fs::create_dir_all(stage.join("bundle/bin")).unwrap();
            let helper = stage.join("bundle/worker");
            std::fs::write(&helper, b"worker").unwrap();
            dependencies.push(helper);
            stage.join("bundle/bin/tool")
        } else {
            stage.join("tool")
        };
        std::fs::write(&executable, &self.bytes).unwrap();
        Ok(StagedArtifact {
            launcher: executable.clone(),
            executable,
            dependencies,
        })
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn stage_request(scope: wefton_contracts::platform_records::PlatformScope) -> NativeStageRequest {
    NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope,
        reason_code: "native_stage".into(),
        runtime_id: "test.runtime".into(),
        mode: "native".into(),
        channel: "stable".into(),
        selected_version: Some("1.0.0".into()),
        actor: "human:test".into(),
        operation_id: "op-1".into(),
    }
}

fn passing_verification() -> wefton_environment_rules::img_channel::ImageVerification {
    wefton_environment_rules::img_channel::ImageVerification {
        status: wefton_environment_rules::img_channel::VerificationStatus::Pass,
        at: String::new(),
        checks: Vec::new(),
        image_id: None,
    }
}

fn verifiers() -> Vec<std::sync::Arc<dyn wefton_artifacts::native_verify::IntegrityVerifier>> {
    vec![std::sync::Arc::new(Sha256FileVerifier::default())]
}

#[test]
fn install_verified_atomically_renames() {
    let root = temp_root("rename");
    let state = real_state(&root);
    let http = wefton_artifacts::http_transfer::HttpAdapter;
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    register_native_owned_root(state.as_ref(), &owned).unwrap();
    let mut staged = create_staging(state.as_ref(), "test.runtime", "op-1").unwrap();
    let bytes = b"install-bytes".to_vec();
    let digest = sha256_hex(&bytes);
    let origin = Origin {
        digest: Some(digest),
        bytes: bytes.clone(),
    };
    let request = stage_request(scope.clone());
    let candidate = stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers(),
        &request,
        &mut staged,
    )
    .unwrap();
    let source = PathBuf::from(&candidate.artifact_identity);
    assert!(source.is_file());
    let install_dir = owned
        .join("runtimes")
        .join("test.runtime")
        .join("versions")
        .join("1.0.0");
    let dest = install_dir.join(source.file_name().unwrap());
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::write(&dest, b"prior install").unwrap();
    let Err(error) = move_verified_candidate(
        state.as_ref(),
        &request,
        &staged,
        &candidate,
        &passing_verification(),
    ) else {
        panic!("install replaced an existing version");
    };
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    assert_eq!(std::fs::read(&dest).unwrap(), b"prior install");
    std::fs::remove_file(&dest).unwrap();
    std::fs::remove_dir(&install_dir).unwrap();

    let (installed, _) = move_verified_candidate(
        state.as_ref(),
        &request,
        &staged,
        &candidate,
        &passing_verification(),
    )
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), bytes);
    assert_eq!(PathBuf::from(&installed.artifact_identity), dest);
    assert!(!source.exists(), "atomic rename removes the staged source");
}

#[test]
fn install_verified_mismatch_leaves_install_dir_untouched() {
    let root = temp_root("mismatch");
    let state = real_state(&root);
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    register_native_owned_root(state.as_ref(), &owned).unwrap();
    let staged = create_staging(state.as_ref(), "test.runtime", "op-1").unwrap();
    let request = stage_request(scope.clone());
    let candidate = wefton_contracts::platform_policy_records::LaunchVersionIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope,
        reason_code: "native_stage".into(),
        runtime_id: "test.runtime".into(),
        mode: "native".into(),
        install_id: "1.0.0".into(),
        selected_version: "1.0.0".into(),
        artifact_identity: String::new(),
        canonical_executable_identity: String::new(),
        asset_identities: Vec::new(),
        verification_record_ref: String::new(),
        capability_record_ref: String::new(),
        active_generation: 0,
        known_good_ref: None,
        provenance_ref: String::new(),
        integrity_evidence: wefton_contracts::platform_policy_records::IntegrityEvidence::NotFound,
    };
    let failing = wefton_environment_rules::img_channel::ImageVerification {
        status: wefton_environment_rules::img_channel::VerificationStatus::Fail,
        at: String::new(),
        checks: Vec::new(),
        image_id: None,
    };
    let install_dir = owned
        .join("runtimes")
        .join("test.runtime")
        .join("versions")
        .join("1.0.0");
    assert!(!install_dir.exists());
    let versions = wefton_artifacts::native_version::native_version_store(
        state.clone() as Arc<dyn wefton_state_ports::store::StatePorts>,
        request.scope.clone(),
    );
    let error = install_verified(
        state.as_ref(),
        versions.as_ref(),
        &request,
        staged,
        &candidate,
        &failing,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert!(!install_dir.exists());
}

pub(super) const ONE: &str = "project_11111111111111111111111111111111";
pub(super) const TWO: &str = "project_22222222222222222222222222222222";
pub(super) fn projects(root: &Path) -> Arc<wefton_storage::st_store::StorageStatePorts> {
    let state = real_state(root);
    for id in [ONE, TWO] {
        state
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: id.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
    }
    state
}

#[test]
fn crartifacts_18_project_versions() {
    use wefton_artifacts::native_version::native_version_store;
    let root = temp_root("versions");
    let state = projects(&root);
    let versions = |id: &str| {
        let mut scope = state.filesystem().current_host_scope().unwrap();
        scope.project_id = Some(id.into());
        native_version_store(state.clone(), scope)
    };
    let one = versions(ONE);
    let two = versions(TWO);
    assert_eq!(
        one.selection("tool").unwrap().status,
        VersionSelectionStatus::NoUsableVersion
    );
    assert_eq!(one.known_good("tool").unwrap(), None);
    state
        .project_store(ONE)
        .unwrap()
        .insert(
            "native-versions",
            &wefton_state_ports::store::InsertRecord {
                id: "tool".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    assert_eq!(
        one.selection("tool").unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    assert_eq!(
        one.known_good("tool").unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    assert_eq!(
        two.selection("tool").unwrap().status,
        VersionSelectionStatus::NoUsableVersion
    );
    assert_eq!(two.known_good("tool").unwrap(), None);
    drop((one, two, state));
}

use wefton_contracts::platform_policy_records::LaunchVersionIdentity;

fn with_install(
    tag: &str,
    bytes: &[u8],
    test: impl FnOnce(
        &dyn StatePorts,
        &NativeStageRequest,
        wefton_artifacts::native_release::StagedCandidate,
        LaunchVersionIdentity,
        &Path,
    ),
) {
    let root = temp_root(tag);
    let state = real_state(&root);
    let request = stage_request(state.filesystem().current_host_scope().unwrap());
    let owned = root.join("owned");
    std::fs::create_dir(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    register_native_owned_root(state.as_ref(), &owned).unwrap();
    let mut stage = create_staging(state.as_ref(), "test.runtime", "op-1").unwrap();
    let origin = Origin {
        digest: Some(sha256_hex(bytes)),
        bytes: bytes.to_vec(),
    };
    let candidate = stage_candidate(
        &origin,
        state.as_ref(),
        &wefton_artifacts::http_transfer::HttpAdapter,
        &verifiers(),
        &request,
        &mut stage,
    )
    .unwrap();
    test(state.as_ref(), &request, stage, candidate, &owned);
    drop(state);
}

#[test]
fn crartifacts_27_installed_assets() {
    with_install(
        "assets",
        b"nested",
        |state, req, stage, candidate, owned| {
            let (installed, entry) =
                move_verified_candidate(state, req, &stage, &candidate, &passing_verification())
                    .unwrap();
            drop((stage, entry));
            let op = owned.join("runtimes/test.runtime/staging/op-1");
            if op.exists() {
                std::fs::remove_dir_all(op).unwrap();
            }
            let exe = Path::new(&installed.artifact_identity);
            let helper = Path::new(&installed.asset_identities[0]);
            assert!(helper.starts_with(owned.join("runtimes/test.runtime/versions/1.0.0")));
            assert_eq!(
                helper,
                exe.parent().unwrap().parent().unwrap().join("worker")
            );
            assert_eq!(std::fs::read(exe).unwrap(), b"nested");
            assert_eq!(std::fs::read(helper).unwrap(), b"worker");
        },
    );
}

use std::sync::Mutex;
use wefton_artifacts::native_version::VersionStore;
use wefton_contracts::platform_policy_records::{VersionSelectionResult, VersionSelectionStatus};
use wefton_foundation::core_error::WeftonError;
#[test]
fn crartifacts_28_stale_candidate() {
    for replace in [false, true] {
        with_install("stale", b"first", |state, req, stage, candidate, owned| {
            if replace {
                std::fs::remove_file(&candidate.artifact_identity).unwrap();
            }
            std::fs::write(&candidate.artifact_identity, b"other").unwrap();
            let result =
                move_verified_candidate(state, req, &stage, &candidate, &passing_verification());
            assert!(matches!(result,Err(e) if e.code==ErrorCode::IntegrityFailure));
            assert!(!owned.join("runtimes/test.runtime/versions/1.0.0").exists());
        });
    }
}

struct Versions {
    generation: AtomicU64,
    record: Mutex<Option<LaunchVersionIdentity>>,
    fail: &'static str,
    template: LaunchVersionIdentity,
    calls: Mutex<Vec<&'static str>>,
}
impl Versions {
    fn new(template: &LaunchVersionIdentity, generation: u64, fail: &'static str) -> Self {
        Self {
            generation: AtomicU64::new(generation),
            record: Mutex::default(),
            fail,
            template: template.clone(),
            calls: Mutex::default(),
        }
    }
}
fn failure(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "fixture failure".into(),
        details: Default::default(),
    }
}
impl VersionStore for Versions {
    fn selection(&self, _: &str) -> Result<VersionSelectionResult, WeftonError> {
        self.calls.lock().unwrap().push("selection");
        let mut active = self.template.clone();
        active.active_generation = self.generation.load(Ordering::SeqCst);
        active.install_id = "old".into();
        active.selected_version = "0.9.0".into();
        let first = active.active_generation == 0;
        Ok(VersionSelectionResult {
            interface_revision: active.interface_revision.clone(),
            schema_version: 1,
            request_id: active.request_id.clone(),
            scope: active.scope.clone(),
            reason_code: "selection".into(),
            status: if first {
                VersionSelectionStatus::NoUsableVersion
            } else {
                VersionSelectionStatus::SelectedVerified
            },
            version: (!first).then_some(active),
        })
    }
    fn known_good(&self, _: &str) -> Result<Option<LaunchVersionIdentity>, WeftonError> {
        Ok(None)
    }
    fn record(&self, id: &LaunchVersionIdentity) -> Result<(), WeftonError> {
        self.calls.lock().unwrap().push("record");
        if self.fail == "record" {
            return Err(failure(ErrorCode::IoError));
        }
        if self.fail == "race" {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        *self.record.lock().unwrap() = Some(id.clone());
        Ok(())
    }
    fn commit_active(
        &self,
        id: &LaunchVersionIdentity,
        expected: u64,
    ) -> Result<LaunchVersionIdentity, WeftonError> {
        self.calls.lock().unwrap().push("commit");
        if self.fail == "commit" {
            return Err(failure(ErrorCode::IoError));
        }
        self.generation
            .compare_exchange(expected, expected + 1, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| failure(ErrorCode::StaleEpoch))?;
        let mut new = id.clone();
        new.active_generation = expected + 1;
        Ok(new)
    }
}
#[test]
fn crartifacts_29_upgrade_generation() {
    for (generation, fail) in [(0, ""), (7, ""), (7, "race")] {
        with_install("upgrade", b"tool", |state, req, stage, candidate, _| {
            let versions = Versions::new(&candidate, generation, fail);
            let result = install_verified(
                state,
                &versions,
                req,
                stage,
                &candidate,
                &passing_verification(),
            );
            if fail == "race" {
                assert_eq!(result.unwrap_err().code, ErrorCode::StaleEpoch);
            } else {
                assert_eq!(
                    result.unwrap().version.unwrap().active_generation,
                    generation + 1
                );
            }
            assert_eq!(versions.generation.load(Ordering::SeqCst), generation + 1);
        });
    }
}

#[test]
fn crartifacts_30_native_recovery() {
    for fail in ["commit", "record", "interrupted"] {
        with_install("recover", b"tool", |state, req, stage, candidate, _| {
            let versions = Versions::new(&candidate, 0, fail);
            if fail == "interrupted" {
                drop(
                    move_verified_candidate(
                        state,
                        req,
                        &stage,
                        &candidate,
                        &passing_verification(),
                    )
                    .unwrap(),
                );
                drop(stage);
            } else {
                assert!(
                    install_verified(
                        state,
                        &versions,
                        req,
                        stage,
                        &candidate,
                        &passing_verification()
                    )
                    .is_err()
                );
            }
            assert_eq!(versions.generation.load(Ordering::SeqCst), 0);
            if let Some(saved) = versions.record.lock().unwrap().as_ref() {
                assert!(
                    Path::new(&saved.artifact_identity).is_file(),
                    "dangling history"
                );
            }
            let mut next = create_staging(state, &req.runtime_id, &req.operation_id).unwrap();
            let origin = Origin {
                digest: Some(sha256_hex(b"tool")),
                bytes: b"tool".to_vec(),
            };
            let candidate = stage_candidate(
                &origin,
                state,
                &wefton_artifacts::http_transfer::HttpAdapter,
                &verifiers(),
                req,
                &mut next,
            )
            .unwrap();
            let versions = Versions::new(&candidate, 0, "");
            let result = install_verified(
                state,
                &versions,
                req,
                next,
                &candidate,
                &passing_verification(),
            )
            .unwrap();
            assert_eq!(
                std::fs::read(result.version.unwrap().artifact_identity).unwrap(),
                b"tool"
            );
        });
    }
}

pub(super) fn install_case(name: &str) {
    use wefton_contracts::platform_policy_records::IntegrityEvidence;
    let (generation, fail) = match name {
        "a2a_native_release_install_first_selected_generation_1" => (0, ""),
        "a2a_native_release_install_failed_no_prior" => (0, "record"),
        "a2a_native_release_install_failed_keeps_generation_1" => (1, "commit"),
        "a2a_native_release_install_absent_digest_not_pass" => (0, "absent"),
        "a2a_native_release_install_published_mismatch_refused" => (0, "mismatch"),
        "a2a_native_release_crash_pointer_old_or_new" => return interrupted_install(),
        _ => panic!("unexpected install case"),
    };
    with_install(
        "named",
        b"tool",
        |state, req, stage, mut candidate, owned| {
            let versions = Versions::new(&candidate, generation, fail);
            if fail == "absent" {
                candidate.integrity_evidence = IntegrityEvidence::NotFound;
            }
            if fail == "mismatch" {
                let IntegrityEvidence::PublishedVerified(evidence) =
                    &mut candidate.integrity_evidence
                else {
                    panic!("expected evidence")
                };
                evidence.evidence_ref = "00".repeat(32);
            }
            let result = install_verified(
                state,
                &versions,
                req,
                stage,
                &candidate,
                &passing_verification(),
            );
            let steps = &*versions.calls.lock().unwrap();
            let file = owned.join("runtimes/test.runtime/versions/1.0.0/tool");
            match fail {
                "absent" | "mismatch" => {
                    assert_eq!(result.unwrap_err().code, ErrorCode::IntegrityFailure);
                    assert!(!steps.contains(&"record") && !file.exists());
                    assert_eq!(versions.generation.load(Ordering::SeqCst), 0);
                }
                "commit" | "record" => {
                    let error = result.unwrap_err();
                    assert_eq!(error.code, ErrorCode::IoError);
                    assert!(error.details.contains_key("native_install_pending"));
                    let end = if fail == "commit" { 3 } else { 2 };
                    assert_eq!(steps, &["selection", "record", "commit"][..end]);
                    assert_eq!(versions.generation.load(Ordering::SeqCst), generation);
                    assert_eq!(std::fs::read(file).unwrap(), b"tool");
                }
                _ => {
                    assert_eq!(steps, &["selection", "record", "commit"]);
                    assert_eq!(result.unwrap().version.unwrap().active_generation, 1);
                    assert_eq!(std::fs::read(file).unwrap(), b"tool");
                }
            }
        },
    );
}

fn interrupted_install() {
    let root = temp_root("interrupted");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "p11_artverify_install::crartifacts_31_named_paths",
        ])
        .env("NATIVE_INSTALL_CRASH_FIXTURE", root.as_os_str())
        .status()
        .unwrap();
    assert_eq!(child.code(), Some(77));
    let state = real_state(&root);
    let request = stage_request(state.filesystem().current_host_scope().unwrap());
    let (stage, candidate) = staged_tool(state.as_ref(), &request);
    let versions = Versions::new(&candidate, 1, "");
    let active = install_verified(
        state.as_ref(),
        &versions,
        &request,
        stage,
        &candidate,
        &passing_verification(),
    )
    .unwrap();
    assert_eq!(
        *versions.calls.lock().unwrap(),
        ["selection", "record", "commit"]
    );
    let identity = active.version.unwrap();
    assert_eq!(identity.active_generation, 2);
    assert_eq!(std::fs::read(identity.artifact_identity).unwrap(), b"tool");
    drop(state);
}
fn staged_tool(
    state: &dyn StatePorts,
    req: &NativeStageRequest,
) -> (
    wefton_artifacts::native_release::StagedCandidate,
    LaunchVersionIdentity,
) {
    let mut stage = create_staging(state, &req.runtime_id, &req.operation_id).unwrap();
    let origin = Origin {
        digest: Some(sha256_hex(b"tool")),
        bytes: b"tool".to_vec(),
    };
    let candidate = stage_candidate(
        &origin,
        state,
        &wefton_artifacts::http_transfer::HttpAdapter,
        &verifiers(),
        req,
        &mut stage,
    )
    .unwrap();
    (stage, candidate)
}

#[test]
fn crartifacts_31_named_paths() {
    if let Some(path) = std::env::var_os("NATIVE_INSTALL_CRASH_FIXTURE") {
        let root = PathBuf::from(path);
        let state = real_state(&root);
        std::fs::create_dir(root.join("owned")).unwrap();
        register_native_owned_root(state.as_ref(), &root.join("owned").canonicalize().unwrap())
            .unwrap();
        let request = stage_request(state.filesystem().current_host_scope().unwrap());
        let (stage, candidate) = staged_tool(state.as_ref(), &request);
        let _published = move_verified_candidate(
            state.as_ref(),
            &request,
            &stage,
            &candidate,
            &passing_verification(),
        )
        .unwrap();
        std::process::exit(77);
    }
    crate::stage_paths::exercise("success", Some("98.0.0"));
    crate::stage_paths::exercise("mismatch", None);
    install_case("a2a_native_release_install_first_selected_generation_1");
}

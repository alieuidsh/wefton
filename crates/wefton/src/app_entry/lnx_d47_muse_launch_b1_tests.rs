#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_contracts::platform_policy_records::LeaseRequest;
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendProbeRequest, BackendProbeResult, BackendProbeStatus,
    BackendSpawnRequest, BoundedExecRequest, EnforcementCapabilityEvidence,
    EnforcementCapabilityLevel, InteractiveSessionStatus, NetworkApplyRequest, PlatformDeadline,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_contracts::runtime_list::document;
use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, HelperEntry, PlatformRow, VersionRow,
};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_execution_ports::transport::{LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::{
    ServiceGraphProfile, ServiceHandles, service_graph_with_profile, service_handles,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_process::clock::NativeClock;
use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_transports::runtime_identity::{RuntimeIdentity, production_table};

use super::n01_sessions::{InstalledLaunchStack, installed_launch_stack};
use super::runtime_test_support::{
    FakeFetch, ScriptedIsolated, SnapshotTempDir, b64, snapshot_tempdir,
};

const MUSE: &str = "meta.muse";
const MUSE_VERSION: &str = "1.4.29";
const MUSE_VERSION_LINE: &str = "muse 1.4.29";
const MUSE_BYTES: &[u8] = b"#!/bin/sh\necho fixture-muse\n";
const MUSE_SCHEMA: &str = "sha256:muse";
const CODEX: &str = "openai.codex";
const CODEX_VERSION: &str = "0.171.0";
const CODEX_BYTES: &[u8] = b"#!/bin/sh\necho fixture-codex\n";
const CODEX_SCHEMA: &str = "sha256:codex";
const GROK: &str = "xai.grok";
const PI: &str = "pi.pi";
const PI_VERSION: &str = "1.10.0";
const PI_VERSION_LINE: &str = "1.10.0";
const PI_BYTES: &[u8] = b"#!/bin/sh\necho fixture-pi\n";
const PI_SCHEMA: &str = "sha256:pi";
const PROJECT: &str = "project_11111111111111111111111111111111";
const SESSION: &str = "session";
const CODEX_GOLDEN: &str = "d33cb8b6370ec43120f88a0aa1f8cced8fa8f88fd7ce3d091eb7203de91bf5ff";
const FIXTURE_SEED: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[allow(unsafe_code)]
fn ensure_fixture_env() {
    // SAFETY: only RuntimeListInputs::production reads this variable and it only adds fixture key trust.
    unsafe {
        std::env::set_var("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05");
    }
}

struct StubBackend;

impl IsolationBackend for StubBackend {
    fn engine_command(
        &self,
        _: &[String],
        _: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "test engine".into(),
            details: Default::default(),
        })
    }
    fn probe(&self, r: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        Ok(BackendProbeResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: BackendProbeStatus::Supported,
            backend_id: "test".into(),
            observed_integration: None,
            os_version: None,
            interactive_session: InteractiveSessionStatus::Absent,
            capabilities: vec![EnforcementCapabilityEvidence {
                name: "host.mountinfo".into(),
                level: EnforcementCapabilityLevel::Native,
                evidence_ref: std::fs::read_to_string("/proc/self/mountinfo").unwrap(),
                preserved_gpu_semantics: vec![],
            }],
            observed_at: UNIX_EPOCH,
            fix_keys: vec![],
        })
    }
    fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult {
        unreachable!()
    }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "test engine".into(),
            details: Default::default(),
        })
    }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "test engine".into(),
            details: Default::default(),
        })
    }
}

use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};
use wefton_state_ports::filesystem::FilesystemPort;

struct Rig {
    _root: SnapshotTempDir,
    base: PathBuf,
    state: Arc<dyn StatePorts>,
    filesystem: Arc<dyn FilesystemPort>,
    clock: Arc<NativeClock>,
    http: Arc<HttpAdapter>,
    backend: Arc<StubBackend>,
    handles: Arc<ServiceHandles>,
    identity: String,
}

impl Rig {
    fn stack(&self) -> InstalledLaunchStack {
        installed_launch_stack(
            self.state.clone(),
            &self.base,
            self.filesystem.clone(),
            self.clock.clone(),
            self.backend.clone(),
            self.http.clone(),
            self.handles.clone(),
        )
        .unwrap()
    }
}

fn rig() -> Rig {
    ensure_fixture_env();
    let root = snapshot_tempdir();
    let base = std::fs::canonicalize(root.path()).unwrap();
    std::fs::create_dir(base.join("locks")).unwrap();
    let context = GlobalContext {
        data_dir: base.clone(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (inputs, _) = super::state_inputs::state_inputs(&context, &handles).unwrap();
    let base = inputs.data_dir.clone();
    let identity = wefton_host_state::platform_scope::platform_scope(&base)
        .unwrap()
        .data_dir_identity;
    Rig {
        _root: root,
        base,
        state: inputs.state.clone(),
        filesystem: inputs.filesystem.clone(),
        clock: Arc::new(NativeClock),
        http: Arc::new(HttpAdapter),
        backend: Arc::new(StubBackend),
        handles,
        identity,
    }
}

fn seed_project(rig: &Rig) -> PathBuf {
    let repo = rig.base.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let engine = rig.base.join("bwrap");
    std::fs::write(&engine, b"").unwrap();
    let sandbox = JsonValue::Object(BTreeMap::from([
        ("runtime".to_owned(), text("bubblewrap")),
        ("executable".to_owned(), text(engine.to_str().unwrap())),
        ("image".to_owned(), text("name:tag")),
        ("network".to_owned(), text("none")),
    ]));
    let policy = JsonValue::Object(BTreeMap::from([("sandbox".to_owned(), sandbox)]));
    rig.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([
                    ("repo".to_owned(), text(repo.to_str().unwrap())),
                    ("policy".to_owned(), policy),
                    ("policyRevision".to_owned(), num(1)),
                ]),
            },
        )
        .unwrap();
    repo
}

fn seed_agent(rig: &Rig, agent: &str, runtime: &str, role: &str, model: Option<(&str, &str)>) {
    let mut fields = BTreeMap::from([
        ("projectId".to_owned(), text(PROJECT)),
        ("runtimePluginId".to_owned(), text(runtime)),
        ("role".to_owned(), text(role)),
    ]);
    if let Some((model_id, effort)) = model {
        fields.insert("modelId".to_owned(), text(model_id));
        fields.insert("effort".to_owned(), text(effort));
    }
    rig.state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.into(),
                fields,
            },
        )
        .unwrap();
}

fn write_bin(rig: &Rig, name: &str, bytes: &[u8]) -> PathBuf {
    let path = rig.base.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn muse_manifest_url() -> String {
    format!(
        "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={MUSE_VERSION}&file=manifest.json"
    )
}

fn pi_block(executable_sha256: &str, package_sha256: &str) -> CliBlock {
    CliBlock {
        runtime_id: PI.into(),
        protocol_id: "pi.pi.one-shot.v1".into(),
        min_version: PI_VERSION.into(),
        vendor_evidence_kind: EvidenceKind::None,
        npm_package: None,
        versions: vec![VersionRow {
            version: PI_VERSION.into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: Some("pi".into()),
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "pi/pi".into(),
                    sha256: executable_sha256.into(),
                },
                helpers: vec![HelperEntry {
                    name: "package.json".into(),
                    relpath: "pi/package.json".into(),
                    sha256: package_sha256.into(),
                    gates_nested_sandbox_off: false,
                }],
                egress_hosts: Vec::new(),
                fallback_models: None,
                replaces: None,
            }],
        }],
    }
}

fn muse_block(executable_sha256: &str) -> CliBlock {
    CliBlock {
        runtime_id: MUSE.into(),
        protocol_id: "meta.muse.one-shot.v1".into(),
        min_version: MUSE_VERSION.into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: MUSE_VERSION.into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: Some(executable_sha256.into()),
                manifest_url: Some(muse_manifest_url()),
                executable: FileEntry {
                    relpath: "muse".into(),
                    sha256: executable_sha256.into(),
                },
                helpers: Vec::new(),
                egress_hosts: Vec::new(),
                fallback_models: None,

                replaces: None,
            }],
        }],
    }
}

fn seed_envelope(rig: &Rig, muse_sha: Option<&str>, codex_sha: Option<&str>) {
    let mut doc = super::runtime_test_support::list_for_signing();
    let fixture = document::parse_document(include_bytes!(
        "../../tests/it/fixtures/sr_rp_05_floor.json"
    ))
    .expect("fixture floor");
    doc.clis.extend(fixture.clis);
    if let Some(sha) = muse_sha {
        // The production floor carries a reviewed muse row; the signed
        // fixture keeps it and adds the fixture row above the floor minimum.
        let row = muse_block(sha).versions.pop().expect("fixture muse row");
        doc.clis
            .iter_mut()
            .find(|block| block.runtime_id == MUSE)
            .expect("floor muse block")
            .versions
            .push(row);
    }
    if let Some(sha) = codex_sha {
        let block = doc
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == CODEX)
            .expect("floor codex block");
        block.versions.push(VersionRow {
            version: CODEX_VERSION.into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: "x86_64".into(),
                npm_platform_version: Some(format!("{CODEX_VERSION}-linux-x64")),
                archive_sri: None,
                package_root: Some("package/vendor/x86_64-unknown-linux-musl".into()),
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "bin/codex".into(),
                    sha256: sha.into(),
                },
                helpers: Vec::new(),
                egress_hosts: Vec::new(),
                fallback_models: None,

                replaces: None,
            }],
        });
    }
    doc.sequence = doc.sequence.saturating_add(1);
    let payload = document::render_document(&doc);
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&FIXTURE_SEED).unwrap();
    let envelope = serde_json::to_vec(&serde_json::json!({
        "key_id": "sr-rp-05-fixture",
        "payload": b64(&payload),
        "signature": b64(signer.sign(&payload).as_ref()),
    }))
    .unwrap();
    std::fs::create_dir_all(rig.base.join("runtimes")).unwrap();
    std::fs::write(rig.base.join("runtimes/runtime-list.json"), envelope).unwrap();
}

fn runtime_manifest(runtime: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("kind".to_owned(), text("AgentRuntimePlugin")),
        (
            "metadata".to_owned(),
            JsonValue::Object(BTreeMap::from([("id".to_owned(), text(runtime))])),
        ),
    ]))
}

fn make_ready(rig: &Rig, runtime: &str, version: &str, binary: &Path, digest: &str, schema: &str) {
    let manifest = runtime_manifest(runtime);
    mark_ready(
        rig.state.filesystem(),
        &ReadyRuntime {
            id: runtime,
            plugin_version: version,
            binary_path: binary.to_str().unwrap(),
            digest,
            manifest: &manifest,
            actor: "human:op",
            tested_at: UNIX_EPOCH,
            data_dir_identity: &rig.identity,
            schema_hash: Some(schema),
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
}

fn assert_muse_ready(rig: &Rig, digest: &str) {
    let entries =
        wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem()).unwrap();
    let muse = entries
        .iter()
        .find(|entry| {
            entry.id == MUSE && entry.state == wefton_contracts::proto_vocab::PluginState::Ready
        })
        .expect("admission must publish a READY muse row");
    assert_eq!(muse.digest, digest, "READY digest follows admission");
    assert_eq!(muse.plugin_version, MUSE_VERSION);
}

fn admit_muse(rig: &Rig, binary: &Path, digest: &str) {
    let entries =
        wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem()).unwrap();
    assert!(
        entries.iter().all(|entry| entry.id != MUSE),
        "admission must start without a READY muse row"
    );
    let ports = super::host_probe::AdmissionPorts {
        expected_version: None,
        isolated: ScriptedIsolated::new(MUSE_VERSION_LINE, Some(BTreeMap::new())),
        list: super::runtime_fetch::RuntimeListInputs::production(Arc::new(FakeFetch::default())),
        registry: production_table().entries().to_vec(),
        manifests: Some(vec![runtime_manifest(MUSE)]),
        data_dir_identity: rig.identity.clone(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let argv = vec![
        "--runtime-binary".to_string(),
        binary.to_str().unwrap().to_string(),
    ];
    let (report, _) = super::host_probe::run_admission_entry(
        &argv,
        &ports,
        rig.state.as_ref(),
        rig.clock.as_ref(),
        Some("human:op"),
        None,
        super::host_probe::test_consent(),
    )
    .unwrap();
    let muse = report
        .results
        .iter()
        .find(|result| result.runtime == MUSE)
        .expect("muse offered");
    assert!(muse.probed, "muse must be admitted: {muse:?}");
    assert_eq!(muse.version.as_deref(), Some(MUSE_VERSION));
    let source = report.list.as_ref().map(|list| list.source.as_str());
    assert_ne!(
        source,
        Some("floor"),
        "muse admission must use the test-signed list, not the floor: {muse:?}"
    );
    assert_ne!(
        muse.list_source,
        Some("floor"),
        "muse probe must record a non-floor list source: {muse:?}"
    );
    assert_muse_ready(rig, digest);
}

fn seed_pi_envelope(rig: &Rig, pi_sha: &str) {
    // The probe reads pi's version from the hash-pinned package.json
    // beside the executable, so the rig carries one like the archive.
    let package = format!(r#"{{"name":"pi","version":"{PI_VERSION}"}}"#);
    std::fs::write(rig.base.join("package.json"), &package).unwrap();
    let mut doc = super::runtime_test_support::list_for_signing();
    let fixture = document::parse_document(include_bytes!(
        "../../tests/it/fixtures/sr_rp_05_floor.json"
    ))
    .expect("fixture floor");
    doc.clis.extend(fixture.clis);
    // The packed floor carries a reviewed pi block: the fixture row
    // goes into it (like the muse seeder above), not beside it as a
    // duplicate block, which the list parser refuses. The floor's pi
    // block is an https-archive block, so the row names its archive.
    let mut row = pi_block(pi_sha, &sha256_hex(package.as_bytes()))
        .versions
        .pop()
        .expect("fixture pi row");
    row.platforms[0].archive_sri = Some(format!("sha512-{}", b64(&[7u8; 64])));
    doc.clis
        .iter_mut()
        .find(|block| block.runtime_id == PI)
        .expect("floor pi block")
        .versions
        .push(row);
    doc.sequence = doc.sequence.saturating_add(1);
    let payload = document::render_document(&doc);
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&FIXTURE_SEED).unwrap();
    let envelope = serde_json::to_vec(&serde_json::json!({
        "key_id": "sr-rp-05-fixture",
        "payload": b64(&payload),
        "signature": b64(signer.sign(&payload).as_ref()),
    }))
    .unwrap();
    std::fs::create_dir_all(rig.base.join("runtimes")).unwrap();
    std::fs::write(rig.base.join("runtimes/runtime-list.json"), envelope).unwrap();
}

fn assert_pi_ready(rig: &Rig, digest: &str) {
    let entries =
        wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem()).unwrap();
    let pi = entries
        .iter()
        .find(|entry| {
            entry.id == PI && entry.state == wefton_contracts::proto_vocab::PluginState::Ready
        })
        .expect("admission must publish a READY pi row");
    assert_eq!(pi.digest, digest, "READY digest follows admission");
    assert_eq!(pi.plugin_version, PI_VERSION);
}

fn admit_pi(rig: &Rig, binary: &Path, digest: &str) {
    let entries =
        wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem()).unwrap();
    assert!(
        entries.iter().all(|entry| entry.id != PI),
        "admission must start without a READY pi row"
    );
    let ports = super::host_probe::AdmissionPorts {
        expected_version: None,
        isolated: ScriptedIsolated::new(PI_VERSION_LINE, Some(BTreeMap::new())),
        list: super::runtime_fetch::RuntimeListInputs::production(Arc::new(FakeFetch::default())),
        registry: production_table().entries().to_vec(),
        manifests: Some(vec![runtime_manifest(PI)]),
        data_dir_identity: rig.identity.clone(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let argv = vec![
        "--runtime-binary".to_string(),
        binary.to_str().unwrap().to_string(),
    ];
    let (report, _) = super::host_probe::run_admission_entry(
        &argv,
        &ports,
        rig.state.as_ref(),
        rig.clock.as_ref(),
        Some("human:op"),
        None,
        super::host_probe::test_consent(),
    )
    .unwrap();
    let pi = report
        .results
        .iter()
        .find(|result| result.runtime == PI)
        .expect("pi offered");
    assert!(pi.probed, "pi must be admitted: {pi:?}");
    assert_eq!(pi.version.as_deref(), Some(PI_VERSION));
    let source = report.list.as_ref().map(|list| list.source.as_str());
    assert_ne!(
        source,
        Some("floor"),
        "pi admission must use the test-signed list, not the floor: {pi:?}"
    );
    assert_ne!(
        pi.list_source,
        Some("floor"),
        "pi probe must record a non-floor list source: {pi:?}"
    );
    assert_pi_ready(rig, digest);
}

fn seed_probe(rig: &Rig, agent: &str, binary: &Path, version: &str, registry: &[RuntimeIdentity]) {
    let scope = LaunchScope {
        project_id: PROJECT.into(),
        agent_id: agent.into(),
        session_id: SESSION.into(),
        mode: RuntimeWriteAccess::Write,
    };
    super::startup_probe::probe_scope(
        rig.state.as_ref(),
        rig.clock.as_ref(),
        &scope,
        binary,
        version,
        registry,
    )
    .unwrap();
}

use wefton_contracts::platform_records::ClockEvidence;

fn work_identity(
    rig: &Rig,
    agent: &str,
    runtime: &str,
    tasks: Vec<String>,
    requests: Vec<String>,
) -> WorkIdentity {
    let mut scope = wefton_host_state::platform_scope::platform_scope(&rig.base).unwrap();
    scope.project_id = Some(PROJECT.into());
    WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req".into(),
        scope,
        reason_code: "run".into(),
        project_id: PROJECT.into(),
        agent_id: agent.into(),
        run_id: "run".into(),
        session_id: SESSION.into(),
        turn_id: None,
        attempt_id: "attempt".into(),
        request_message_ids: requests,
        task_ids: tasks,
        runtime_id: runtime.into(),
        mode: "foreground".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

fn open_request(
    rig: &Rig,
    agent: &str,
    runtime: &str,
    mode: &str,
    version: &str,
    cwd: PathBuf,
) -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: PROJECT.into(),
            agent_id: agent.into(),
            session_id: SESSION.into(),
            mode: RuntimeWriteAccess::Write,
        },
        runtime_id: runtime.into(),
        mode: mode.into(),
        plugin_version: version.into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Write,
        cwd,
        deadline: TurnDeadline {
            expires_at: rig.clock.deadline_after(Duration::from_secs(10)).unwrap(),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "session.run/run".into(),
        session_id: None,
        compact: false,
    }
}

fn plan_deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "launch".into(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn commit_lease(
    rig: &Rig,
    planner: &super::retained_plan::HostRetainedPlanner,
    lease_request: &LeaseRequest,
    work: &WorkIdentity,
    agent: &str,
) -> Arc<dyn wefton_feature_ports::isolation::RetainedLaunchOwner> {
    let held = wefton_foundation::redact::held_value_registry();
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "lease",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_owned(),
            text("audit.obligation/6c65617365"),
        )])),
        &held,
    )
    .unwrap();
    let obligations = vec![wefton_state_ports::store::AuditObligation {
        key: "audit.obligation/6c65617365".into(),
        after_seq: 0,
        event,
    }];
    let mut budget = wefton_state_ports::audit::AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 10,
        max_steps: 20,
        max_elapsed: Duration::from_secs(5),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let barrier = rig.base.join("locks/audit-obligations.lock");
    let scope_id = format!("{PROJECT}/{agent}/run");
    let updates = planner.updates(&work.scope);
    let lease = wefton_sessions::session_command::launch_commit::request_retained_launch_lease(
        updates.as_ref(),
        lease_request,
        work.clone(),
        wefton_sessions::session_command::launch_commit::LaunchCommitInputs {
            state: rig.state.as_ref(),
            scope_id: &scope_id,
            obligations: &obligations,
            barrier: &barrier,
            project_id: PROJECT,
            held: &held,
            budget: &mut budget,
            elapsed: &|| Duration::ZERO,
        },
    )
    .unwrap();
    Arc::new(lease.into_owned(rig.state.clone()).unwrap())
}

fn init_git(worktree: &Path) {
    let git = |args: &[&str]| {
        let status = wefton_testkit::git::command()
            .args(args)
            .current_dir(worktree)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-b", "main"]);
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "user.name=test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "fixture",
    ]);
}

fn seed_review_copy(rig: &Rig, repo: &Path, agent: &str) -> PathBuf {
    use wefton_process::worktree_git::GitRunAdapter;
    use wefton_review::review_copy::archive_copy::review_copies_with_git;
    use wefton_review::review_copy::{CreateCopyRequest, create_review_copy};
    init_git(repo);
    let copies = review_copies_with_git(
        rig.state.clone(),
        PROJECT.into(),
        rig.clock.clone(),
        Arc::new(GitRunAdapter),
    );
    let review = create_review_copy(
        &copies,
        &CreateCopyRequest {
            data_dir: rig.base.clone(),
            worktree: repo.to_path_buf(),
            task_id: "task-review".into(),
            reviewer_agent_id: agent.into(),
            report_revision: 3,
            max_bytes: 1024 * 1024,
        },
    )
    .unwrap();
    let source = &review.isolation.source_identity;
    let attached = JsonValue::Object(BTreeMap::from([
        ("reviewerAgentId".to_owned(), text(agent)),
        ("reportRevision".to_owned(), num(3)),
        ("dir".to_owned(), text(review.dir.to_str().unwrap())),
        (
            "rootDir".to_owned(),
            text(review.root_dir.to_str().unwrap()),
        ),
        ("tmpDir".to_owned(), text(review.tmp_dir.to_str().unwrap())),
        (
            "isolation".to_owned(),
            JsonValue::Object(BTreeMap::from([
                ("source".to_owned(), text(repo.to_str().unwrap())),
                (
                    "sourceIdentity".to_owned(),
                    text(&format!("{}:{}", source.device, source.inode)),
                ),
            ])),
        ),
    ]));
    rig.state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-review".into(),
                fields: BTreeMap::from([
                    ("projectId".to_owned(), text(PROJECT)),
                    ("reviewerAgentId".to_owned(), text(agent)),
                    ("reviewRequestMessageId".to_owned(), text("msg-review")),
                    ("reportRevision".to_owned(), num(3)),
                    ("reviewCopy".to_owned(), attached),
                ]),
            },
        )
        .unwrap();
    let body = JsonValue::Object(BTreeMap::from([
        ("kind".to_owned(), text("review_request")),
        ("taskId".to_owned(), text("task-review")),
        ("reportRevision".to_owned(), num(3)),
    ]));
    rig.state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "messages",
            &InsertRecord {
                id: "msg-review".into(),
                fields: BTreeMap::from([
                    ("project_id".to_owned(), text(PROJECT)),
                    ("message_id".to_owned(), text("msg-review")),
                    ("to".to_owned(), text(agent)),
                    ("type".to_owned(), text("QUESTION")),
                    ("task_id".to_owned(), text("task-review")),
                    ("body".to_owned(), body),
                ]),
            },
        )
        .unwrap();
    review.dir.clone()
}

fn scrubbed(lease_request: &LeaseRequest, spawn: &BackendSpawnRequest, base: &str) -> String {
    let mut lease_request = lease_request.clone();
    let mut spawn = spawn.clone();
    for lease in [&mut lease_request.lease, &mut spawn.lease] {
        lease.request_id.clear();
        lease.lease_id.clear();
        lease.version_identity_ref.clear();
        lease.expires_at_utc = UNIX_EPOCH;
        lease.scope.user_identity.clear();
    }
    lease_request.request_id.clear();
    lease_request.scope.user_identity.clear();
    spawn.request_id.clear();
    spawn.scope.user_identity.clear();
    spawn.work.scope.user_identity.clear();
    spawn.version.request_id.clear();
    spawn.version.scope.user_identity.clear();
    spawn.version.verification_record_ref.clear();
    spawn.version.capability_record_ref.clear();
    spawn.version.provenance_ref.clear();
    spawn.policy.scope.user_identity.clear();
    if let Some(evidence) = spawn.policy.version_evidence.as_mut() {
        evidence.evidence_ref.clear();
        evidence.expires_at = UNIX_EPOCH;
    }
    format!("{lease_request:#?}\n{spawn:#?}").replace(base, "<base>")
}

fn slot<'a>(registry: &'a [RuntimeIdentity], runtime: &str) -> &'a RuntimeIdentity {
    registry
        .iter()
        .find(|entry| {
            entry.runtime_id == runtime
                && entry.os == std::env::consts::OS
                && entry.arch == std::env::consts::ARCH
        })
        .unwrap_or_else(|| panic!("missing registry row for {runtime}"))
}

fn claim(rig: &Rig, work: &WorkIdentity) {
    wefton_sessions::sessions::recovery_identity::claim_work(
        work,
        rig.state.project_store(PROJECT).unwrap(),
    )
    .unwrap();
}

#[path = "lnx_d47_muse_plans.rs"]
mod plans;

#[path = "lnx_d48_pi_plans.rs"]
mod pi_plans;
#[path = "tier2_admission_tests.rs"]
mod tier2;

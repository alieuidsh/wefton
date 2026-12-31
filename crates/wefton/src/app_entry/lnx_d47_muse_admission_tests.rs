#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use wefton_contracts::runtime_list::document::{
    CliBlock, EvidenceKind, FileEntry, ListDocument, PlatformRow, VersionRow,
};
use wefton_contracts::runtime_list::production_floor;
use wefton_contracts::runtime_list::refresh::load_envelope;
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeWriteAccess, ScopedRuntimeProbeInputPort,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
use wefton_transports::runtime_identity::{RuntimeIdentity, production_table};

use super::host_probe::{AdmissionPorts, HostProbeReport, HostProbeResult, run_admission_entry};
use super::launch_probe::LaunchProbe;
use super::runtime_isolated::{IsolatedRuntimePort, read_schema_file};
use super::runtime_test_support::{
    FakeFetch, ScriptedIsolated, SnapshotTempDir, TestKeys, Tripwire, bwrap_path,
    bwrap_unavailable, list_inputs, snapshot_tempdir,
};
use super::scoped_probe_inputs::ScopedReader;

const MUSE: &str = "meta.muse";
const MUSE_VERSION: &str = "1.4.15";
const MUSE_VERSION_LINE: &str = "muse 1.4.15";
const PROJECT: &str = "project_11111111111111111111111111111111";
const AGENT: &str = "agent_11111111111111111111111111111111";

type Map = BTreeMap<String, JsonValue>;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

#[derive(Clone)]
struct TestClock(Arc<AtomicU64>);
impl ClockPort for TestClock {
    fn now(&self) -> std::time::SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::PluginNotReady,
            message: "clock".into(),
            details: Default::default(),
        })
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn muse_manifest_url() -> String {
    format!(
        "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={MUSE_VERSION}&file=manifest.json"
    )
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

fn floor_with_muse(executable_sha256: &str) -> ListDocument {
    let mut floor = super::runtime_test_support::list_for_signing();
    // The production floor carries a reviewed muse row; the signed fixture
    // keeps it and adds the fixture row above the floor minimum.
    let row = muse_block(executable_sha256)
        .versions
        .pop()
        .expect("fixture muse row");
    floor
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == MUSE)
        .expect("floor muse block")
        .versions
        .push(row);
    floor.sequence = floor.sequence.saturating_add(1);
    floor
}

fn registry_with_muse(host_hash: &str) -> Vec<RuntimeIdentity> {
    production_table()
        .entries()
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            if entry.runtime_id == MUSE
                && entry.os == std::env::consts::OS
                && entry.arch == std::env::consts::ARCH
            {
                entry.binary_hash = host_hash.to_owned();
                entry.runtime_version = MUSE_VERSION.to_owned();
            }
            entry
        })
        .collect()
}

fn floor_without_muse() -> ListDocument {
    let mut floor = production_floor().expect("production floor");
    floor.clis.retain(|block| block.runtime_id != MUSE);
    floor
}

struct Harness {
    root: SnapshotTempDir,
    binary: PathBuf,
    state: Arc<dyn StatePorts>,
    clock: TestClock,
}

fn scope() -> LaunchScope {
    LaunchScope {
        project_id: PROJECT.into(),
        agent_id: AGENT.into(),
        session_id: "session".into(),
        mode: RuntimeWriteAccess::Write,
    }
}

fn harness(binary_bytes: &[u8]) -> Harness {
    let root = snapshot_tempdir();
    let base = std::fs::canonicalize(root.path()).unwrap();
    let binary = base.join("muse");
    std::fs::write(&binary, binary_bytes).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: base.clone(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: base.join("audit.log"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 1024 * 1024,
    });
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&base).unwrap();
    let creds = wefton_host_state::signin_store::host_credential_store(&base, vec![]).unwrap();
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(creds),
    ));
    Harness {
        root,
        binary,
        state,
        clock: TestClock(Arc::new(AtomicU64::new(1_000_000))),
    }
}

fn muse_manifest() -> JsonValue {
    JsonValue::Object(
        [
            ("kind".to_string(), text("AgentRuntimePlugin")),
            (
                "metadata".to_string(),
                JsonValue::Object([(String::from("id"), text(MUSE))].into_iter().collect()),
            ),
        ]
        .into_iter()
        .collect(),
    )
}

impl Harness {
    fn ports(
        &self,
        isolated: Arc<dyn IsolatedRuntimePort>,
        floor: ListDocument,
        registry: Vec<RuntimeIdentity>,
    ) -> AdmissionPorts {
        AdmissionPorts {
            expected_version: None,
            isolated,
            list: list_inputs(floor, &TestKeys::new(), Arc::new(FakeFetch::default())),
            registry,
            manifests: Some(vec![muse_manifest()]),
            data_dir_identity: self.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: false,
        }
    }

    fn launch_ports(
        &self,
        isolated: Arc<dyn IsolatedRuntimePort>,
        floor: ListDocument,
        registry: Vec<RuntimeIdentity>,
    ) -> super::host_probe::HostProbePorts {
        super::host_probe::HostProbePorts {
            probe: Arc::new(Tripwire),
            isolated,
            list: list_inputs(floor, &TestKeys::new(), Arc::new(FakeFetch::default())),
            data_dir_identity: self.root.path().to_string_lossy().into_owned(),
            registry,
            timeout: Duration::from_secs(3),
        }
    }

    fn mark_muse_ready(&self, content: &[u8]) {
        let manifest = JsonValue::Object(
            [
                ("kind".to_string(), text("AgentRuntimePlugin")),
                (
                    "metadata".to_string(),
                    JsonValue::Object([(String::from("id"), text(MUSE))].into_iter().collect()),
                ),
            ]
            .into_iter()
            .collect(),
        );
        mark_ready(
            self.state.filesystem(),
            &ReadyRuntime {
                id: MUSE,
                plugin_version: MUSE_VERSION,
                binary_path: self.binary.to_str().unwrap(),
                digest: &sha256_hex(content),
                manifest: &manifest,
                actor: "human:op",
                tested_at: UNIX_EPOCH,
                data_dir_identity: "test-data-dir",
                schema_hash: Some("sha256:muse"),
                source_path: None,
                outside_sandbox: true,
            },
        )
        .unwrap();
    }

    fn seed_muse(&self) {
        self.state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: [(String::from("name"), text("project"))]
                        .into_iter()
                        .collect(),
                },
            )
            .unwrap();
        let fields: Map = [
            ("projectId", text(PROJECT)),
            ("runtimePluginId", text(MUSE)),
            ("role", text("worker")),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        self.state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: AGENT.into(),
                    fields,
                },
            )
            .unwrap();
    }
}

fn result<'a>(
    report: &'a super::host_probe::HostProbeReport,
    runtime: &str,
) -> &'a HostProbeResult {
    report
        .results
        .iter()
        .find(|result| result.runtime == runtime)
        .unwrap_or_else(|| panic!("{runtime} must be offered: {report:?}"))
}

fn bilingual(result: &HostProbeResult) -> (String, String) {
    (
        result.message.clone().unwrap_or_default(),
        result.message_zh.clone().unwrap_or_default(),
    )
}

#[test]
fn lnx_d47_signed_list_offers_and_admits_muse() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);

    let keys = TestKeys::new();
    let floor = floor_with_muse(&hash);
    let signed = keys.envelope(&floor);
    let loaded = load_envelope(
        &production_floor().expect("production floor"),
        &keys.list_keys(),
        &signed,
    )
    .expect("test-signed muse list verifies");
    let block = loaded
        .clis
        .iter()
        .find(|block| block.runtime_id == MUSE)
        .expect("muse block");
    assert!(
        block
            .versions
            .iter()
            .flat_map(|row| row.platforms.iter())
            .any(|platform| platform.os == "linux" && platform.arch == "x86_64"),
        "muse linux block"
    );

    h.mark_muse_ready(script);
    h.seed_muse();
    let isolated = ScriptedIsolated::new(MUSE_VERSION_LINE, Some(BTreeMap::new()));
    let ports = h.ports(isolated, floor, registry_with_muse(&hash));
    let argv = vec![
        "--runtime-binary".to_string(),
        h.binary.to_str().unwrap().to_string(),
    ];
    let (report, _) = run_admission_entry(
        &argv,
        &ports,
        h.state.as_ref(),
        &h.clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let muse = result(&report, MUSE);
    assert!(muse.probed, "muse must be admitted: {muse:?}");
    assert_eq!(muse.version.as_deref(), Some(MUSE_VERSION));

    let launch = LaunchProbe::new(
        h.state.clone(),
        Arc::new(h.clock.clone()),
        h.launch_ports(
            ScriptedIsolated::new(MUSE_VERSION_LINE, Some(BTreeMap::new())),
            floor_with_muse(&hash),
            registry_with_muse(&hash),
        ),
    );
    launch.ensure(&scope(), MUSE).unwrap();
    let context = ScopedReader::new(
        h.state.clone(),
        Arc::new(h.clock.clone()),
        registry_with_muse(&hash),
    )
    .context(&scope(), MUSE)
    .unwrap();
    assert_eq!(context.runtime_id, MUSE);
    assert_eq!(context.version, MUSE_VERSION);
    assert_eq!(context.binary_hash, hash);
    // The seeded seat names neither model nor level, so the probe
    // carries neither: the profile default is not a choice.
    assert_eq!(context.model, None);
    assert_eq!(context.effort, None);
}

fn probe_argv(h: &Harness) -> Vec<String> {
    vec![
        "--runtime-binary".to_string(),
        h.binary.to_str().unwrap().to_string(),
    ]
}

fn run_with(
    h: &Harness,
    isolated: Arc<dyn IsolatedRuntimePort>,
    floor: ListDocument,
    registry: Vec<RuntimeIdentity>,
    argv: Vec<String>,
) -> HostProbeReport {
    let ports = h.ports(isolated, floor, registry);
    run_admission_entry(
        &argv,
        &ports,
        h.state.as_ref(),
        &h.clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap()
    .0
}

fn scripted(version_line: &'static str) -> Arc<dyn IsolatedRuntimePort> {
    ScriptedIsolated::new(version_line, Some(BTreeMap::new()))
}

struct TruncatedHelp {
    version: &'static str,
}
impl IsolatedRuntimePort for TruncatedHelp {
    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        _: Duration,
    ) -> Result<String, &'static str> {
        super::runtime_isolated::checked_launch(candidate)?;
        Ok(self.version.to_owned())
    }
    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        _: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        super::runtime_isolated::checked_launch(candidate)?;
        Ok(files
            .iter()
            .map(|file| ((*file).to_owned(), Vec::new()))
            .collect())
    }
    fn help_surface(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        _: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        super::runtime_isolated::checked_launch(candidate)?;
        Ok(b"muse --json --model --session-id".to_vec())
    }
}

fn assert_bilingual_names_muse(result: &HostProbeResult, reason: &str, field: Option<&str>) {
    assert_eq!(result.runtime, MUSE);
    assert_eq!(result.reason.as_deref(), Some(reason), "{result:?}");
    assert_eq!(result.field.as_deref(), field, "{result:?}");
    let (en, zh) = bilingual(result);
    assert!(en.contains(MUSE), "EN names Muse: {en}");
    assert!(zh.contains(MUSE), "zh-TW names Muse: {zh}");
    assert!(!zh.is_ascii(), "zh-TW is Traditional Chinese: {zh}");
}

fn assert_en_names_version(result: &HostProbeResult, version: &str) {
    let (en, _) = bilingual(result);
    assert!(en.contains(version), "EN names the version: {en}");
}

fn assert_bilingual_error_names_muse(error: &WeftonError, reason: &str, field: &str) {
    let detail = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => panic!("{key} missing: {error:?}"),
    };
    assert_eq!(detail("reason"), reason);
    assert_eq!(detail("field"), field);
    let en = &error.message;
    let zh = detail("message_zh_tw");
    assert!(en.contains(MUSE), "EN names Muse: {en}");
    assert!(zh.contains(MUSE), "zh-TW names Muse: {zh}");
    assert!(!zh.is_ascii(), "zh-TW is Traditional Chinese: {zh}");
}

#[test]
fn lnx_d47_muse_refusal_names_missing_platform_row() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);
    h.mark_muse_ready(script);
    h.seed_muse();
    let mut registry = registry_with_muse(&hash);
    for entry in registry.iter_mut().filter(|entry| entry.runtime_id == MUSE) {
        entry.arch = "aarch64".into();
    }
    let launch = LaunchProbe::new(
        h.state.clone(),
        Arc::new(h.clock.clone()),
        h.launch_ports(
            scripted(MUSE_VERSION_LINE),
            floor_with_muse(&hash),
            registry,
        ),
    );
    let error = launch.ensure(&scope(), MUSE).unwrap_err();
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_bilingual_error_names_muse(&error, "runtime_platform_unreviewed", "platform");
}

#[test]
fn lnx_d47_muse_refusal_names_missing_signed_list_entry() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);
    let report = run_with(
        &h,
        scripted(MUSE_VERSION_LINE),
        floor_without_muse(),
        registry_with_muse(&hash),
        probe_argv(&h),
    );
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "runtime_signed_entry_missing", Some("signed_list"));
    assert_en_names_version(muse, MUSE_VERSION);
}

#[test]
fn lnx_d47_muse_refusal_names_missing_binary() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);
    let report = run_with(
        &h,
        scripted(MUSE_VERSION_LINE),
        floor_without_muse(),
        registry_with_muse(&hash),
        Vec::new(),
    );
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "runtime binary not supplied", None);
    assert_en_names_version(muse, MUSE_VERSION);
    assert_eq!(muse.field, None);
}

#[test]
fn lnx_d47_muse_refusal_names_changed_binary() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let h = harness(script);
    let reviewed = production_table()
        .lookup_platform(MUSE, std::env::consts::OS, std::env::consts::ARCH)
        .expect("reviewed muse row for this platform")
        .clone();
    let report = run_with(
        &h,
        scripted(MUSE_VERSION_LINE),
        floor_with_muse(&reviewed.binary_hash),
        production_table().entries().to_vec(),
        probe_argv(&h),
    );
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "selected_launch_unverified", Some("binary_hash"));
}

#[test]
fn lnx_d47_muse_refusal_names_changed_version() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);
    let report = run_with(
        &h,
        scripted("muse 9.9.9"),
        floor_with_muse(&hash),
        registry_with_muse(&hash),
        probe_argv(&h),
    );
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "selected_launch_unverified", Some("runtime_version"));
    assert_en_names_version(muse, "9.9.9");
}

#[test]
fn lnx_d47_muse_refusal_names_unreadable_version() {
    use super::runtime_isolated::VERSION_UNREADABLE;
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);
    let isolated = ScriptedIsolated::new(MUSE_VERSION_LINE, Some(BTreeMap::new()));
    *isolated.version.lock().unwrap() = Err(VERSION_UNREADABLE);
    let isolated: Arc<dyn IsolatedRuntimePort> = isolated;
    let report = run_with(
        &h,
        isolated,
        floor_with_muse(&hash),
        registry_with_muse(&hash),
        probe_argv(&h),
    );
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "runtime_version_unreadable", Some("version"));
}

#[test]
fn lnx_d47_muse_refusal_names_unreadable_help_surface() {
    let script = b"#!/bin/sh\necho fixture-muse\n";
    let hash = sha256_hex(script);
    let h = harness(script);
    let report = run_with(
        &h,
        Arc::new(TruncatedHelp {
            version: MUSE_VERSION_LINE,
        }),
        floor_with_muse(&hash),
        registry_with_muse(&hash),
        probe_argv(&h),
    );
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "runtime_compat_probe_unavailable", Some("compat"));
    assert_en_names_version(muse, MUSE_VERSION);
    let (en, zh) = bilingual(muse);
    assert!(
        en.contains("--disable-approval"),
        "EN names the missing flag: {en}"
    );
    assert!(
        zh.contains("--disable-approval"),
        "zh-TW names the missing flag: {zh}"
    );
}

fn runnable_muse_script(help: &str) -> Vec<u8> {
    format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"{MUSE_VERSION_LINE}\"\nelse\necho \"{help}\"\nfi\n"
    )
    .into_bytes()
}

fn make_runnable(path: &std::path::Path) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn runnable_ports(
    h: &Harness,
    floor: ListDocument,
    registry: Vec<RuntimeIdentity>,
) -> AdmissionPorts {
    let scratch = h.root.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    h.ports(
        Arc::new(super::runtime_isolated::BubblewrapRuntimeLaunch::new(
            bwrap_path(),
            scratch,
        )),
        floor,
        registry,
    )
}

#[test]
fn real_iso_lnx_d47_signed_list_admits_muse_through_production_probe() {
    if bwrap_unavailable() {
        return;
    }
    let help = "muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id";
    let script = runnable_muse_script(help);
    let hash = sha256_hex(&script);
    let h = harness(&script);
    make_runnable(&h.binary);
    h.mark_muse_ready(&script);
    h.seed_muse();
    let ports = runnable_ports(&h, floor_with_muse(&hash), registry_with_muse(&hash));
    let (report, _) = run_admission_entry(
        &probe_argv(&h),
        &ports,
        h.state.as_ref(),
        &h.clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let muse = result(&report, MUSE);
    assert!(muse.probed, "installed muse must be admitted: {muse:?}");
    assert_eq!(muse.version.as_deref(), Some(MUSE_VERSION));
    let scratch = h.root.path().join("scratch-launch");
    std::fs::create_dir_all(&scratch).unwrap();
    let launch = LaunchProbe::new(
        h.state.clone(),
        Arc::new(h.clock.clone()),
        h.launch_ports(
            Arc::new(super::runtime_isolated::BubblewrapRuntimeLaunch::new(
                bwrap_path(),
                scratch,
            )),
            floor_with_muse(&hash),
            registry_with_muse(&hash),
        ),
    );
    launch.ensure(&scope(), MUSE).unwrap();
    let context = ScopedReader::new(
        h.state.clone(),
        Arc::new(h.clock.clone()),
        registry_with_muse(&hash),
    )
    .context(&scope(), MUSE)
    .unwrap();
    assert_eq!(context.runtime_id, MUSE);
    assert_eq!(context.version, MUSE_VERSION);
    assert_eq!(context.binary_hash, hash);
    // The seeded seat names neither model nor level, so the probe
    // carries neither: the profile default is not a choice.
    assert_eq!(context.model, None);
    assert_eq!(context.effort, None);
}

#[test]
fn real_iso_lnx_d47_signed_list_names_missing_flag_through_production_probe() {
    if bwrap_unavailable() {
        return;
    }
    let help = "muse --json --disable-approval --yolo --trust-workspace --reasoning-effort --contributor-mode --session-id";
    let script = runnable_muse_script(help);
    let hash = sha256_hex(&script);
    let h = harness(&script);
    make_runnable(&h.binary);
    let ports = runnable_ports(&h, floor_with_muse(&hash), registry_with_muse(&hash));
    let (report, _) = run_admission_entry(
        &probe_argv(&h),
        &ports,
        h.state.as_ref(),
        &h.clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let muse = result(&report, MUSE);
    assert!(!muse.probed);
    assert_bilingual_names_muse(muse, "runtime_compat_probe_unavailable", Some("compat"));
    let (en, zh) = bilingual(muse);
    assert!(en.contains("--model"), "EN names the missing flag: {en}");
    assert!(zh.contains("--model"), "zh-TW names the missing flag: {zh}");
}

#[test]
fn schema_file_read_resolves_every_component() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let nested = out.join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("schema.json"), b"{\"ok\":true}").unwrap();
    assert_eq!(
        read_schema_file(&out, "nested/schema.json", end).as_deref(),
        Some(b"{\"ok\":true}".as_slice())
    );
    let target = root.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("schema.json"), b"{\"evil\":true}").unwrap();
    std::os::unix::fs::symlink(&target, out.join("linked")).unwrap();
    assert!(read_schema_file(&out, "linked/schema.json", end).is_none());
    std::os::unix::fs::symlink(&target, nested.join("deep")).unwrap();
    assert!(read_schema_file(&out, "nested/deep/schema.json", end).is_none());
    std::fs::write(out.join("file.json"), b"{}").unwrap();
    assert!(read_schema_file(&out, "file.json/schema.json", end).is_none());
    let past = std::time::Instant::now() - std::time::Duration::from_secs(1);
    assert!(read_schema_file(&out, "nested/schema.json", past).is_none());
}

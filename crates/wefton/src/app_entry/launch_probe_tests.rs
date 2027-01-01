use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::{
    LocalProbePort, LocalProbeRequest, LocalProbeResult, LocalProbeStatus,
};
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeWriteAccess, ScopedRuntimeProbeInputPort,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
use wefton_transports::runtime_identity::RuntimeIdentity;
use wefton_transports::session_rpc::{ReviewedCodexIdentity, reviewed_codex_identity};

use super::LaunchProbe;
use crate::app_entry::host_probe::{HostProbePorts, run_host_probe};
use crate::app_entry::runtime_test_support::{
    FakeFetch, SnapshotTempDir, TestKeys, Tripwire, ViaProbe, floor_for, list_inputs,
    snapshot_tempdir,
};
use crate::app_entry::scoped_probe_inputs::ScopedReader;

const NOW_SECS: u64 = 1_000_000;
const SCRIPT_HASH: &str = "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183";
const SCRIPT: &[u8] = b"#!/bin/sh\necho 0.180.0\n";
const PROJECT: &str = "project_11111111111111111111111111111111";
const AGENT: &str = "agent_11111111111111111111111111111111";

#[derive(Clone)]
struct TestClock(Arc<AtomicU64>);
impl ClockPort for TestClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(super::unverified("clock"))
    }
}

struct FakeProbe {
    answer: LocalProbeResult,
    calls: AtomicUsize,
    requests: Mutex<Vec<LocalProbeRequest>>,
}
impl FakeProbe {
    fn new(status: LocalProbeStatus, version: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            answer: LocalProbeResult {
                name: "openai.codex".into(),
                found: true,
                path: None,
                version: version.map(str::to_owned),
                help_flags_observed: Vec::new(),
                status,
                note: String::new(),
                reason: None,
            },
            calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
        })
    }
    fn good() -> Arc<Self> {
        Self::new(
            LocalProbeStatus::PresentUnverified,
            Some("codex-cli 0.180.0"),
        )
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}
impl LocalProbePort for FakeProbe {
    fn probe_local_executable(
        &self,
        request: &LocalProbeRequest,
    ) -> Result<LocalProbeResult, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.clone());
        Ok(self.answer.clone())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
}

struct Harness {
    root: SnapshotTempDir,
    binary: PathBuf,
    state: Arc<dyn StatePorts>,
    clock: TestClock,
}

fn harness() -> Harness {
    let root = snapshot_tempdir();
    let base = std::fs::canonicalize(root.path()).unwrap();
    let binary = base.join("fake-codex");
    std::fs::write(&binary, SCRIPT).unwrap();
    std::fs::write(
        binary.parent().unwrap().join("codex-code-mode-host"),
        SCRIPT,
    )
    .unwrap();
    std::fs::create_dir_all(base.join("codex-resources")).unwrap();
    std::fs::write(base.join("codex-resources/bwrap"), SCRIPT).unwrap();
    std::fs::create_dir_all(base.join("codex-path")).unwrap();
    std::fs::write(base.join("codex-path/rg"), SCRIPT).unwrap();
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
        clock: TestClock(Arc::new(AtomicU64::new(NOW_SECS))),
    }
}

fn identity() -> ReviewedCodexIdentity {
    ReviewedCodexIdentity {
        binary_hash: SCRIPT_HASH,
        linux_code_mode_host_hash: SCRIPT_HASH,
        linux_bwrap_hash: SCRIPT_HASH,
        linux_rg_hash: SCRIPT_HASH,
        ..reviewed_codex_identity()
    }
}

fn ports(probe: Arc<FakeProbe>, data_dir: &std::path::Path) -> HostProbePorts {
    HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated: Arc::new(ViaProbe(probe)),
        list: list_inputs(
            floor_for(&[identity()]),
            &TestKeys::new(),
            Arc::new(FakeFetch::default()),
        ),
        data_dir_identity: data_dir.to_string_lossy().into_owned(),
        registry: vec![(&identity()).into()],
        timeout: Duration::from_secs(3),
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

impl Harness {
    fn setup(&self) -> Arc<FakeProbe> {
        let probe = FakeProbe::good();
        let argv = vec![
            "--runtime-binary".to_string(),
            self.binary.to_str().unwrap().to_string(),
        ];
        let (report, _) = run_host_probe(
            &argv,
            Some(&ports(probe.clone(), self.root.path())),
            self.state.as_ref(),
            &self.clock,
            Some("human:op"),
            None,
        )
        .unwrap();
        assert!(
            report.results.iter().all(|result| result.probed),
            "{report:?}"
        );
        probe
    }

    fn seed(&self, effort: Option<&str>) {
        self.seed_runtime("openai.codex", effort);
    }

    fn seed_runtime(&self, runtime: &str, effort: Option<&str>) {
        self.state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: [("name".to_string(), text("project"))]
                        .into_iter()
                        .collect(),
                },
            )
            .unwrap();
        let mut fields: std::collections::BTreeMap<String, JsonValue> = [
            ("projectId", text(PROJECT)),
            ("runtimePluginId", text(runtime)),
            ("role", text("worker")),
            ("modelId", text("model")),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        fields.insert("effort".into(), effort.map(text).unwrap_or(JsonValue::Null));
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

    fn launch(&self, probe: Arc<FakeProbe>) -> LaunchProbe {
        LaunchProbe::new(
            self.state.clone(),
            Arc::new(self.clock.clone()),
            ports(probe, self.root.path()),
        )
    }

    fn reader(&self) -> ScopedReader {
        ScopedReader::new(
            self.state.clone(),
            Arc::new(self.clock.clone()),
            vec![(&identity()).into()],
        )
    }

    fn project_rows(&self) -> Vec<StoredRecord> {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .list("runtime-probes", &|_| true)
            .unwrap()
    }

    fn global_rows(&self) -> Vec<StoredRecord> {
        self.state
            .store()
            .list("runtime-probes", &|_| true)
            .unwrap()
    }
}

fn scope() -> LaunchScope {
    LaunchScope {
        project_id: PROJECT.into(),
        agent_id: AGENT.into(),
        session_id: "session".into(),
        mode: RuntimeWriteAccess::Write,
    }
}

fn field(error: &WeftonError, key: &str) -> Option<String> {
    match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

#[test]
fn probescope_ensure_writes_scoped_row_from_ready_record() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let probe = FakeProbe::good();
    h.launch(probe.clone())
        .ensure(&scope(), "openai.codex")
        .unwrap();

    assert_eq!(probe.calls(), 1);
    let rows = h.project_rows();
    assert_eq!(rows.len(), 1, "one project row");
    assert_eq!(row_text(&rows[0], "runtimeVersion"), "0.180.0");
    let row = &rows[0];
    assert_eq!(row.fields.get("agentId"), Some(&text(AGENT)));
    assert_eq!(row.fields.get("binaryHash"), Some(&text(SCRIPT_HASH)));
    // The ensure re-pins the ready record: on Linux a signed row runs from
    // its private snapshot, not the installed file. Windows makes no copy
    // and pins the canonical installed file it rehashed.
    let launched = row_text(&rows[0], "binaryPath");
    if cfg!(target_os = "linux") {
        assert!(
            launched.contains("runtimes/snapshots"),
            "ensure runs the private snapshot: {launched}"
        );
    } else {
        assert_eq!(
            launched,
            std::fs::canonicalize(&h.binary).unwrap().to_str().unwrap()
        );
    }
    assert_eq!(std::fs::read(&launched).unwrap(), SCRIPT);
    let nanos = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value)) => value.parse::<u128>().unwrap(),
        other => panic!("{key}: {other:?}"),
    };
    assert_eq!(
        nanos("expiresAtNanos") - nanos("observedAtNanos"),
        86_400 * 1_000_000_000
    );
    let requests = probe.requests.lock().unwrap();
    let launch = requests[0].launch.as_ref().expect("explicit launch");
    // The probe runs through its open descriptor on Linux (the row above
    // shows that descriptor is the private snapshot) and by its verified
    // canonical path on Windows.
    #[cfg(target_os = "linux")]
    assert!(launch.command.starts_with("/proc/"), "{}", launch.command);
    #[cfg(windows)]
    assert_eq!(
        launch.command,
        std::fs::canonicalize(&h.binary).unwrap().to_str().unwrap()
    );
    drop(requests);
    assert_eq!(h.global_rows().len(), 1, "no second global row");
    let context = h.reader().context(&scope(), "openai.codex").unwrap();
    assert_eq!(context.evidence_ref, row.id);
}

#[test]
fn probescope_ensure_reuses_fresh_row() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let probe = FakeProbe::good();
    let launch = h.launch(probe.clone());
    launch.ensure(&scope(), "openai.codex").unwrap();
    launch.ensure(&scope(), "openai.codex").unwrap();
    assert_eq!(h.project_rows().len(), 1, "no second row inside 24 hours");
    assert_eq!(probe.calls(), 1, "the binary ran once in total");
}

#[test]
fn probescope_expired_row_is_replaced() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let probe = FakeProbe::good();
    let launch = h.launch(probe.clone());
    launch.ensure(&scope(), "openai.codex").unwrap();
    h.clock.0.store(NOW_SECS + 25 * 3600, Ordering::SeqCst);
    assert!(
        h.reader().context(&scope(), "openai.codex").is_err(),
        "the old row has expired"
    );
    launch.ensure(&scope(), "openai.codex").unwrap();
    assert_eq!(probe.calls(), 2);
    assert_eq!(
        h.project_rows().len(),
        2,
        "the expired row stays, a new one is added"
    );
    h.reader().context(&scope(), "openai.codex").unwrap();
}

#[test]
fn probescope_no_ready_record_names_runtime_binary() {
    let h = harness();
    h.seed(Some("high"));
    let probe = FakeProbe::good();
    let error = h
        .launch(probe.clone())
        .ensure(&scope(), "openai.codex")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("runtime_binary"));
    assert_eq!(probe.calls(), 0);
    assert!(h.project_rows().is_empty());
}

/// Without a private copy (Windows) a changed installed file is refused
/// with the binary-hash reason before anything runs or any row is written.
fn assert_changed_binary_refused(h: &Harness, probe: &FakeProbe, ensured: Result<(), WeftonError>) {
    let error = ensured.expect_err("a changed installed file never runs");
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary_hash"));
    assert_eq!(
        probe.calls(),
        0,
        "a binary whose hash is not approved never runs"
    );
    assert!(h.project_rows().is_empty());
}

#[test]
fn probescope_launch_refusal_names_the_file() {
    // A launch refusal names the file like a refused program does: the
    // catalog message carries the path in both languages, and the binary
    // detail pins it for machines.
    let error = super::refusal(
        "openai.codex",
        "runtime_binary_symlink",
        "binary",
        std::path::Path::new("/tmp/fake-codex.real"),
    );
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("runtime_binary_symlink")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary"));
    assert_eq!(
        field(&error, "binary").as_deref(),
        Some("/tmp/fake-codex.real")
    );
    assert!(
        error.message.contains("/tmp/fake-codex.real"),
        "message names the file: {}",
        error.message
    );
    assert!(
        field(&error, "message_zh_tw").is_some_and(|zh| zh.contains("/tmp/fake-codex.real")),
        "Chinese message names the file"
    );
    // Reasons without a catalog entry keep the generic message but still
    // carry the file.
    let error = super::refusal(
        "openai.codex",
        "no_such_reason",
        "binary",
        std::path::Path::new("/tmp/fake-codex.real"),
    );
    assert_eq!(error.message, "selected launch is unverified");
    assert_eq!(
        field(&error, "binary").as_deref(),
        Some("/tmp/fake-codex.real")
    );
}

fn repoint_ready(h: &Harness, path: &std::path::Path) {
    // On Linux the ready record names the private snapshot, so these
    // tests repoint the record itself at the file under test.
    let file = h.binary.parent().unwrap().join("runtimes/registry.json");
    let text = std::fs::read_to_string(&file).expect("admission writes a registry");
    let mut doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let runtimes = doc["runtimes"].as_array_mut().expect("runtimes array");
    let entry = runtimes
        .iter_mut()
        .find(|entry| entry["id"] == "openai.codex")
        .expect("an admitted codex row");
    entry["path"] = serde_json::Value::String(path.to_str().unwrap().to_owned());
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();
}

#[test]
fn probescope_digest_mismatch_refusal_names_the_file_through_ensure() {
    // The ready record names bytes the review did not approve: ensure
    // refuses with the binary-hash reason before anything runs and
    // names the file it pinned, on both platforms.
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let other = h.binary.with_file_name("fake-codex.other");
    std::fs::write(&other, b"#!/bin/sh\necho other\n").unwrap();
    repoint_ready(&h, &other);
    let probe = FakeProbe::good();
    let error = h
        .launch(probe.clone())
        .ensure(&scope(), "openai.codex")
        .expect_err("unapproved bytes never run");
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary_hash"));
    assert!(
        error.message.contains("fake-codex.other"),
        "{}",
        error.message
    );
    let pinned = std::fs::canonicalize(&other).unwrap();
    assert_eq!(
        field(&error, "binary").as_deref(),
        Some(pinned.to_str().unwrap())
    );
    assert_eq!(
        probe.calls(),
        0,
        "a binary whose hash is not approved never runs"
    );
    assert!(h.project_rows().is_empty());
}

/// The ready record names a symlink: ensure refuses through the
/// symlink branch and the catalog message names the resolved file in
/// both languages. Unix-only: it needs symlinks.
#[cfg(unix)]
#[test]
fn probescope_symlink_refusal_names_the_file_through_ensure() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let link = h.binary.with_file_name("fake-codex.link");
    std::os::unix::fs::symlink(&h.binary, &link).unwrap();
    repoint_ready(&h, &link);
    let probe = FakeProbe::good();
    let error = h
        .launch(probe.clone())
        .ensure(&scope(), "openai.codex")
        .expect_err("a symlinked binary refuses");
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("runtime_binary_symlink")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary"));
    let resolved = std::fs::canonicalize(&h.binary).unwrap();
    let resolved = resolved.to_str().unwrap();
    assert_eq!(field(&error, "binary").as_deref(), Some(resolved));
    assert!(
        error.message.contains(resolved),
        "message names the file: {}",
        error.message
    );
    assert!(
        field(&error, "message_zh_tw").is_some_and(|zh| zh.contains(resolved)),
        "Chinese message names the file"
    );
    assert_eq!(probe.calls(), 0);
    assert!(h.project_rows().is_empty());
}

#[test]
fn probescope_replaced_installed_binary_never_runs_the_replacement() {
    // The installed file is swapped for another one by rename (a new file
    // under the same name, as package updaters do) rather than rewritten in
    // place. Linux still runs its verified copy; Windows refuses.
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let staged = h.binary.with_file_name("fake-codex.new");
    std::fs::write(&staged, b"#!/bin/sh\necho swapped\n").unwrap();
    std::fs::rename(&staged, &h.binary).unwrap();
    let probe = FakeProbe::good();
    let ensured = h.launch(probe.clone()).ensure(&scope(), "openai.codex");
    if !cfg!(target_os = "linux") {
        assert_changed_binary_refused(&h, &probe, ensured);
        return;
    }
    ensured.unwrap();
    assert_eq!(probe.calls(), 1);
    let launched = row_text(&h.project_rows()[0], "binaryPath");
    assert!(launched.contains("runtimes/snapshots"), "{launched}");
    assert_eq!(std::fs::read(&launched).unwrap(), SCRIPT);
}

#[test]
fn probescope_changed_installed_binary_still_ensures_from_the_snapshot() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    // A byte changed in the installed file after admission does not reach
    // the launched copy: ensure still succeeds from the private snapshot.
    std::fs::write(&h.binary, b"#!/bin/sh\necho changed\n").unwrap();
    let probe = FakeProbe::good();
    let ensured = h.launch(probe.clone()).ensure(&scope(), "openai.codex");
    if !cfg!(target_os = "linux") {
        // Windows makes no copy, so the changed installed file is refused
        // before anything runs.
        assert_changed_binary_refused(&h, &probe, ensured);
        return;
    }
    ensured.unwrap();
    assert_eq!(probe.calls(), 1, "the version probe runs the snapshot");
    let rows = h.project_rows();
    assert_eq!(rows.len(), 1, "one project row");
    let launched = row_text(&rows[0], "binaryPath");
    assert!(
        launched.contains("runtimes/snapshots"),
        "ensure runs the private snapshot: {launched}"
    );
    assert_eq!(std::fs::read(&launched).unwrap(), SCRIPT);
}

#[test]
fn probescope_version_timeout_names_version() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let probe = FakeProbe::new(LocalProbeStatus::ProbeTimeout, None);
    let error = h
        .launch(probe.clone())
        .ensure(&scope(), "openai.codex")
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("runtime_version_timeout")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("version"));
    assert!(h.project_rows().is_empty());
}

fn row_text(row: &StoredRecord, key: &str) -> String {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

#[test]
fn probescope_scope_the_reader_refuses_is_left_to_the_reader() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let probe = FakeProbe::good();
    let launch = h.launch(probe.clone());
    let mut other = scope();
    other.agent_id = "agent_22222222222222222222222222222222".into();
    launch.ensure(&other, "openai.codex").unwrap();
    let mut other = scope();
    other.session_id.clear();
    launch.ensure(&other, "openai.codex").unwrap();
    launch.ensure(&scope(), "other.runtime").unwrap();
    assert_eq!(probe.calls(), 0);
    assert!(h.project_rows().is_empty());
    let error = h.reader().context(&scope(), "other.runtime").unwrap_err();
    assert_eq!(field(&error, "field").as_deref(), Some("runtime_id"));
}

#[test]
fn probescope_mismatched_scoped_row_without_probe_still_unverified() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));

    let canonical = std::fs::canonicalize(&h.binary).unwrap();
    let nanos = u128::from(NOW_SECS) * 1_000_000_000;
    let fields = [
        ("agentId", AGENT.to_string()),
        ("runtime", "openai.codex".to_string()),
        ("runtimeVersion", identity().runtime_version.to_string()),
        ("os", std::env::consts::OS.to_string()),
        ("binaryHash", SCRIPT_HASH.to_string()),
        ("binaryPath", canonical.to_str().unwrap().to_string()),
        ("schemaHash", "not-the-reviewed-schema".to_string()),
        ("observedAtNanos", nanos.to_string()),
        (
            "expiresAtNanos",
            (nanos + 86_400 * 1_000_000_000).to_string(),
        ),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), text(&value)))
    .collect();
    h.state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "runtime-probes",
            &InsertRecord {
                id: "probe-bad".into(),
                fields,
            },
        )
        .unwrap();
    let error = h.reader().context(&scope(), "openai.codex").unwrap_err();
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(field(&error, "field").as_deref(), Some("evidence_ref"));
}

#[test]
fn d29_route_default_agent_verifies_via_assignment() {
    let h = harness();
    h.setup();
    h.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("name".to_string(), text("project"))]
                    .into_iter()
                    .collect(),
            },
        )
        .unwrap();
    let fields: std::collections::BTreeMap<String, JsonValue> = [
        ("projectId".to_string(), text(PROJECT)),
        ("runtimePluginId".to_string(), text("openai.codex")),
        ("role".to_string(), text("worker")),
        ("modelId".to_string(), JsonValue::Null),
        ("effort".to_string(), JsonValue::Null),
        (
            "modelSelection".to_string(),
            JsonValue::Object(
                [
                    ("model".to_string(), text("route")),
                    ("effort".to_string(), text("route")),
                ]
                .into(),
            ),
        ),
    ]
    .into_iter()
    .collect();
    h.state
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
    // Decoy first: a distinct model collapsing to the same normalized key
    // as gpt-6-luna. Assignment canonicalization must prefer the exact
    // cliId row, not the first normalized hit.
    let catalog = JsonValue::Array(vec![
        JsonValue::Object(
            [
                ("cli".to_string(), text("codex")),
                ("model".to_string(), text("gpt6luna")),
                ("cliId".to_string(), text("gpt6luna")),
                ("efforts".to_string(), JsonValue::Array(vec![text("high")])),
            ]
            .into(),
        ),
        JsonValue::Object(
            [
                ("cli".to_string(), text("codex")),
                ("model".to_string(), text("gpt 6 luna")),
                ("cliId".to_string(), text("gpt-6-luna")),
                ("efforts".to_string(), JsonValue::Array(vec![text("high")])),
            ]
            .into(),
        ),
    ]);
    let assignments = JsonValue::Object(
        [(
            "codex".to_string(),
            JsonValue::Object(
                [(
                    "worker".to_string(),
                    JsonValue::Object(
                        [
                            ("model".to_string(), text("gpt-6-luna")),
                            ("effort".to_string(), text("high")),
                        ]
                        .into(),
                    ),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    h.state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [
                    ("catalog".to_string(), catalog),
                    ("assignments".to_string(), assignments),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    h.launch(FakeProbe::good())
        .ensure(&scope(), "openai.codex")
        .unwrap();
    let context = h
        .reader()
        .context(&scope(), "openai.codex")
        .expect("route-default agent must pass launch verification");
    assert_eq!(context.model.as_deref(), Some("gpt 6 luna"));
    assert_eq!(context.effort.as_deref(), Some("high"));
}

#[test]
fn probescope_reader_starts_without_effort() {
    let h = harness();
    h.setup();
    h.seed(None);
    let probe = FakeProbe::good();
    h.launch(probe).ensure(&scope(), "openai.codex").unwrap();
    assert_eq!(h.project_rows().len(), 1);
    // No level named, no gate: the probe carries the seat as stored.
    let context = h.reader().context(&scope(), "openai.codex").unwrap();
    assert_eq!(context.effort, None);
}

const COPILOT: &str = "github.copilot";
fn copilot_version() -> String {
    wefton_transports::runtime_identity::production_table()
        .lookup_platform(COPILOT, std::env::consts::OS, std::env::consts::ARCH)
        .unwrap()
        .runtime_version
        .clone()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The shipped table with the Copilot row of each platform pinned to a
/// fixture hash: the host platform's row to `host_hash`, the other
/// platform's row to `other_hash`.
fn copilot_registry(host_hash: &str, other_hash: &str) -> Vec<RuntimeIdentity> {
    let mut entries = wefton_transports::runtime_identity::production_table()
        .entries()
        .to_vec();
    for entry in entries
        .iter_mut()
        .filter(|entry| entry.runtime_id == COPILOT)
    {
        entry.binary_hash = if entry.os == std::env::consts::OS {
            host_hash
        } else {
            other_hash
        }
        .to_owned();
    }
    entries
}

impl Harness {
    /// A Ready Copilot record for `content` plus an agent that selects it.
    fn copilot_ready(&self, content: &[u8]) {
        let path = std::fs::canonicalize(self.root.path())
            .unwrap()
            .join("copilot");
        std::fs::write(&path, content).unwrap();
        let manifest = JsonValue::Object(
            [
                (
                    "kind".to_string(),
                    JsonValue::String("AgentRuntimePlugin".into()),
                ),
                (
                    "metadata".to_string(),
                    JsonValue::Object([("id".to_string(), text(COPILOT))].into_iter().collect()),
                ),
            ]
            .into_iter()
            .collect(),
        );
        wefton_plugins::registry::n01_runtime_ready::mark_ready(
            self.state.filesystem(),
            &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
                id: COPILOT,
                plugin_version: &copilot_version(),
                binary_path: path.to_str().unwrap(),
                digest: &sha256_hex(content),
                manifest: &manifest,
                actor: "human:op",
                tested_at: UNIX_EPOCH,
                data_dir_identity: "test-data-dir",
                schema_hash: Some("sha256:copilot"),
                source_path: None,
                outside_sandbox: true,
            },
        )
        .unwrap();
        self.seed_runtime(COPILOT, Some("high"));
    }

    fn copilot_launch(&self, probe: Arc<FakeProbe>, registry: Vec<RuntimeIdentity>) -> LaunchProbe {
        let mut ports = ports(probe, self.root.path());
        ports.registry = registry;
        LaunchProbe::new(self.state.clone(), Arc::new(self.clock.clone()), ports)
    }
}

fn copilot_probe() -> Arc<FakeProbe> {
    FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some(&format!("GitHub Copilot CLI {}.", copilot_version())),
    )
}

#[test]
fn lnx_d17_launch_admits_the_hash_reviewed_for_this_platform() {
    const HOST: &[u8] = b"#!/bin/sh\necho copilot for this platform\n";
    const OTHER: &[u8] = b"#!/bin/sh\necho copilot for the other platform\n";
    let registry = copilot_registry(&sha256_hex(HOST), &sha256_hex(OTHER));
    assert_eq!(
        registry
            .iter()
            .filter(|entry| entry.runtime_id == COPILOT)
            .count(),
        2,
        "one reviewed Copilot row per platform"
    );

    // The binary that matches this platform's row passes the hash gate and the
    // platform selection, the version probe reads the vendor's real line
    // with its trailing period, and the launch gate writes
    // its scoped evidence row.
    let h = harness();
    h.copilot_ready(HOST);
    let probe = copilot_probe();
    h.copilot_launch(probe.clone(), registry.clone())
        .ensure(&scope(), COPILOT)
        .unwrap();
    assert_eq!(probe.calls(), 1);
    let rows = h.project_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(row_text(&rows[0], "runtime"), COPILOT);
    assert_eq!(row_text(&rows[0], "runtimeVersion"), copilot_version());
    assert_eq!(row_text(&rows[0], "binaryHash"), sha256_hex(HOST));

    // The same binary with one byte changed is refused at the hash gate.
    let mut changed = HOST.to_vec();
    changed.push(b'x');
    let h = harness();
    h.copilot_ready(&changed);
    let probe = copilot_probe();
    let error = h
        .copilot_launch(probe.clone(), registry.clone())
        .ensure(&scope(), COPILOT)
        .unwrap_err();
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary_hash"));
    assert_eq!(probe.calls(), 0);

    // The binary pinned to the other platform's row (the old hash) is refused
    // with the stable reason and never runs.
    let h = harness();
    h.copilot_ready(OTHER);
    let probe = copilot_probe();
    let error = h
        .copilot_launch(probe.clone(), registry)
        .ensure(&scope(), COPILOT)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary_hash"));
    assert_eq!(probe.calls(), 0);
}

#[test]
fn lnx_d17_launch_refuses_an_unreviewed_binary_against_the_shipped_table() {
    let host = wefton_transports::runtime_identity::production_table()
        .lookup_platform(COPILOT, std::env::consts::OS, std::env::consts::ARCH)
        .expect("the shipped table reviews Copilot for this platform")
        .binary_hash
        .clone();
    assert_ne!(host, sha256_hex(b"#!/bin/sh\necho fixture\n"));
    let h = harness();
    h.copilot_ready(b"#!/bin/sh\necho fixture\n");
    let probe = copilot_probe();
    let registry = wefton_transports::runtime_identity::production_table()
        .entries()
        .to_vec();
    let error = h
        .copilot_launch(probe.clone(), registry)
        .ensure(&scope(), COPILOT)
        .unwrap_err();
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("selected_launch_unverified")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("binary_hash"));
    assert_eq!(probe.calls(), 0);
}

#[test]
fn lnx_d17_launch_names_a_platform_without_a_reviewed_row() {
    let h = harness();
    h.copilot_ready(b"#!/bin/sh\necho fixture\n");
    let probe = copilot_probe();
    let mut registry = copilot_registry(&"a".repeat(64), &"b".repeat(64));
    registry.retain(|entry| entry.runtime_id != COPILOT || entry.os != std::env::consts::OS);
    let error = h
        .copilot_launch(probe.clone(), registry)
        .ensure(&scope(), COPILOT)
        .unwrap_err();
    assert_eq!(
        field(&error, "reason").as_deref(),
        Some("runtime_platform_unreviewed")
    );
    assert_eq!(field(&error, "field").as_deref(), Some("platform"));
    assert_eq!(probe.calls(), 0);
}

#[test]
fn unrecorded_hash_refuses_even_a_fresh_admission() {
    let h = harness();
    h.setup();
    h.seed(Some("high"));
    let probe = FakeProbe::good();
    h.launch(probe.clone())
        .ensure(&scope(), "openai.codex")
        .unwrap();
    let mut p = ports(probe.clone(), h.root.path());
    p.registry[0].binary_hash.clear();
    let launch = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), p);
    let error = launch.ensure(&scope(), "openai.codex").unwrap_err();
    assert_eq!(
        field(&error, "field").as_deref(),
        Some("binary hash not yet recorded")
    );
    assert_eq!(probe.calls(), 1);
}

#[test]
fn grok_missing_hash_refused_before_scope_shortcuts() {
    let h = harness();
    let mut p = ports(FakeProbe::good(), h.root.path());
    p.registry[0].runtime_id = "xai.grok".into();
    p.registry[0].binary_hash.clear();
    let launch = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), p);
    let mut incomplete = scope();
    incomplete.session_id.clear();
    let error = launch.ensure(&incomplete, "xai.grok").unwrap_err();
    assert_eq!(
        field(&error, "field").as_deref(),
        Some("binary hash not yet recorded")
    );
}

#[test]
fn grok_missing_or_malformed_identity_refused_before_scope_shortcuts() {
    let h = harness();
    for value in [None, Some("bad"), Some(&"a".repeat(64))] {
        let mut p = ports(FakeProbe::good(), h.root.path());
        p.registry.clear();
        if let Some(hash) = value {
            let mut entry = wefton_transports::runtime_identity::production_table()
                .lookup("xai.grok")
                .unwrap()
                .clone();
            entry.binary_hash = hash.into();
            if hash.len() == 64 {
                entry.arch = "other".into();
            }
            p.registry.push(entry);
        }
        let launch = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), p);
        let mut incomplete = scope();
        incomplete.session_id.clear();
        assert!(launch.ensure(&incomplete, "xai.grok").is_err());
    }
}

#[test]
fn pi_scope_shortcut_requires_valid_recorded_identity() {
    let h = harness();
    let mut p = ports(FakeProbe::good(), h.root.path());
    p.registry[0].runtime_id = "pi.pi".into();
    p.registry[0].binary_hash.clear();
    let mut incomplete = scope();
    incomplete.session_id.clear();
    let launch = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), p);
    assert!(launch.ensure(&incomplete, "pi.pi").is_err());
    let mut p = ports(FakeProbe::good(), h.root.path());
    p.registry[0].runtime_id = "pi.pi".into();
    p.registry[0].binary_hash = "a".repeat(64);
    let launch = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), p);
    assert!(launch.ensure(&incomplete, "pi.pi").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn publisher_rows_from_committed_config_admit_at_launch() {
    // The launch leg of the publisher-row class test: for every runtime
    // setup offers, a Ready install shaped exactly like the row the
    // publisher makes from the committed clis.json block must pass the
    // real launch gate. Launch reads signed-list rows only for pi.pi
    // (pi_launch_version); for the other runtimes the committed block
    // supplies the protocol and version the gate checks.
    use wefton_contracts::runtime_list::document::{
        CliBlock, EvidenceKind, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };

    fn offered_ids() -> Vec<String> {
        let registry = wefton_plugin_rules::manifest::load_embedded_runtime_registry()
            .expect("shipped runtime registry");
        let mut ids = Vec::new();
        for runtime in &registry.runtimes {
            let JsonValue::Object(fields) = runtime else {
                continue;
            };
            let id = fields.get("metadata").and_then(|meta| match meta {
                JsonValue::Object(meta) => match meta.get("id") {
                    Some(JsonValue::String(id)) => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            });
            let here = fields.get("spec").and_then(|spec| match spec {
                JsonValue::Object(spec) => match spec.get("platforms") {
                    Some(JsonValue::Object(platforms)) => {
                        let os_ok = match platforms.get("os") {
                            Some(JsonValue::Array(list)) => list
                                .iter()
                                .any(|item| matches!(item, JsonValue::String(os) if os == "linux")),
                            _ => false,
                        };
                        let arch_ok = match platforms.get("architecture") {
                            Some(JsonValue::Array(list)) => list.iter().any(
                                |item| matches!(item, JsonValue::String(arch) if arch == "x86_64"),
                            ),
                            _ => false,
                        };
                        Some(os_ok && arch_ok)
                    }
                    _ => None,
                },
                _ => None,
            });
            if here == Some(true)
                && let Some(id) = id
            {
                ids.push(id);
            }
        }
        ids.sort();
        ids
    }

    fn committed_block(id: &str) -> serde_json::Value {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let clis: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(root.join("../../tools/runtime-list/clis.json"))
                .expect("read clis.json"),
        )
        .expect("clis.json parses");
        clis["clis"]
            .as_array()
            .expect("clis array")
            .iter()
            .find(|block| block["runtime_id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("committed clis.json block for {id}"))
            .clone()
    }

    fn probe_line(id: &str, version: &str) -> String {
        match id {
            "openai.codex" => format!("codex-cli {version}"),
            "github.copilot" => format!("GitHub Copilot CLI {version}."),
            "meta.muse" => format!("muse {version}"),
            "google.agy" => format!("agy {version}"),
            "pi.pi" => "0.0.0".to_owned(),
            "xai.grok" => format!("grok {version}"),
            other => panic!("no probe line for {other}"),
        }
    }

    fn ready_install(h: &Harness, id: &str, version: &str, path: &std::path::Path, digest: &str) {
        let manifest = JsonValue::Object(
            [
                (
                    "kind".to_string(),
                    JsonValue::String("AgentRuntimePlugin".into()),
                ),
                (
                    "metadata".to_string(),
                    JsonValue::Object([("id".to_string(), text(id))].into_iter().collect()),
                ),
            ]
            .into_iter()
            .collect(),
        );
        wefton_plugins::registry::n01_runtime_ready::mark_ready(
            h.state.filesystem(),
            &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
                id,
                plugin_version: version,
                binary_path: path.to_str().unwrap(),
                digest,
                manifest: &manifest,
                actor: "human:op",
                tested_at: UNIX_EPOCH,
                data_dir_identity: "test-data-dir",
                schema_hash: None,
                source_path: None,
                outside_sandbox: true,
            },
        )
        .unwrap();
        h.seed_runtime(id, Some("high"));
    }

    let offered = offered_ids();
    assert!(
        !offered.is_empty(),
        "the shipped registry offers nothing here"
    );
    for id in &offered {
        let block = committed_block(id);
        let protocol = block["protocol_id"].as_str().expect("protocol").to_owned();
        assert!(
            wefton_transports::xport_native_rpc::codex_contract::protocol_contract_for(&protocol)
                .is_some(),
            "{id} committed protocol {protocol} has no reviewed contract"
        );
        let version = block["min_version"]
            .as_str()
            .expect("min_version")
            .to_owned();
        let evidence = match block["vendor_evidence_kind"].as_str() {
            Some("npm-registry-signature") => EvidenceKind::NpmRegistrySignature,
            Some("meta-manifest-sha256") => EvidenceKind::MetaManifestSha256,
            Some("https-archive-sha512") => EvidenceKind::HttpsArchiveSha512,
            Some("https-binary-sha512") => EvidenceKind::HttpsBinarySha512,
            other => panic!("{id} has an unexpected evidence kind {other:?}"),
        };
        let platform = block["platforms"]
            .as_array()
            .expect("platforms")
            .iter()
            .find(|platform| platform["os"] == "linux" && platform["arch"] == "x86_64")
            .unwrap_or_else(|| panic!("{id} has no linux x86_64 platform"))
            .clone();
        let exe_rel = platform["executable"]["relpath"]
            .as_str()
            .expect("exe relpath")
            .to_owned();

        let h = harness();
        let keys = TestKeys::new();
        let base = std::fs::canonicalize(h.root.path()).unwrap();
        let root = base.join(format!("install-{}", id.replace('.', "-")));
        let exe_path = root.join(&exe_rel);
        std::fs::create_dir_all(exe_path.parent().unwrap()).unwrap();
        std::fs::write(&exe_path, SCRIPT).unwrap();
        let exe_hash = sha256_hex(SCRIPT);
        let mut helpers = Vec::new();
        for helper in platform["helpers"].as_array().expect("helpers") {
            let name = helper["name"].as_str().expect("helper name").to_owned();
            let relpath = helper["relpath"]
                .as_str()
                .expect("helper relpath")
                .to_owned();
            let helper_bytes = if id == "pi.pi" && name == "package.json" {
                format!(r#"{{"name":"@earendil-works/pi-coding-agent","version":"{version}"}}"#)
                    .into_bytes()
            } else {
                format!("{id}-{name}-bytes").into_bytes()
            };
            let helper_path = root.join(&relpath);
            std::fs::create_dir_all(helper_path.parent().unwrap()).unwrap();
            std::fs::write(&helper_path, &helper_bytes).unwrap();
            helpers.push(HelperEntry {
                name,
                relpath,
                sha256: sha256_hex(&helper_bytes),
                gates_nested_sandbox_off: helper["gates_nested_sandbox_off"]
                    .as_bool()
                    .expect("helper gate flag"),
            });
        }
        let full = CliBlock {
            runtime_id: id.clone(),
            protocol_id: protocol.clone(),
            min_version: version.clone(),
            vendor_evidence_kind: evidence,
            npm_package: block["npm_package"].as_str().map(str::to_owned),
            versions: vec![VersionRow {
                version: version.clone(),
                admission: "signed".into(),
                platforms: vec![PlatformRow {
                    download: None,
                    fallback_models: None,
                    egress_hosts: Vec::new(),
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    npm_platform_version: None,
                    archive_sri: None,
                    package_root: None,
                    manifest_sha256: None,
                    manifest_url: None,
                    executable: FileEntry {
                        relpath: exe_rel.clone(),
                        sha256: exe_hash.clone(),
                    },
                    helpers: helpers.clone(),
                    replaces: None,
                }],
            }],
        };
        let mut doc = floor_for(&[identity()]);
        doc.clis.retain(|block| block.runtime_id != *id);
        doc.clis.push(full.clone());
        ready_install(&h, id, &version, &exe_path, &exe_hash);
        let probe = FakeProbe::new(
            LocalProbeStatus::PresentUnverified,
            Some(&probe_line(id, &version)),
        );
        let ports = HostProbePorts {
            probe: Arc::new(Tripwire),
            isolated: Arc::new(ViaProbe(probe.clone())),
            list: list_inputs(doc, &keys, Arc::new(FakeFetch::default())),
            data_dir_identity: "test-data-dir".into(),
            registry: vec![RuntimeIdentity {
                runtime_id: id.clone(),
                runtime_version: version.clone(),
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                binary_hash: exe_hash.clone(),
                schema_hash: None,
                protocol_id: Some(protocol.clone()),
            }],
            timeout: Duration::from_secs(3),
        };
        let launch = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), ports);
        if let Err(error) = launch.ensure(&scope(), id) {
            panic!("{id} launch refused the publisher row: {error:?}");
        }

        // Without what launch requires, pi refuses: the helper-less row
        // is unverified at launch exactly as at setup and probe.
        if id == "pi.pi" {
            let h = harness();
            let keys = TestKeys::new();
            let base = std::fs::canonicalize(h.root.path()).unwrap();
            let root = base.join("install-pi-pi");
            let exe_path = root.join(&exe_rel);
            std::fs::create_dir_all(exe_path.parent().unwrap()).unwrap();
            std::fs::write(&exe_path, SCRIPT).unwrap();
            let exe_hash = sha256_hex(SCRIPT);
            let mut bare = full.clone();
            bare.versions[0].platforms[0].helpers.clear();
            let mut doc = floor_for(&[identity()]);
            doc.clis.retain(|block| block.runtime_id != *id);
            doc.clis.push(bare);
            ready_install(&h, id, &version, &exe_path, &exe_hash);
            let probe = FakeProbe::new(
                LocalProbeStatus::PresentUnverified,
                Some(&probe_line(id, &version)),
            );
            let ports = HostProbePorts {
                probe: Arc::new(Tripwire),
                isolated: Arc::new(ViaProbe(probe)),
                list: list_inputs(doc, &keys, Arc::new(FakeFetch::default())),
                data_dir_identity: "test-data-dir".into(),
                registry: vec![RuntimeIdentity {
                    runtime_id: id.clone(),
                    runtime_version: version.clone(),
                    os: std::env::consts::OS.into(),
                    arch: std::env::consts::ARCH.into(),
                    binary_hash: exe_hash.clone(),
                    schema_hash: None,
                    protocol_id: Some(protocol.clone()),
                }],
                timeout: Duration::from_secs(3),
            };
            let error = LaunchProbe::new(h.state.clone(), Arc::new(h.clock.clone()), ports)
                .ensure(&scope(), id)
                .expect_err("pi launch must refuse the helper-less row");
            assert_eq!(
                field(&error, "reason").as_deref(),
                Some(wefton_contracts::runtime_list::HELPER_UNVERIFIED),
                "pi launch refusal: {error:?}"
            );
        }
    }
}

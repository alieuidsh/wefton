#[allow(clippy::duplicate_mod)]
#[path = "../../../setup/tests/it/n01_r1b/fakes.rs"]
mod fakes;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use fakes::{FakeState, FrozenClock, fronts_over};
use wefton_execution_ports::process::{
    LocalProbePort, LocalProbeRequest, LocalProbeResult, LocalProbeStatus,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_plugins::registry::n01_runtime_list_store::{write_cache, write_sequence};
use wefton_setup::front::{PackageContext, PackageContextStatus};
use wefton_state_ports::store::StatePorts;
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
use wefton_transports::session_rpc::{ReviewedCodexIdentity, reviewed_codex_identity};

use super::{HostProbePorts, HostProbeReport, HostProbeResult, NOT_SUPPLIED, split_runtime_binary};
use crate::app_entry::n01_setup::{SetupHandlerPorts, offered_runtimes, setup_handler};
use crate::app_entry::runtime_test_support::{
    FakeFetch, SnapshotTempDir, TestKeys, Tripwire, ViaProbe, floor_for, list_inputs,
    snapshot_tempdir,
};

pub(crate) const SCRIPT_HASH: &str =
    "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183";
const SCRIPT: &[u8] = b"#!/bin/sh\necho 0.180.0\n";

type Hook = Box<dyn FnMut(&LocalProbeRequest) + Send>;

pub(crate) struct FakeProbe {
    answer: LocalProbeResult,
    calls: AtomicUsize,
    requests: Mutex<Vec<LocalProbeRequest>>,
    hook: Mutex<Option<Hook>>,
}

impl FakeProbe {
    pub(crate) fn new(status: LocalProbeStatus, version: Option<&str>) -> Arc<Self> {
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
            hook: Mutex::new(None),
        })
    }
    pub(crate) fn good() -> Arc<Self> {
        Self::new(
            LocalProbeStatus::PresentUnverified,
            Some("codex-cli 0.180.0"),
        )
    }
    pub(crate) fn calls(&self) -> usize {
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
        if let Some(hook) = self.hook.lock().unwrap().as_mut() {
            hook(request);
        }
        Ok(self.answer.clone())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
}

pub(crate) struct Harness {
    pub(crate) root: SnapshotTempDir,
    pub(crate) binary: PathBuf,
    pub(crate) state: Arc<dyn StatePorts>,
}

pub(crate) fn harness() -> Harness {
    let root = snapshot_tempdir();
    let base = root.path().to_path_buf();
    let binary = base.join("fake-codex");
    std::fs::write(&binary, SCRIPT).unwrap();
    std::fs::write(
        binary.parent().unwrap().join("codex-code-mode-host"),
        SCRIPT,
    )
    .unwrap();
    std::fs::create_dir_all(base.join("bin")).unwrap();
    std::fs::write(base.join("bin/codex-code-mode-host"), SCRIPT).unwrap();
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
    }
}

pub(crate) fn identity(hash: &'static str) -> ReviewedCodexIdentity {
    ReviewedCodexIdentity {
        binary_hash: hash,
        linux_code_mode_host_hash: SCRIPT_HASH,
        linux_bwrap_hash: SCRIPT_HASH,
        linux_rg_hash: SCRIPT_HASH,
        ..reviewed_codex_identity()
    }
}

pub(crate) fn run(
    h: &Harness,
    probe: Arc<FakeProbe>,
    registry: Vec<ReviewedCodexIdentity>,
    extra: &[&str],
) -> (i32, String) {
    run_as(h, probe, registry, extra, Some("human:op"))
}

fn run_as(
    h: &Harness,
    probe: Arc<FakeProbe>,
    registry: Vec<ReviewedCodexIdentity>,
    extra: &[&str],
    actor: Option<&str>,
) -> (i32, String) {
    let floor = floor_for(&registry);
    run_with_floor(h, probe, registry, floor, extra, actor)
}

pub(crate) fn run_with_floor(
    h: &Harness,
    probe: Arc<FakeProbe>,
    registry: Vec<ReviewedCodexIdentity>,
    floor: wefton_contracts::runtime_list::document::ListDocument,
    extra: &[&str],
    actor: Option<&str>,
) -> (i32, String) {
    run_with_registry(
        h,
        probe,
        registry.iter().map(Into::into).collect(),
        floor,
        extra,
        actor,
    )
}

pub(crate) fn seed_verified_floor(
    h: &Harness,
    keys: &TestKeys,
    floor: &wefton_contracts::runtime_list::document::ListDocument,
) {
    let envelope = String::from_utf8(keys.envelope(floor)).unwrap();
    let sequence = floor.sequence.to_string();
    let fields = || {
        std::collections::BTreeMap::from([
            ("envelope".to_string(), JsonValue::String(envelope.clone())),
            ("sequence".to_string(), JsonValue::String(sequence.clone())),
        ])
    };
    match h.state.store().get("runtime-lists", "current").unwrap() {
        Some(row)
            if matches!(row.fields.get("envelope"), Some(JsonValue::String(_)))
                && matches!(row.fields.get("sequence"), Some(JsonValue::String(_))) =>
        {
            h.state
                .store()
                .update("runtime-lists", "current", None, &mut |record| {
                    record.fields = fields();
                    Ok(Some(record.clone()))
                })
                .unwrap();
        }
        None => {
            h.state
                .store()
                .insert(
                    "runtime-lists",
                    &wefton_state_ports::store::InsertRecord {
                        id: "current".into(),
                        fields: fields(),
                    },
                )
                .unwrap();
        }
        Some(_) => {}
    }
}

pub(crate) fn run_with_registry(
    h: &Harness,
    probe: Arc<FakeProbe>,
    registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    floor: wefton_contracts::runtime_list::document::ListDocument,
    extra: &[&str],
    actor: Option<&str>,
) -> (i32, String) {
    run_with_registry_keys(h, probe, registry, floor, extra, actor, &TestKeys::new())
}

pub(crate) fn run_with_login_verify(
    h: &Harness,
    probe: Arc<FakeProbe>,
    registry: Vec<ReviewedCodexIdentity>,
    extra: &[&str],
) -> (i32, String) {
    let floor = floor_for(&registry);
    let keys = TestKeys::new();
    seed_verified_floor(h, &keys, &floor);
    let context = GlobalContext {
        data_dir: h.root.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let clock = FrozenClock(now());
    let verified_at = now();
    let verify = move |_: &str, _: &Path, _: &str, _: SystemTime, _: SystemTime| {
        Ok::<_, WeftonError>(verified_at)
    };
    let ports = SetupHandlerPorts {
        state: h.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(Arc::new(FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(|_: &Path| Err(fakes::fake_error())),
        sandbox: None,
        host_probe: Some(HostProbePorts {
            probe: Arc::new(Tripwire),
            isolated: Arc::new(ViaProbe(probe)),
            list: list_inputs(floor, &keys, Arc::new(FakeFetch::default())),
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            registry: registry.iter().map(Into::into).collect(),
            timeout: Duration::from_secs(3),
        }),
        home_dir: None,
        fetch: None,
    };
    let mut argv = vec!["--machine".to_string()];
    argv.extend(extra.iter().map(|word| word.to_string()));
    let mut out = Vec::new();
    let status = setup_handler(&argv, &context, ports, &mut out).unwrap();
    (status, String::from_utf8(out).unwrap())
}

pub(crate) fn run_with_registry_keys(
    h: &Harness,
    probe: Arc<FakeProbe>,
    registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    floor: wefton_contracts::runtime_list::document::ListDocument,
    extra: &[&str],
    actor: Option<&str>,
    keys: &TestKeys,
) -> (i32, String) {
    seed_verified_floor(h, keys, &floor);
    let context = GlobalContext {
        data_dir: h.root.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let clock = FrozenClock(now());
    let verify = |_: &str,
                  _: &Path,
                  _: &str,
                  _: std::time::SystemTime,
                  _: std::time::SystemTime|
     -> Result<std::time::SystemTime, WeftonError> { Err(fakes::fake_error()) };
    let ports = SetupHandlerPorts {
        state: h.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(Arc::new(FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(|_: &Path| Err(fakes::fake_error())),
        sandbox: None,
        host_probe: Some(HostProbePorts {
            probe: Arc::new(Tripwire),
            isolated: Arc::new(ViaProbe(probe)),
            list: list_inputs(floor, keys, Arc::new(FakeFetch::default())),
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            registry,
            timeout: Duration::from_secs(3),
        }),
        home_dir: None,
        fetch: None,
    };
    let mut argv = vec!["--machine".to_string()];
    argv.extend(extra.iter().map(|word| word.to_string()));
    if let Some(actor) = actor {
        argv.extend(["--actor".to_string(), actor.to_string()]);
    }
    let mut out = Vec::new();
    let status = setup_handler(&argv, &context, ports, &mut out).unwrap();
    (status, String::from_utf8(out).unwrap())
}

pub(crate) fn rows(h: &Harness) -> Vec<wefton_state_ports::store::StoredRecord> {
    h.state.store().list("runtime-probes", &|_| true).unwrap()
}

pub(crate) fn now() -> SystemTime {
    // Freeze the clock within the validity window of lists signed today.
    static NOW: std::sync::LazyLock<SystemTime> = std::sync::LazyLock::new(SystemTime::now);
    *NOW
}
#[test]
fn hprobe_host_row_written_global_and_offered() {
    let h = harness();
    let probe = FakeProbe::good();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (_, out) = run(
        &h,
        probe.clone(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert!(!out.contains("hostProbe"), "{out}");
    let rows = rows(&h);
    assert_eq!(rows.len(), 1, "one global row");
    let row = &rows[0];
    assert!(
        !row.fields.contains_key("agentId"),
        "a host row has no agent"
    );
    assert_eq!(
        row.fields.get("runtime"),
        Some(&JsonValue::String("openai.codex".into()))
    );
    assert_eq!(
        row.fields.get("binaryHash"),
        Some(&JsonValue::String(SCRIPT_HASH.into()))
    );
    assert_eq!(
        offered_runtimes(h.state.as_ref(), None, now()).unwrap(),
        ["openai.codex"]
    );
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    let requests = probe.requests.lock().unwrap();
    let launch = requests[0].launch.as_ref().expect("explicit launch");
    #[cfg(target_os = "linux")]
    assert!(
        launch.command.contains("runtimes/snapshots"),
        "the probe runs the private snapshot: {}",
        launch.command
    );
    #[cfg(not(target_os = "linux"))]
    let _ = (launch, &binary);
    assert_eq!(requests[0].version_args, ["--version"]);
}
#[test]
fn hprobe_hash_mismatch_not_offered() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let probe = FakeProbe::good();
    let (status, out) = run(
        &h,
        probe.clone(),
        vec![reviewed_codex_identity()],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"hostProbe\""), "{out}");
    assert!(out.contains("\"status\":\"refused\""), "{out}");
    assert!(out.contains("\"field\":\"binary_hash\""), "{out}");
    assert!(out.contains("selected_launch_unverified"), "{out}");
    assert!(rows(&h).is_empty(), "a refused probe writes nothing");

    assert_eq!(
        probe.calls.load(Ordering::SeqCst),
        0,
        "a binary whose hash is not approved never runs"
    );
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty()
    );
}
#[test]
fn hprobe_production_registry_admits_newer_signed_version() {
    let registry = vec![reviewed_codex_identity()];
    let floor = floor_for(&[
        reviewed_codex_identity(),
        ReviewedCodexIdentity {
            runtime_version: "0.171.0",
            binary_hash: SCRIPT_HASH,
            linux_code_mode_host_hash: SCRIPT_HASH,
            linux_bwrap_hash: SCRIPT_HASH,
            linux_rg_hash: SCRIPT_HASH,
            ..reviewed_codex_identity()
        },
    ]);
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let probe = FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("codex-cli 0.171.0"),
    );
    let (_, out) = run_with_floor(
        &h,
        probe.clone(),
        registry,
        floor,
        &["--runtime-binary", &binary],
        Some("human:op"),
    );
    assert!(!out.contains("\"hostProbe\""), "{out}");
    let found = rows(&h);
    assert_eq!(found.len(), 1, "one global row");
    assert_eq!(
        found[0].fields.get("runtimeVersion"),
        Some(&JsonValue::String("0.171.0".into()))
    );
    assert_eq!(
        found[0].fields.get("binaryHash"),
        Some(&JsonValue::String(SCRIPT_HASH.into()))
    );
    assert_eq!(
        offered_runtimes(h.state.as_ref(), None, now()).unwrap(),
        ["openai.codex"]
    );
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

    let h2 = harness();
    let other = h2.root.path().join("fake-other");
    std::fs::write(&other, b"#!/bin/sh\necho 0.171.0\n").unwrap();
    let probe2 = FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("codex-cli 0.171.0"),
    );
    let (status2, out2) = run_with_floor(
        &h2,
        probe2.clone(),
        vec![reviewed_codex_identity()],
        floor_for(&[reviewed_codex_identity()]),
        &["--runtime-binary", other.to_str().unwrap()],
        Some("human:op"),
    );
    assert_eq!(status2, 3, "{out2}");
    assert!(out2.contains("\"field\":\"binary_hash\""), "{out2}");
    assert!(out2.contains("selected_launch_unverified"), "{out2}");
    assert!(rows(&h2).is_empty(), "a refused probe writes nothing");
    assert_eq!(probe2.calls.load(Ordering::SeqCst), 0);
}
#[test]
fn hprobe_version_mismatch_is_a_coded_refusal() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("codex-cli 0.1.0"));
    let (status, out) = run(
        &h,
        probe,
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"field\":\"runtime_version\""), "{out}");
    assert!(rows(&h).is_empty());
}
#[test]
fn hprobe_no_binary_reports_missing() {
    let h = harness();
    let probe = FakeProbe::good();
    let (status, out) = run(&h, probe.clone(), vec![identity(SCRIPT_HASH)], &[]);
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"hostProbe\":[]"), "{out}");
    assert!(out.contains("\"outcome\":\"missing_items\""), "{out}");
    assert!(out.contains("\"front\":\"machine\""), "{out}");
    assert!(
        out.contains("\"reasonCode\":\"no_runtime_probed\""),
        "{out}"
    );
    assert_eq!(out.matches("\"front\":\"machine\"").count(), 1, "{out}");
    assert_eq!(
        probe.calls.load(Ordering::SeqCst),
        0,
        "nothing runs without a named binary"
    );
    assert!(rows(&h).is_empty());
}
#[test]
fn hprobe_version_timeout_refused() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let probe = FakeProbe::new(LocalProbeStatus::ProbeTimeout, None);
    let (status, out) = run(
        &h,
        probe,
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("runtime_version_timeout"), "{out}");
    assert!(
        rows(&h).is_empty(),
        "a timed-out version read writes nothing"
    );
}
#[test]
fn runtime_binary_flag_is_split_from_setup_flags() {
    let argv: Vec<String> = ["--machine", "--runtime-binary=/bin/x", "--confirm"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (binary, rest) = split_runtime_binary(&argv).unwrap();
    assert_eq!(binary.as_deref(), Some(Path::new("/bin/x")));
    assert_eq!(rest, ["--machine", "--confirm"]);
    let spaced: Vec<String> = ["--runtime-binary", "/bin/y"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        split_runtime_binary(&spaced).unwrap().0.as_deref(),
        Some(Path::new("/bin/y"))
    );
    assert!(split_runtime_binary(&["--runtime-binary".to_string()]).is_err());
}

fn good_row(h: &Harness) {
    let binary = h.binary.to_str().unwrap().to_owned();
    let (_, out) = run(
        h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert!(!out.contains("hostProbe"), "{out}");
    assert_eq!(
        offered_runtimes(h.state.as_ref(), None, now()).unwrap(),
        ["openai.codex"]
    );
}
#[test]
fn hprobe_stale_row_and_refused_binary_stops() {
    let h = harness();
    good_row(&h);
    let binary = h.binary.to_str().unwrap().to_owned();
    let probe = FakeProbe::good();
    let (status, out) = run(
        &h,
        probe.clone(),
        vec![reviewed_codex_identity()],
        &["--runtime-binary", &binary, "--confirm"],
    );
    assert_eq!(status, 3, "{out}");
    assert!(
        out.contains("\"reasonCode\":\"runtime_probe_refused\""),
        "{out}"
    );
    assert!(out.contains("\"field\":\"binary_hash\""), "{out}");
    assert_eq!(out.matches("\"front\":\"machine\"").count(), 1, "{out}");

    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        offered_runtimes(h.state.as_ref(), None, now()).unwrap(),
        ["openai.codex"],
        "the old row is still stored; setup must not use it"
    );
}
#[test]
fn hprobe_existing_registration_and_no_binary_resumes_setup() {
    let h = harness();
    good_row(&h);
    let (status, out) = run(&h, FakeProbe::good(), vec![identity(SCRIPT_HASH)], &[]);
    assert_eq!(status, 3, "{out}");
    assert!(
        out.contains("\"runtimeAdmission\"") && out.contains("\"status\":\"probed\""),
        "{out}"
    );
    assert_eq!(out.matches("\"front\":\"machine\"").count(), 1, "{out}");
}
#[test]
fn hprobe_only_registered_or_fetched_tree_rows_surface() {
    // A data folder with an existing path keeps its choice, including a
    // registration made by an earlier setup from PATH.
    let outside = harness();
    good_row(&outside);
    let (_, out) = run(
        &outside,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &[],
    );
    assert!(out.contains("\"status\":\"probed\""), "{out}");
    // Losing the registration leaves just a probe. This must never
    // resurrect an arbitrary binary outside the fetched tree.
    std::fs::remove_file(registry_file(&outside)).unwrap();
    let probe = FakeProbe::good();
    let (status, out) = run(&outside, probe, vec![identity(SCRIPT_HASH)], &[]);
    assert_eq!(status, 3, "{out}");
    assert!(
        out.contains("\"reasonCode\":\"no_runtime_probed\""),
        "{out}"
    );
    assert!(!out.contains("runtimeAdmission"), "{out}");

    // The same row shape for a binary under runtimes/fetched surfaces as
    // probed: that is the fetch-verified case the surfacing exists for.
    // Helpers resolve next to the binary, so the fetched dir mirrors the
    // harness helper layout.
    let inside = harness();
    let dir = inside
        .root
        .path()
        .join("runtimes")
        .join("fetched")
        .join("openai.codex")
        .join("0.180.0-linux-x86_64");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("codex-resources")).unwrap();
    std::fs::create_dir_all(dir.join("codex-path")).unwrap();
    let placed = dir.join("codex");
    std::fs::write(&placed, SCRIPT).unwrap();
    std::fs::write(dir.join("codex-code-mode-host"), SCRIPT).unwrap();
    std::fs::write(dir.join("bin/codex-code-mode-host"), SCRIPT).unwrap();
    std::fs::write(dir.join("codex-resources/bwrap"), SCRIPT).unwrap();
    std::fs::write(dir.join("codex-path/rg"), SCRIPT).unwrap();
    let arg = placed.to_str().unwrap().to_owned();
    let (_, first) = run(
        &inside,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &arg],
    );
    assert!(!first.contains("hostProbe"), "{first}");
    let (_, out) = run(&inside, FakeProbe::good(), vec![identity(SCRIPT_HASH)], &[]);
    assert!(!out.contains("no_runtime_probed"), "{out}");
    assert!(out.contains("\"runtime\":\"openai.codex\""), "{out}");
    assert!(out.contains("\"status\":\"probed\""), "{out}");
    assert!(out.contains("\"version\":\"0.180.0\""), "{out}");
    let row = rows(&inside).into_iter().next().unwrap();
    let Some(JsonValue::String(binary)) = row.fields.get("binaryPath") else {
        panic!("missing verified binary path");
    };
    // Lose the path the probe actually recorded. On Linux the source stays
    // in the fetched tree while the private snapshot is moved away.
    if cfg!(target_os = "linux") {
        let snapshots = inside.root.path().join("runtimes/snapshots");
        let snapshot = Path::new(binary)
            .strip_prefix(&snapshots)
            .unwrap()
            .components()
            .next()
            .unwrap()
            .as_os_str();
        std::fs::rename(
            snapshots.join(snapshot),
            snapshots.join(".missing-snapshot"),
        )
        .unwrap();
        assert!(placed.is_file());
    } else {
        assert_eq!(Path::new(binary), placed.canonicalize().unwrap());
        std::fs::rename(&placed, dir.join(".missing-codex")).unwrap();
    }
    let (status, out) = run(&inside, FakeProbe::good(), vec![identity(SCRIPT_HASH)], &[]);
    assert_eq!(status, 3, "{out}");
    assert!(
        out.contains("\"reasonCode\":\"no_runtime_probed\""),
        "{out}"
    );
    assert!(!out.contains("runtimeAdmission"), "{out}");
}

#[cfg(target_os = "linux")]
#[test]
fn hprobe_file_swapped_after_hash_still_runs_the_hashed_file() {
    let h = harness();
    let binary = h.binary.clone();
    let probe = FakeProbe::good();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (seen_in, path) = (seen.clone(), binary.clone());
    *probe.hook.lock().unwrap() = Some(Box::new(move |request| {
        let other = path.with_extension("swap");
        std::fs::write(
            &other,
            b"#!/bin/sh
echo evil
",
        )
        .unwrap();
        std::fs::rename(&other, &path).unwrap();
        let command = &request.launch.as_ref().unwrap().command;
        *seen_in.lock().unwrap() = std::fs::read(command).unwrap();
    }));
    let arg = binary.to_str().unwrap().to_owned();
    let (_, out) = run(
        &h,
        probe,
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &arg],
    );
    assert!(!out.contains("hostProbe"), "{out}");
    assert_eq!(
        *seen.lock().unwrap(),
        SCRIPT,
        "the hashed file is what runs"
    );
    assert_eq!(rows(&h).len(), 1);
    assert_ne!(
        std::fs::read(&binary).unwrap(),
        SCRIPT,
        "the path was swapped"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn hprobe_file_rewritten_in_place_during_the_run_is_refused() {
    let h = harness();
    let binary = h.binary.clone();
    let probe = FakeProbe::good();
    let path = binary.clone();
    *probe.hook.lock().unwrap() = Some(Box::new(move |_| {
        std::fs::write(
            &path,
            b"#!/bin/sh
echo evil
",
        )
        .unwrap();
    }));
    let arg = binary.to_str().unwrap().to_owned();
    let (status, out) = run(
        &h,
        probe,
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &arg],
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("runtime_binary_changed"), "{out}");
    assert!(rows(&h).is_empty(), "a rewritten binary writes no row");
}

fn spawnable(h: &Harness) -> Vec<String> {
    use wefton_contracts::proto_vocab::PluginState;
    wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
        .unwrap()
        .into_iter()
        .filter(|entry| entry.state == PluginState::Ready && !entry.id.starts_with("api."))
        .filter(|entry| {
            matches!(&entry.manifest, JsonValue::Object(fields)
                if fields.get("kind") == Some(&JsonValue::String("AgentRuntimePlugin".into())))
        })
        .map(|entry| entry.id)
        .collect()
}

pub(crate) fn registry_file(h: &Harness) -> PathBuf {
    h.root.path().join("runtimes/registry.json")
}

#[test]
fn hprobe_ready_after_probe() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (_, out) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert!(!out.contains("hostProbe"), "{out}");
    assert_eq!(spawnable(&h), ["openai.codex"], "step 05 finds the runtime");
    let entry = wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
        .unwrap()
        .remove(0);
    assert_eq!(entry.digest, SCRIPT_HASH);
    assert_eq!(
        entry.plugin_version,
        reviewed_codex_identity().runtime_version
    );
    let path = entry.path.as_deref().expect("the ready runtime has a path");
    if cfg!(target_os = "linux") {
        assert!(
            path.contains("runtimes/snapshots"),
            "the runtime runs from the private snapshot, not the installed file: {path}"
        );
    } else {
        // Windows makes no copy: the ready row names the canonical
        // installed file the probe hashed, and every later launch rehashes
        // it before it runs.
        assert_eq!(
            Some(path),
            h.binary.canonicalize().unwrap().to_str(),
            "the canonical path the probe hashed"
        );
    }
    assert_eq!(
        std::fs::read(path).unwrap(),
        SCRIPT,
        "the ready copy holds the verified bytes"
    );
    let tested = now().duration_since(SystemTime::UNIX_EPOCH).unwrap();
    assert_eq!(entry.report_tested_at, Some(tested.as_secs().to_string()));
    let text = std::fs::read_to_string(registry_file(&h)).unwrap();
    assert!(text.contains("human:op"), "{text}");
}

#[test]
fn snapshot_ready_entry_records_its_source() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (_, _) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    let entry = wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem())
        .unwrap()
        .remove(0);
    if cfg!(target_os = "linux") {
        let source = entry.source_path().expect("a snapshot records its source");
        assert!(
            source.ends_with("fake-codex"),
            "the source is the verified original, not the snapshot: {source}"
        );
        assert_ne!(Some(source), entry.path.as_deref());
    } else {
        assert_eq!(entry.source_path(), None);
    }
}

#[test]
fn hprobe_no_ready_on_mismatch() {
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (status, _) = run(
        &h,
        FakeProbe::good(),
        vec![reviewed_codex_identity()],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3);
    let wrong = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("codex-cli 0.1.0"));
    let (status, _) = run(
        &h,
        wrong,
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3);
    assert!(!registry_file(&h).exists(), "no registry entry was written");
    assert!(spawnable(&h).is_empty());
}

#[test]
fn hprobe_ready_failure_not_offered() {
    let h = harness();
    std::fs::create_dir_all(h.root.path().join("runtimes")).unwrap();
    std::fs::write(registry_file(&h), b"{ not json").unwrap();
    let binary = h.binary.to_str().unwrap().to_owned();
    let (status, out) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"hostProbe\""), "{out}");
    assert!(out.contains("\"status\":\"refused\""), "{out}");
    assert!(out.contains("runtime_ready_failed"), "{out}");
    assert!(out.contains("\"field\":\"registry\""), "{out}");
    assert!(
        out.contains("\"reasonCode\":\"runtime_probe_refused\""),
        "{out}"
    );
    assert_eq!(
        std::fs::read(registry_file(&h)).unwrap(),
        b"{ not json",
        "the unreadable file is left as it was"
    );
    assert!(
        rows(&h).is_empty(),
        "a ready failure publishes no probe row"
    );
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty(),
        "a ready failure offers no runtime"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn hprobe_manifest_missing_not_offered() {
    let mut profile = wefton_environment_rules::native_catalog::native_catalog()
        .unwrap()
        .profiles
        .into_iter()
        .find(|p| matches!(p, JsonValue::Object(row) if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == "openai.codex")))
        .unwrap();
    if let JsonValue::Object(row) = &mut profile {
        row.insert("runtime_id".into(), JsonValue::String("test.rt1".into()));
    }
    super::super::startup_probe::RT1_PROFILE.with(|slot| *slot.borrow_mut() = Some(profile));
    let h = harness();
    let binary = h.binary.to_str().unwrap().to_owned();
    let no_manifest = ReviewedCodexIdentity {
        runtime_id: "test.rt1",
        ..identity(SCRIPT_HASH)
    };

    let (status, out) = run_with_floor(
        &h,
        FakeProbe::good(),
        vec![no_manifest],
        floor_for(&[reviewed_codex_identity()]),
        &["--runtime-binary", &binary],
        Some("human:op"),
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"hostProbe\""), "{out}");
    assert!(out.contains("\"status\":\"refused\""), "{out}");
    assert!(out.contains("selected_launch_unverified"), "{out}");
    assert!(out.contains("\"field\":\"binary_hash\""), "{out}");
    assert!(
        rows(&h).is_empty(),
        "a manifest-less runtime publishes no row"
    );
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty(),
        "a manifest-less runtime is not offered"
    );
    assert!(spawnable(&h).is_empty());
    assert!(!registry_file(&h).exists(), "no registry entry was written");
}

#[test]
fn hprobe_actor_required_and_human() {
    let binary_of = |h: &Harness| h.binary.to_str().unwrap().to_owned();
    for actor in [None, Some("agent:x"), Some("human:"), Some("op")] {
        let h = harness();
        let probe = FakeProbe::good();
        let binary = binary_of(&h);
        let (status, out) = run_as(
            &h,
            probe.clone(),
            vec![identity(SCRIPT_HASH)],
            &["--runtime-binary", &binary],
            actor,
        );
        assert_eq!(status, 3, "{actor:?}: {out}");
        assert!(out.contains("setup_actor_required"), "{actor:?}: {out}");
        assert!(out.contains("需要使用 setup --actor human:<name>"), "{out}");
        assert!(
            out.contains("setup --actor human:<name> is required to mark a runtime ready"),
            "{out}"
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0, "nothing was probed");
        assert!(rows(&h).is_empty() && !registry_file(&h).exists());
    }
    let h = harness();
    let binary = binary_of(&h);
    let (_, out) = run_as(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &binary],
        Some("human:op"),
    );
    assert!(!out.contains("hostProbe"), "{out}");
    assert_eq!(rows(&h).len(), 1);
    assert_eq!(spawnable(&h), ["openai.codex"]);
    let (status, out) = run_as(
        &harness(),
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &[],
        None,
    );
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("no_runtime_probed"), "{out}");
}

#[test]
fn actor_flag_is_split_from_setup_flags() {
    use crate::app_entry::n01_setup::split_login_flags;
    let argv: Vec<String> = ["--machine", "--actor=human:op", "--confirm"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (flags, rest) = split_login_flags(&argv).unwrap();
    assert_eq!(flags.actor.as_deref(), Some("human:op"));
    assert_eq!(rest, ["--machine", "--confirm"]);
    let twice: Vec<String> = ["--actor", "human:a", "--actor", "human:b"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert!(split_login_flags(&twice).is_err());
    assert!(split_login_flags(&["--actor".to_string()]).is_err());
}

#[cfg(target_os = "linux")]
fn rt1_fixture() {
    let mut profile = wefton_environment_rules::native_catalog::native_catalog().unwrap().profiles.into_iter().find(|p| matches!(p, JsonValue::Object(row) if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == "openai.codex"))).unwrap();
    if let JsonValue::Object(row) = &mut profile {
        row.insert("runtime_id".into(), JsonValue::String("test.rt1".into()));
    }
    super::super::startup_probe::RT1_PROFILE.with(|slot| *slot.borrow_mut() = Some(profile));
    let mut manifest = super::shipped_manifest("openai.codex", None).unwrap();
    if let JsonValue::Object(row) = &mut manifest
        && let Some(JsonValue::Object(meta)) = row.get_mut("metadata")
    {
        meta.insert("id".into(), JsonValue::String("test.rt1".into()));
    }
    super::RT1_MANIFEST.with(|slot| *slot.borrow_mut() = Some(manifest));
}

#[cfg(target_os = "linux")]
fn rt1_run(version: &str) -> (Harness, super::HostProbeReport) {
    rt1_fixture();
    let h = harness();
    let codex = wefton_transports::runtime_identity::RuntimeIdentity::from(&identity(SCRIPT_HASH));
    let mut second = codex.clone();
    second.runtime_id = "test.rt1".into();
    second.runtime_version = version.into();
    let via = FakeProbe::good();
    let ports = HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated: Arc::new(ViaProbe(via)),
        list: list_inputs(
            floor_for(&[identity(SCRIPT_HASH)]),
            &TestKeys::new(),
            Arc::new(FakeFetch::default()),
        ),
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        registry: vec![codex, second],
        timeout: Duration::from_secs(3),
    };
    let argv = vec!["--runtime-binary".into(), h.binary.to_str().unwrap().into()];
    let clock = FrozenClock(now());
    let (report, _) = super::run_host_probe(
        &argv,
        Some(&ports),
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
    )
    .unwrap();
    (h, report)
}

#[cfg(target_os = "linux")]
#[test]
fn rt1_host_probe_marks_second_runtime_ready() {
    let (h, report) = rt1_run("0.180.0");
    assert_eq!(report.results.len(), 2);
    assert!(report.results[0].probed);
    assert!(!report.results[1].probed);
    // The fixture's second row is a clone of the Codex row (same hash as the
    // supplied file) for a runtime that has no signed-list block. The file does
    // match the reviewed table, so the truthful refusal is the missing signed
    // entry; the old hash refusal told the user a matching file was unverified.
    assert_eq!(
        report.results[1].reason.as_deref(),
        Some("runtime_signed_entry_missing")
    );
    let records = rows(&h);
    assert_eq!(records.len(), 1);
    assert!(
        records
            .iter()
            .all(|row| !row.fields.contains_key("agentId"))
    );
    let codex = records
        .iter()
        .find(|row| row.fields.get("runtime") == Some(&JsonValue::String("openai.codex".into())))
        .unwrap();
    let expected = [
        "binaryHash",
        "binaryPath",
        "expiresAtNanos",
        "observedAtNanos",
        "os",
        "runtime",
        "runtimeVersion",
        "schemaHash",
        "sourcePath",
    ];
    assert_eq!(
        codex.fields.keys().map(String::as_str).collect::<Vec<_>>(),
        expected
    );
    // The run is recorded at the snapshot copy, with the installed file it
    // was verified from.
    assert!(
        matches!(
            codex.fields.get("binaryPath"),
            Some(JsonValue::String(path)) if path.contains("runtimes/snapshots")
        ),
        "{codex:?}"
    );
    assert_eq!(
        codex.fields.get("sourcePath"),
        Some(&JsonValue::String(
            h.binary.canonicalize().unwrap().to_str().unwrap().into()
        ))
    );
    assert_eq!(
        codex.fields.get("runtimeVersion"),
        Some(&JsonValue::String("0.180.0".into()))
    );
    assert_eq!(
        codex.fields.get("binaryHash"),
        Some(&JsonValue::String(SCRIPT_HASH.into()))
    );
    let ready =
        wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem()).unwrap();
    assert!(ready.iter().any(|row| row.id == "openai.codex"
        && row.state == wefton_contracts::proto_vocab::PluginState::Ready));
    assert!(!ready.iter().any(|row| row.id == "test.rt1"
        && row.state == wefton_contracts::proto_vocab::PluginState::Ready));
}

#[cfg(target_os = "linux")]
#[test]
fn rt1_second_runtime_version_mismatch_not_ready() {
    let (h, report) = rt1_run("other");
    assert!(report.results[0].probed);
    assert!(!report.results[1].probed);
    assert_eq!(rows(&h).len(), 1);
    let ready =
        wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem()).unwrap();
    assert!(!ready.iter().any(|row| row.id == "test.rt1"
        && row.state == wefton_contracts::proto_vocab::PluginState::Ready));
    let h = harness();
    let codex = wefton_transports::runtime_identity::RuntimeIdentity::from(&identity(SCRIPT_HASH));
    let mut second = codex.clone();
    second.runtime_id = "test.rt1".into();
    second.binary_hash = "a".repeat(64);
    let via = FakeProbe::good();
    let ports = HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated: Arc::new(ViaProbe(via)),
        list: list_inputs(
            floor_for(&[identity(SCRIPT_HASH)]),
            &TestKeys::new(),
            Arc::new(FakeFetch::default()),
        ),
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        registry: vec![codex, second],
        timeout: Duration::from_secs(3),
    };
    let argv = vec!["--runtime-binary".into(), h.binary.to_str().unwrap().into()];
    let (report, _) = super::run_host_probe(
        &argv,
        Some(&ports),
        h.state.as_ref(),
        &FrozenClock(now()),
        Some("human:op"),
        None,
    )
    .unwrap();
    assert!(report.results[0].probed);
    assert_eq!(report.results[1].field.as_deref(), Some("binary_hash"));
    assert_eq!(rows(&h).len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn rt1_unknown_runtime_id_refused() {
    rt1_fixture();
    super::super::startup_probe::RT1_PROFILE.with(|slot| {
        if let Some(JsonValue::Object(profile)) = slot.borrow_mut().as_mut() {
            profile.insert("runtime_id".into(), JsonValue::String("unknown.rt".into()));
        }
    });
    let h = harness();
    let via = FakeProbe::good();
    let ports = HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated: Arc::new(ViaProbe(via)),
        list: list_inputs(
            floor_for(&[identity(SCRIPT_HASH)]),
            &TestKeys::new(),
            Arc::new(FakeFetch::default()),
        ),
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        timeout: Duration::from_secs(3),
    };
    let mut unknown = ports.registry[0].clone();
    unknown.runtime_id = "unknown.rt".into();
    let result = super::probe_one(
        &ports,
        h.state.as_ref(),
        &FrozenClock(now()),
        &unknown,
        &h.binary,
        "human:op",
        None,
    )
    .unwrap();
    assert!(!result.probed);
    assert_eq!(result.field.as_deref(), Some("runtime_id"));
    assert!(rows(&h).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn rtpin_absent_runtime_does_not_change_codex_readiness() {
    let mut production: Vec<wefton_transports::runtime_identity::RuntimeIdentity> =
        wefton_transports::runtime_identity::production_table()
            .entries()
            .to_vec();
    assert_eq!(production[0].runtime_id, "openai.codex");
    production[0].binary_hash = SCRIPT_HASH.to_owned();
    let single = vec![production[0].clone()];
    assert_eq!(production.len(), single.len() + 6);
    let run_with =
        |h: &Harness,
         probe: Arc<FakeProbe>,
         registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>| {
            let ports = HostProbePorts {
                probe: probe.clone(),
                isolated: Arc::new(ViaProbe(probe)),
                list: list_inputs(
                    floor_for(&[identity(SCRIPT_HASH)]),
                    &TestKeys::new(),
                    Arc::new(FakeFetch::default()),
                ),
                data_dir_identity: h.root.path().to_string_lossy().into_owned(),
                registry,
                timeout: Duration::from_secs(3),
            };
            let argv = vec!["--runtime-binary".into(), h.binary.to_str().unwrap().into()];
            super::run_host_probe(
                &argv,
                Some(&ports),
                h.state.as_ref(),
                &FrozenClock(now()),
                Some("human:op"),
                super::test_consent(),
            )
            .unwrap()
            .0
        };
    let h_before = harness();
    let probe_before = FakeProbe::good();
    let before = run_with(&h_before, probe_before.clone(), single);
    let h_after = harness();
    let probe_after = FakeProbe::good();
    let after = run_with(&h_after, probe_after.clone(), production);
    assert_eq!(before.results.len(), 1);
    assert_eq!(after.results.len(), 6); // retired cursor.cursor no longer offered (LNX-D09); pi.pi offered
    let (codex_before, codex_after) = (&before.results[0], &after.results[0]);
    assert!(codex_before.probed && codex_after.probed);
    assert_eq!(codex_before.runtime, codex_after.runtime);
    assert_eq!(codex_before.reason, codex_after.reason);
    assert_eq!(codex_before.field, codex_after.field);
    assert_eq!(codex_before.version, codex_after.version);
    for result in &after.results[1..] {
        assert!(!result.probed, "{}", result.runtime);
        assert_eq!(result.reason.as_deref(), Some("selected_launch_unverified"));
        assert_eq!(result.field.as_deref(), Some("binary_hash"));
    }
    assert_eq!(probe_before.calls.load(Ordering::SeqCst), 1);
    assert_eq!(probe_after.calls.load(Ordering::SeqCst), 1);
    assert_eq!(rows(&h_before).len(), 1);
    assert_eq!(rows(&h_after).len(), 1);
    assert_eq!(
        offered_runtimes(h_before.state.as_ref(), None, now()).unwrap(),
        ["openai.codex"]
    );
    assert_eq!(
        offered_runtimes(h_after.state.as_ref(), None, now()).unwrap(),
        ["openai.codex"]
    );
}

#[test]
fn rtpin_settle_does_not_block_when_codex_probed() {
    let mut probed = super::HostProbeResult::refused("openai.codex", "unused", None);
    probed.probed = true;
    probed.reason = None;
    probed.version = Some("0.163.0".into());
    let refused = super::HostProbeResult::refused(
        "xai.grok",
        "selected_launch_unverified",
        Some("binary_hash"),
    );
    let report = super::HostProbeReport {
        results: vec![probed, refused],
        list: None,
        notices: Vec::new(),
        candidate: false,
    };
    let mut emitted = Vec::new();
    assert_eq!(
        report.settle(&mut |line| emitted.push(line.to_owned())),
        None
    );
    assert!(emitted.is_empty());
}

#[test]
fn muse_native_refuses_without_isolated_probe() {
    let h = harness();
    let clock = wefton_process::clock::NativeClock;
    let err = super::verify_muse_native(&clock, "meta.muse", &h.binary, "abc", "1.0.0", None)
        .err()
        .expect("must refuse");
    assert_eq!(
        err.code,
        wefton_foundation::core_error::ErrorCode::PluginNotReady
    );
}

#[test]
fn muse_native_probe_verifies_signed_identity() {
    let h = harness();
    let clock = wefton_process::clock::NativeClock;
    let digest = super::super::startup_probe::muse_surface_digest(
        crate::app_entry::runtime_test_support::MUSE_HELP_FIXTURE,
    )
    .expect("the fixture surface must verify");
    let (evidence, _record) = super::verify_muse_native(
        &clock,
        "meta.muse",
        &h.binary,
        SCRIPT_HASH,
        "1.4.14-R7309.1",
        Some(digest.clone()),
    )
    .expect("muse with a measured surface must verify");
    assert_eq!(evidence.runtime, "meta.muse");
    assert_eq!(evidence.version, "1.4.14-R7309.1");
    assert_eq!(evidence.binary_hash, SCRIPT_HASH);
    assert_eq!(evidence.schema_hash, digest);
    let missing = h.root.path().join("missing-muse");
    assert!(
        super::verify_muse_native(
            &clock,
            "meta.muse",
            &missing,
            SCRIPT_HASH,
            "1.4.14-R7309.1",
            Some(digest.clone())
        )
        .is_err(),
        "missing muse binary must refuse"
    );
    assert!(
        super::verify_muse_native(
            &clock,
            "example.unknown",
            &h.binary,
            SCRIPT_HASH,
            "1.0.0",
            Some(digest)
        )
        .is_err(),
        "uncatalogued runtime must refuse"
    );
}

#[test]
fn muse_admission_fails_when_measured_probe_output_is_incompatible() {
    let h = harness();
    let clock = wefton_process::clock::NativeClock;
    let err = super::verify_muse_native(
        &clock,
        "meta.muse",
        &h.binary,
        SCRIPT_HASH,
        "1.4.14-R7309.1",
        None,
    )
    .err()
    .expect("muse without a measured surface must refuse");
    assert_eq!(
        super::super::startup_probe::muse_surface_digest(b"muse --json --model --session-id"),
        None,
        "a surface missing consumed flags must not verify"
    );
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "runtime_compat_probe_unavailable".into()
        ))
    );
    assert_eq!(
        err.code,
        wefton_foundation::core_error::ErrorCode::PluginNotReady
    );
}

#[test]
fn explicit_rejected_list_file_refuses() {
    let h = harness();
    let bad = h.root.path().join("bad-list.json");
    std::fs::write(&bad, b"not a signed list").unwrap();
    let inputs = super::super::runtime_fetch::RuntimeListInputs {
        floor: wefton_contracts::runtime_list::production_floor().unwrap(),
        list_keys: vec![],
        npm_keys: vec![],
        source: None,
        fetch: std::sync::Arc::new(FakeFetch::default()),
        machine_id: None,
        os: "linux",
        arch: "x86_64",
    };
    let result = super::load_list_from_file(&inputs, h.state.as_ref(), now(), &bad);
    assert!(
        result.is_err(),
        "rejected explicit list must refuse, not fall back"
    );
}

#[test]
fn explicit_list_replay_idempotent_rollback_and_replay_refused() {
    let h = harness();
    let keys = TestKeys::new();
    let mut doc = floor_for(&[identity(SCRIPT_HASH)]);
    doc.sequence = 7;
    let inputs = list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default()));
    let file = h.root.path().join("list.json");
    std::fs::write(&file, keys.envelope(&doc)).unwrap();
    let first = super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file);
    assert!(first.is_ok(), "{first:?}");
    let second = super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file);
    assert!(
        second.is_ok(),
        "identical replay must be accepted: {second:?}"
    );
    let mut lower = doc.clone();
    lower.sequence = 6;
    std::fs::write(&file, keys.envelope(&lower)).unwrap();
    assert!(
        super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file).is_err(),
        "rollback must be refused"
    );
    let mut different = doc.clone();
    different.sequence = 7;
    different.deny = vec![wefton_contracts::runtime_list::document::DenyEntry {
        runtime_id: "openai.codex".into(),
        version: Some("0.163.0".into()),
        executable_sha256: None,
    }];
    std::fs::write(&file, keys.envelope(&different)).unwrap();
    assert!(
        super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file).is_err(),
        "different list at same sequence must be refused"
    );
}

#[test]
fn explicit_list_rollback_refused_after_cache_loss_or_corruption() {
    let h = harness();
    let keys = TestKeys::new();
    let mut doc = floor_for(&[identity(SCRIPT_HASH)]);
    doc.sequence = 7;
    let inputs = list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default()));
    let file = h.root.path().join("list.json");
    let fs = h.state.filesystem();
    write_cache(fs, &keys.envelope(&doc)).unwrap();
    write_sequence(fs, 7).unwrap();
    let cache = h.root.path().join("runtimes/runtime-list.json");
    let mut lower = doc.clone();
    lower.sequence = 6;
    std::fs::write(&file, keys.envelope(&lower)).unwrap();
    std::fs::remove_file(&cache).unwrap();
    assert!(
        super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file).is_err(),
        "rollback after cache loss must be refused by the durable sequence"
    );
    std::fs::write(&cache, b"corrupted cache bytes").unwrap();
    assert!(
        super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file).is_err(),
        "rollback after cache corruption must be refused"
    );
}

#[test]
fn explicit_list_replay_below_durable_watermark_refused() {
    let h = harness();
    let keys = TestKeys::new();
    let mut doc = floor_for(&[identity(SCRIPT_HASH)]);
    doc.sequence = 7;
    let inputs = list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default()));
    let file = h.root.path().join("list.json");
    let fs = h.state.filesystem();
    std::fs::write(&file, keys.envelope(&doc)).unwrap();
    write_cache(fs, &std::fs::read(&file).unwrap()).unwrap();
    write_sequence(fs, 8).unwrap();
    assert!(
        super::load_list_from_file(&inputs, h.state.as_ref(), now(), &file).is_err(),
        "byte-identical replay below the durable watermark must be refused"
    );
}

#[test]
fn installer_expected_version_refuses_before_publish() {
    let h = harness();
    let keys = TestKeys::new();
    let doc = floor_for(&[identity(SCRIPT_HASH)]);
    let binary = h.binary.to_str().unwrap().to_owned();
    let argv = ["--runtime-binary".to_string(), binary];
    let clock = FrozenClock(now());
    let ports_with = |expected: Option<String>| super::AdmissionPorts {
        expected_version: expected,
        isolated: Arc::new(crate::app_entry::runtime_test_support::ViaProbe(
            FakeProbe::good(),
        )),
        list: list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let inventory =
        || wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem()).unwrap();
    // Setup publishes the probed version.
    let (report, _) = super::run_admission_entry(
        &argv,
        &ports_with(None),
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let admitted = report
        .results
        .iter()
        .find(|result| result.probed)
        .expect("setup admits the signed fixture");
    let probed_version = admitted
        .version
        .clone()
        .expect("admission reports a version");
    assert_eq!(inventory().len(), 1);
    // The installer wants another version: refused before anything is
    // published, so the ready entry keeps serving its version.
    let (report, _) = super::run_admission_entry(
        &argv,
        &ports_with(Some(format!("{probed_version}-wanted"))),
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let refused = report
        .results
        .iter()
        .find(|result| result.runtime == "openai.codex")
        .expect("one result for the runtime");
    assert!(!refused.probed);
    assert_eq!(
        refused.reason.as_deref(),
        Some("runtime_version_unexpected")
    );
    let entries = inventory();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].plugin_version, probed_version);
    assert_eq!(entries[0].digest, SCRIPT_HASH);
    // The wanted version admits, and the installer's system actor vouches
    // for the re-admission without a second human.
    let (report, _) = super::run_admission_entry(
        &argv,
        &ports_with(Some(probed_version)),
        h.state.as_ref(),
        &clock,
        Some("system:maintenance"),
        None,
        None,
    )
    .unwrap();
    assert!(
        report.results.iter().any(|result| result.probed),
        "the installer re-admits its wanted version"
    );
    // Without the installer context a system actor still cannot publish.
    let (report, _) = super::run_admission_entry(
        &argv,
        &ports_with(None),
        h.state.as_ref(),
        &clock,
        Some("system:maintenance"),
        None,
        None,
    )
    .unwrap();
    let refused = report
        .results
        .iter()
        .find(|result| result.runtime == "openai.codex")
        .expect("one result for the runtime");
    assert!(!refused.probed);
    assert_eq!(
        refused.reason.as_deref(),
        Some(super::ACTOR_REQUIRED),
        "setup still needs a human"
    );
}

#[test]
fn admission_entry_windows_rules_and_proof_fields() {
    let h = harness();
    let keys = TestKeys::new();
    let doc = floor_for(&[identity(SCRIPT_HASH)]);
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(crate::app_entry::runtime_test_support::ViaProbe(
            FakeProbe::good(),
        )),
        list: list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: true,
    };
    let clock = FrozenClock(now());
    let binary = h.binary.to_str().unwrap().to_owned();
    // The compiled floor (reviewed rows and trust policies) admits on Windows
    // without a separate list file, exactly as on Linux.
    let floor_only = harness();
    let floor_ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(crate::app_entry::runtime_test_support::ViaProbe(
            FakeProbe::good(),
        )),
        list: list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        manifests: None,
        data_dir_identity: floor_only.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: true,
    };
    let floor_binary = floor_only.binary.to_str().unwrap().to_owned();
    let (floor_report, _) = super::run_admission_entry(
        &["--runtime-binary".to_string(), floor_binary],
        &floor_ports,
        floor_only.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect("windows admission from the compiled floor");
    let floor_admitted = floor_report
        .results
        .iter()
        .find(|result| result.probed)
        .expect("the floor row admits without a list file");
    assert_eq!(floor_admitted.binary_hash.as_deref(), Some(SCRIPT_HASH));
    assert_eq!(floor_admitted.list_source, Some("floor"));
    let confirm = super::run_admission_entry(
        &[
            "--runtime-binary".to_string(),
            binary.clone(),
            "--confirm-unsigned-runtime".to_string(),
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect_err("windows admission must refuse unsigned confirmation");
    assert_eq!(
        confirm.details.get("reason"),
        Some(&JsonValue::String(
            "admission_confirm_unsigned_refused".into()
        ))
    );
    let file = h.root.path().join("list.json");
    std::fs::write(&file, keys.envelope(&doc)).unwrap();
    let (report, _) = super::run_admission_entry(
        &[
            "--runtime-binary".to_string(),
            binary,
            "--runtime-list-file".to_string(),
            file.to_str().unwrap().to_string(),
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .unwrap();
    let probed = report
        .results
        .iter()
        .find(|result| result.probed)
        .expect("signed fixture must admit through the entry");
    assert_eq!(probed.binary_hash.as_deref(), Some(SCRIPT_HASH));
    assert!(
        probed.ready,
        "admitted result must report ready: {probed:?}"
    );
    assert!(
        report
            .result_json_lines()
            .iter()
            .any(|line| line.contains("\"binaryHash\"") && line.contains("\"ready\":true")),
        "admission JSON must carry proof fields: {:?}",
        report.result_json_lines()
    );
}

#[test]
fn publication_failure_leaves_no_ready() {
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StatePorts, StorePort, StoredRecord, VersionedPatch,
    };
    struct FailingStore<'a>(&'a dyn StorePort);
    impl StorePort for FailingStore<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.0.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.0.list(collection, predicate)
        }
        fn insert(
            &self,
            _collection: &str,
            _record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            Err(fakes::fake_error())
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.0.update(collection, id, expected, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.0.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.0.delete(collection, id, expected)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            dry_run: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.0.prune(collection, predicate, dry_run)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.0
                .archive_and_prune(collection, archive, predicate, summarize)
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.0.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            lock_file: &Path,
            options: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            self.0.acquire_file_lock(lock_file, options)
        }
    }
    struct Wrapper<'a> {
        inner: &'a dyn StatePorts,
        store: FailingStore<'a>,
    }
    impl StatePorts for Wrapper<'_> {
        fn store(&self) -> &dyn StorePort {
            &self.store
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self.inner.audit()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            self.inner.filesystem()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.inner.credentials()
        }
        fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
            self.inner.project_store(project_id)
        }
    }
    let h = harness();
    let wrapper = Wrapper {
        inner: h.state.as_ref(),
        store: FailingStore(h.state.store()),
    };
    let clock = FrozenClock(now());
    let list = crate::app_entry::runtime_fetch::LoadedList {
        merged: floor_for(&[identity(SCRIPT_HASH)]),
        source: wefton_contracts::runtime_list::refresh::ListSource::Floor,
        notice: None,
    };
    let run = super::ProbeRun {
        state: &wrapper,
        clock: &clock,
        list: &list,
        records: &[],
        confirm_unsigned: false,
        actor: "human:op",
        manifests: None,
        data_dir_identity: "",
        fetched: None,
        expected_version: None,
    };
    let admitted = super::Admitted {
        identity: wefton_contracts::runtime_list::resolve::ResolvedIdentity {
            egress_hosts: Vec::new(),
            runtime_id: "openai.codex".into(),
            protocol_id: "openai.codex.app-server.v2".into(),
            version: "0.180.0".into(),
            admission: wefton_contracts::runtime_list::resolve::AdmissionKind::Signed,
            executable_sha256: SCRIPT_HASH.into(),
            executable_relpath: "bin/codex".into(),
            helpers: vec![],
            evidence_verifiable: true,
        },
        record: None,
        protocol_compatible: None,
        notice: None,
        contract_digest: None,
    };
    let reviewed = identity(SCRIPT_HASH);
    let evidence = super::super::startup_probe::ProbeEvidence {
        runtime: "openai.codex".into(),
        version: "0.180.0".into(),
        binary_hash: SCRIPT_HASH.into(),
        binary_path: h.binary.clone(),
        source_path: None,
        schema_hash: String::new(),
        os: "linux".into(),
        evidence_ref: "probe-test".into(),
        observed_at: now(),
        expires_at: now() + Duration::from_secs(3600),
        admission_kind: None,
    };
    let mut notices = Vec::new();
    let result = super::admitted_result(&run, &admitted, &reviewed, evidence, &mut notices, None);
    assert!(result.is_err(), "publication failure must propagate");
    let ready =
        wefton_plugins::registry::n01_registry_file::inventory(h.state.filesystem()).unwrap();
    assert!(
        !ready.iter().any(|row| row.id == "openai.codex"
            && row.state == wefton_contracts::proto_vocab::PluginState::Ready),
        "failed publication must leave no Ready record"
    );
    assert!(
        !registry_file(&h).exists(),
        "no registry file may be written"
    );
}

#[test]
fn hprobe_unoffered_runtime_returns_error() {
    let h = harness();
    let probe = FakeProbe::good();
    let binary = h.binary.to_str().unwrap().to_owned();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let clock = FrozenClock(now());
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &TestKeys::new(), Arc::new(FakeFetch::default())),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let err = super::run_admission_entry(
        &[
            "--runtime".to_string(),
            "agy".to_string(),
            "--runtime-binary".to_string(),
            binary.clone(),
            "--actor".to_string(),
            "human:op".to_string(),
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        None,
    )
    .expect_err("unoffered runtime must return error");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("runtime_not_offered".into())),
        "{:?}",
        err
    );
    assert!(
        err.message
            .contains("runtime google.agy is not offered in this release"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("openai.codex"),
        "message must list offered runtimes: {}",
        err.message
    );
}

#[test]
fn hprobe_unoffered_runtime_pi_pi_returns_error() {
    let h = harness();
    let probe = FakeProbe::good();
    let binary = h.binary.to_str().unwrap().to_owned();
    let floor = floor_for(&[identity(SCRIPT_HASH)]);
    let clock = FrozenClock(now());
    let ports = super::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(ViaProbe(probe.clone())),
        list: list_inputs(floor, &TestKeys::new(), Arc::new(FakeFetch::default())),
        registry: vec![(&identity(SCRIPT_HASH)).into()],
        manifests: None,
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        timeout: Duration::from_secs(3),
        windows_rules: false,
    };
    let err = super::run_admission_entry(
        &[
            "--runtime".to_string(),
            "pi.pi".to_string(),
            "--runtime-binary".to_string(),
            binary.clone(),
            "--actor".to_string(),
            "human:op".to_string(),
        ],
        &ports,
        h.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
        super::test_consent(),
    )
    .expect_err("unoffered runtime must return error");
    // CLIFRESH contract change: pi.pi is a first-release runtime whose
    // vendor publishes checksums only, so a binary with no covering signed
    // release evidence refuses with evidence-pending (as meta.muse does),
    // not with runtime_not_offered.
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "runtime_release_evidence_pending".into()
        )),
        "{:?}",
        err
    );
    assert!(
        err.message.contains("pi.pi file ")
            && err.message.contains("the vendor publishes only checksums")
            && err.message.contains("Nothing was run"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("未執行任何程式"),
        "message must stay bilingual: {}",
        err.message
    );
}

#[test]
fn hprobe_unoffered_agy_aliases_unify_under_windows_rules() {
    for spelling in ["google.agy", "agy", "community.agy"] {
        let h = harness();
        let keys = TestKeys::new();
        let doc = floor_for(&[identity(SCRIPT_HASH)]);
        let probe = FakeProbe::good();
        let binary = h.binary.to_str().unwrap().to_owned();
        let clock = FrozenClock(now());
        let ports = super::AdmissionPorts {
            expected_version: None,
            isolated: Arc::new(ViaProbe(probe.clone())),
            list: list_inputs(doc.clone(), &keys, Arc::new(FakeFetch::default())),
            registry: vec![(&identity(SCRIPT_HASH)).into()],
            manifests: None,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            timeout: Duration::from_secs(3),
            windows_rules: true,
        };
        let file = h.root.path().join("list.json");
        std::fs::write(&file, keys.envelope(&doc)).unwrap();
        let err = super::run_admission_entry(
            &[
                "--runtime".to_string(),
                spelling.to_string(),
                "--runtime-binary".to_string(),
                binary.clone(),
                "--runtime-list-file".to_string(),
                file.to_str().unwrap().to_string(),
                "--actor".to_string(),
                "human:op".to_string(),
            ],
            &ports,
            h.state.as_ref(),
            &clock,
            Some("human:op"),
            None,
            None,
        )
        .expect_err("unoffered runtime must return error");
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("runtime_not_offered".into())),
            "{spelling}: {err:?}",
        );
        assert!(
            err.message
                .contains("runtime google.agy is not offered in this release"),
            "{spelling}: {}",
            err.message
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn hprobe_symlink_binary_is_followed() {
    let h = harness();
    let link_path = h.root.path().join("link-codex");
    std::os::unix::fs::symlink(&h.binary, &link_path).unwrap();
    let link_str = link_path.to_str().unwrap().to_owned();
    let (status, out) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &link_str],
    );
    println!("Status: {}", status);
    println!("Output: {}", out);
    assert!(
        !out.contains("runtime_binary_symlink"),
        "the program follows the link instead of refusing it: {}",
        out
    );
    assert!(
        !out.contains("Pass the resolved path"),
        "no resolve-it-yourself hint: {}",
        out
    );
}

#[cfg(target_os = "linux")]
#[test]
fn hprobe_symlink_binary_resolves_and_probes_the_target() {
    // A5: a linked program resolves first; the judgments below run on
    // the real file, so a link to a good binary probes like it.
    let h = harness();
    let link_path = h.root.path().join("link-codex");
    std::os::unix::fs::symlink(&h.binary, &link_path).unwrap();
    let link_str = link_path.to_str().unwrap().to_owned();
    let (_, out) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &link_str],
    );
    assert!(
        !out.contains("runtime_binary_symlink"),
        "a resolvable link is not refused: {out}"
    );
    assert!(
        !out.contains("runtime_binary_unreadable"),
        "the target reads: {out}"
    );
    let rows = rows(&h);
    assert_eq!(rows.len(), 1, "one global row: {out}");
    assert_eq!(
        rows[0].fields.get("binaryHash"),
        Some(&JsonValue::String(SCRIPT_HASH.into())),
        "{out}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn hprobe_dangling_symlink_binary_is_refused_unreadable() {
    // A5: a link with no target has no real file to judge.
    let h = harness();
    let link_path = h.root.path().join("link-dangling");
    std::os::unix::fs::symlink(h.root.path().join("missing-target"), &link_path).unwrap();
    let link_str = link_path.to_str().unwrap().to_owned();
    let (status, out) = run(
        &h,
        FakeProbe::good(),
        vec![identity(SCRIPT_HASH)],
        &["--runtime-binary", &link_str],
    );
    assert_eq!(status, 3, "a dangling link is refused: {out}");
    assert!(
        out.contains("runtime_binary_unreadable"),
        "dangling means unreadable: {out}"
    );
    assert!(
        !out.contains("runtime_binary_symlink"),
        "no stale symlink reason: {out}"
    );
}

#[test]
fn d46_version_token_accepts_the_vendor_line_and_keeps_other_tokens() {
    use super::version_token;
    assert_eq!(
        version_token("GitHub Copilot CLI 1.0.104."),
        Some("1.0.104")
    );
    for (line, token) in [
        ("codex-cli 0.163.0", "0.163.0"),
        ("codex-cli 0.171.0", "0.171.0"),
        ("muse 1.2.3", "1.2.3"),
        ("Muse Code 1.4.28 (1.4.28-R10562.1)", "1.4.28-R10562.1"),
        ("1.4.14-R7309.1", "1.4.14-R7309.1"),
        // A trailing channel tag must not win over the version.
        ("grok 2.0.21 (9f8e7d6c) [unified]", "2.0.21"),
        ("grok 2.0.21 [unified]", "2.0.21"),
        ("tool v1.0.104, stable", "1.0.104"),
    ] {
        assert_eq!(version_token(line), Some(token), "{line}");
    }
    // Lines with no version shape keep the legacy last-token read.
    assert_eq!(version_token("nightly-2026"), Some("nightly-2026"));
    assert_eq!(version_token("."), None);
    assert_eq!(version_token(""), None);
}

struct CannedLine {
    line: Result<String, &'static str>,
}

impl crate::app_entry::runtime_isolated::IsolatedRuntimePort for CannedLine {
    fn version_line(
        &self,
        _: &crate::app_entry::host_admission::AdmittedCandidate,
        _: Duration,
    ) -> Result<String, &'static str> {
        self.line.clone()
    }
    fn schema_files(
        &self,
        _: &crate::app_entry::host_admission::AdmittedCandidate,
        _: &[&str],
        _: Duration,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
        unreachable!("version reads never ask for schema files")
    }
}

fn canned_candidate() -> crate::app_entry::host_admission::AdmittedCandidate {
    crate::app_entry::host_admission::AdmittedCandidate::new(
        PathBuf::from("/bin/tool"),
        "/bin/tool".into(),
        "ab".into(),
        None,
    )
}

#[test]
fn strict_rules_read_the_real_first_lines() {
    use super::read_version;
    for (runtime, line, version) in [
        (
            "xai.grok",
            "grok 2.0.21 (87734434fd21, public 1.0.112) [unified]",
            "2.0.21",
        ),
        ("github.copilot", "GitHub Copilot CLI 1.0.127.", "1.0.127"),
    ] {
        let isolated = CannedLine {
            line: Ok(line.into()),
        };
        assert_eq!(
            read_version(
                tempfile::tempdir().unwrap().path(),
                &isolated,
                Duration::from_secs(3),
                runtime,
                &canned_candidate(),
                false
            )
            .unwrap(),
            version,
            "{runtime}"
        );
    }
}

#[test]
fn strict_mismatch_refuses_with_the_line_shown() {
    use super::read_version;
    use wefton_contracts::runtime_list::text::{TextArgs, reason_text};
    let isolated = CannedLine {
        line: Ok("not a grok line".into()),
    };
    let failure = read_version(
        tempfile::tempdir().unwrap().path(),
        &isolated,
        Duration::from_secs(3),
        "xai.grok",
        &canned_candidate(),
        false,
    )
    .unwrap_err();
    assert_eq!(failure.reason, "runtime_version_line_unmatched");
    assert_eq!(failure.line.as_deref(), Some("not a grok line"));
    // The refusal text shows the line in both languages.
    let (en, zh) = reason_text(
        &failure.reason,
        &TextArgs {
            runtime_id: "xai.grok",
            detail: failure.line.as_deref().unwrap_or(""),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(en.contains("not a grok line"), "{en}");
    assert!(zh.contains("not a grok line"), "{zh}");
    // Control bytes in the line are sanitized, never echoed raw.
    let isolated = CannedLine {
        line: Ok("bad\x07line\nnext".into()),
    };
    let failure = read_version(
        tempfile::tempdir().unwrap().path(),
        &isolated,
        Duration::from_secs(3),
        "xai.grok",
        &canned_candidate(),
        false,
    )
    .unwrap_err();
    assert_eq!(failure.reason, "runtime_version_line_unmatched");
    let shown = failure.line.unwrap();
    assert!(!shown.contains(['\x07', '\n']), "{shown:?}");
    assert!(shown.contains("bad"), "{shown:?}");
}

#[test]
fn non_strict_runtimes_keep_the_legacy_token() {
    use super::read_version;
    let isolated = CannedLine {
        line: Ok("codex-cli 0.163.0".into()),
    };
    assert_eq!(
        read_version(
            tempfile::tempdir().unwrap().path(),
            &isolated,
            Duration::from_secs(3),
            "openai.codex",
            &canned_candidate(),
            false
        )
        .unwrap(),
        "0.163.0"
    );
    // A legacy alias resolves to the same strict manifest rule.
    let isolated = CannedLine {
        line: Ok("grok 2.0.21 (87734434fd21, public 1.0.112) [unified]".into()),
    };
    assert_eq!(
        read_version(
            tempfile::tempdir().unwrap().path(),
            &isolated,
            Duration::from_secs(3),
            "grok",
            &canned_candidate(),
            false
        )
        .unwrap(),
        "2.0.21"
    );
}

#[test]
fn untrusted_candidates_use_the_strict_rule_without_echo() {
    use super::read_version;
    // A --candidate-probe binary is untrusted: its version is read by
    // the same strict rule, but its words are never shown. A line
    // that fits no strict rule falls back to the legacy token.
    for (runtime, line, version) in [
        (
            "xai.grok",
            "grok 2.0.21 (87734434fd21, public 1.0.112) [unified]",
            "2.0.21",
        ),
        ("github.copilot", "GitHub Copilot CLI 1.0.127.", "1.0.127"),
    ] {
        let isolated = CannedLine {
            line: Ok(line.into()),
        };
        assert_eq!(
            read_version(
                tempfile::tempdir().unwrap().path(),
                &isolated,
                Duration::from_secs(3),
                runtime,
                &canned_candidate(),
                true
            )
            .unwrap(),
            version,
            "{runtime}"
        );
    }
    // A candidate is read by the same strict rule; its words are
    // never shown.
    let isolated = CannedLine {
        line: Ok("copilot MARKER-printable-123".into()),
    };
    let failure = read_version(
        tempfile::tempdir().unwrap().path(),
        &isolated,
        Duration::from_secs(3),
        "github.copilot",
        &canned_candidate(),
        true,
    )
    .unwrap_err();
    assert_eq!(failure.reason, "runtime_version_line_unmatched");
    assert_eq!(failure.line, None);
    // The same line on a listed binary refuses with the line shown.
    let failure = read_version(
        tempfile::tempdir().unwrap().path(),
        &isolated,
        Duration::from_secs(3),
        "github.copilot",
        &canned_candidate(),
        false,
    )
    .unwrap_err();
    assert_eq!(failure.reason, "runtime_version_line_unmatched");
    assert_eq!(
        failure.line.as_deref(),
        Some("copilot MARKER-printable-123")
    );
}

fn d46_run_copilot(
    floor: wefton_contracts::runtime_list::document::ListDocument,
    probe: Arc<FakeProbe>,
    reviewed_hash: &str,
) -> (Harness, super::HostProbeResult) {
    let h = harness();
    let isolated: Arc<dyn crate::app_entry::runtime_isolated::IsolatedRuntimePort> =
        Arc::new(ViaProbe(probe));
    let result = d46_run_copilot_on(&h, floor, isolated, reviewed_hash);
    (h, result)
}

fn d46_run_copilot_on(
    h: &Harness,
    floor: wefton_contracts::runtime_list::document::ListDocument,
    isolated: Arc<dyn crate::app_entry::runtime_isolated::IsolatedRuntimePort>,
    reviewed_hash: &str,
) -> super::HostProbeResult {
    let mut copilot =
        wefton_transports::runtime_identity::RuntimeIdentity::from(&identity(SCRIPT_HASH));
    copilot.runtime_id = "github.copilot".into();
    copilot.runtime_version = "1.0.104".into();
    copilot.binary_hash = reviewed_hash.to_owned();
    let ports = HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated,
        list: list_inputs(floor, &TestKeys::new(), Arc::new(FakeFetch::default())),
        data_dir_identity: h.root.path().to_string_lossy().into_owned(),
        registry: vec![copilot],
        timeout: Duration::from_secs(3),
    };
    let argv = vec![
        "--runtime-binary".into(),
        h.binary.to_str().unwrap().into(),
        "--runtime".into(),
        "github.copilot".into(),
    ];
    let (report, _) = super::run_host_probe(
        &argv,
        Some(&ports),
        h.state.as_ref(),
        &FrozenClock(now()),
        Some("human:op"),
        None,
    )
    .unwrap();
    assert_eq!(report.results.len(), 1);
    report.results.into_iter().next().unwrap()
}

fn d46_setup_copilot(reviewed_hash: &str) -> super::HostProbeResult {
    let (h, result) = d46_run_copilot(
        floor_for(&[identity(SCRIPT_HASH)]),
        FakeProbe::good(),
        reviewed_hash,
    );
    assert!(
        rows(&h).is_empty(),
        "a runtime without a signed entry is never published"
    );
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty(),
        "and never offered"
    );
    result
}

#[cfg(target_os = "linux")]
#[test]
fn registry_only_probe_judges_a_link_target_without_running_it() {
    let mut h = harness();
    let link = h.root.path().join("linked-program");
    std::os::unix::fs::symlink(&h.binary, &link).unwrap();
    let target = std::mem::replace(&mut h.binary, link);
    let probe = FakeProbe::good();
    let run = || {
        d46_run_copilot_on(
            &h,
            floor_for(&[identity(SCRIPT_HASH)]),
            Arc::new(ViaProbe(probe.clone())),
            SCRIPT_HASH,
        )
    };
    assert_eq!(
        run().reason.as_deref(),
        Some("runtime_signed_entry_missing")
    );
    std::fs::remove_file(target).unwrap();
    assert_eq!(run().reason.as_deref(), Some("runtime_binary_unreadable"));
    assert_eq!(probe.calls(), 0);
    assert!(rows(&h).is_empty());
}

#[test]
fn d46_setup_names_the_missing_signed_entry_when_the_file_matches_the_reviewed_table() {
    let result = d46_setup_copilot(SCRIPT_HASH);
    assert!(!result.probed);
    assert_eq!(
        result.reason.as_deref(),
        Some("runtime_signed_entry_missing")
    );
    assert_eq!(result.field.as_deref(), Some("signed_list"));
    let (en, zh) = (result.message.unwrap(), result.message_zh.unwrap());
    assert!(
        en.contains("github.copilot 1.0.104") && en.contains("signed runtime list has no entry")
    );
    assert!(zh.contains("github.copilot 1.0.104") && zh.contains("已簽署的執行階段清單沒有"));
}

#[test]
fn d46_setup_keeps_the_hash_refusal_for_a_file_that_differs_from_the_reviewed_table() {
    let result = d46_setup_copilot(&"a".repeat(64));
    assert!(!result.probed);
    assert_eq!(result.reason.as_deref(), Some("selected_launch_unverified"));
    assert_eq!(result.field.as_deref(), Some("binary_hash"));
}

/// The shipped codex floor with its block turned into a Copilot block, so the
/// production list check runs unchanged over a signed row for github.copilot.
fn d46_floor_with_copilot_block(
    signed_hash: &'static str,
) -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = floor_for(&[identity(signed_hash)]);
    let block = &mut floor.clis[0];
    block.runtime_id = "github.copilot".into();
    block.protocol_id =
        wefton_transports::xport_native_rpc::codex_contract::COPILOT_ACP_PROTOCOL_ID.into();
    block.min_version = "1.0.104".into();
    for row in &mut block.versions {
        row.version = "1.0.104".into();
        for platform in &mut row.platforms {
            platform.helpers.clear();
        }
    }
    floor
}

const D46_CHANGED_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn d46_copilot_probe() -> Arc<FakeProbe> {
    FakeProbe::new(
        LocalProbeStatus::PresentUnverified,
        Some("GitHub Copilot CLI 1.0.104."),
    )
}

/// Acceptance 2: a test-signed list that carries a github.copilot block
/// (production list check unchanged, only the test key and test list differ)
/// makes setup offer and admit the fixture CLI through the shipped registry's
/// own github.copilot manifest. Red when the manifest row is removed from
/// assets/runtimes/registry.json: setup then stops at runtime_manifest_missing.
#[test]
fn d46_setup_with_a_signed_copilot_block_offers_and_admits_the_fixture() {
    let (h, result) = d46_run_copilot(
        d46_floor_with_copilot_block(SCRIPT_HASH),
        d46_copilot_probe(),
        SCRIPT_HASH,
    );
    assert_eq!(result.reason, None, "{result:?}");
    assert!(result.probed, "{result:?}");
    let rows = rows(&h);
    assert_eq!(rows.len(), 1, "one admitted row");
    assert_eq!(
        rows[0].fields.get("runtime"),
        Some(&JsonValue::String("github.copilot".into()))
    );
    assert_eq!(
        rows[0].fields.get("binaryHash"),
        Some(&JsonValue::String(SCRIPT_HASH.into()))
    );
    assert_eq!(
        offered_runtimes(h.state.as_ref(), None, now()).unwrap(),
        ["github.copilot"]
    );
}

/// With the signed block present, a file that differs from the signed and
/// reviewed hash (the one-byte-changed copy) still answers the hash refusal, and nothing is published or offered.
#[test]
fn d46_setup_with_a_signed_copilot_block_still_refuses_a_changed_file() {
    let (h, result) = d46_run_copilot(
        d46_floor_with_copilot_block(D46_CHANGED_HASH),
        d46_copilot_probe(),
        D46_CHANGED_HASH,
    );
    assert!(!result.probed);
    assert_eq!(result.reason.as_deref(), Some("selected_launch_unverified"));
    assert_eq!(result.field.as_deref(), Some("binary_hash"));
    assert!(rows(&h).is_empty());
    assert!(
        offered_runtimes(h.state.as_ref(), None, now())
            .unwrap()
            .is_empty()
    );
}

/// The Copilot fixture CLI: prints the real `copilot --version` output byte for
/// byte (as captured from the 1.0.104 binary: first line has the
/// vendor's trailing dot, then the update hint) and, like the real CLI, refuses
/// every argument it does not know (it has no `app-server generate-json-schema`).
#[cfg(target_os = "linux")]
const D46_COPILOT_CLI: &[u8] = b"#!/bin/sh
if [ \"$1\" = \"--version\" ]; then
  echo 'GitHub Copilot CLI 1.0.104.'
  echo \"Run 'copilot update' to check for updates.\"
  exit 0
fi
echo 'error: unknown option' >&2
exit 1
";

#[cfg(target_os = "linux")]
fn d46_sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Acceptance 2 through the PRODUCTION isolated probe: the fixture CLI is run
/// by the real `BubblewrapRuntimeLaunch` (version_line at runtime_isolated.rs
/// `version_line`, then `read_version`/`version_token` at host_probe.rs, then
/// admit() which asks the isolated port for the contract's schema files), the
/// production list check verifies a test-signed list, and the host Command
/// probe is a tripwire. Linux only: the production Windows probe runs the file
/// in a throwaway AppContainer profile and Windows admission needs a signed
/// closure, neither of which a shell script fixture can satisfy, so Windows
/// proves the version token (d46_version_token_*) and the manifest/list steps
/// with the fake port and Linux proves the real probe.
/// Red when the trailing-dot token fix is reverted (read version "1.0.104."
/// differs from the signed row: selected_launch_unverified / runtime_version),
/// and red when admit() asks a schema-less contract for a schema dump (the
/// Copilot CLI refuses `app-server generate-json-schema`).
#[cfg(target_os = "linux")]
#[test]
fn real_iso_d46_setup_admits_the_copilot_fixture_through_the_production_isolated_probe() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness();
    std::fs::write(&h.binary, D46_COPILOT_CLI).unwrap();
    std::fs::set_permissions(&h.binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hash: &'static str = Box::leak(d46_sha256_hex(D46_COPILOT_CLI).into_boxed_str());
    let bwrap = Path::new("/usr/bin/bwrap");
    assert!(
        bwrap.exists(),
        "this test needs the production sandbox (/usr/bin/bwrap) on the Linux gate host"
    );
    let scratch = h.root.path().join("runtimes");
    std::fs::create_dir_all(&scratch).unwrap();
    let isolated: Arc<dyn crate::app_entry::runtime_isolated::IsolatedRuntimePort> = Arc::new(
        crate::app_entry::runtime_isolated::BubblewrapRuntimeLaunch::new(bwrap.into(), scratch),
    );
    let result = d46_run_copilot_on(&h, d46_floor_with_copilot_block(hash), isolated, hash);
    assert_eq!(result.reason, None, "{result:?}");
    assert!(result.probed, "{result:?}");
    assert_eq!(result.version.as_deref(), Some("1.0.104"));
    let rows = rows(&h);
    assert_eq!(rows.len(), 1, "one admitted row");
    assert_eq!(
        rows[0].fields.get("runtime"),
        Some(&JsonValue::String("github.copilot".into()))
    );
    assert_eq!(
        rows[0].fields.get("binaryHash"),
        Some(&JsonValue::String(hash.into()))
    );
    assert_eq!(
        offered_runtimes(h.state.as_ref(), None, now()).unwrap(),
        ["github.copilot"]
    );
}

/// The shipped Copilot registry entry resolves to the same ACP launch record
/// used by the transport.
#[test]
fn d46_shipped_copilot_manifest_matches_the_transport_the_tree_defines() {
    let registry = wefton_plugin_rules::manifest::load_embedded_runtime_registry().unwrap();
    let runtime = "github.copilot";
    let manifest = registry
        .runtimes
        .iter()
        .find_map(|row| match row {
            JsonValue::Object(fields) => match fields.get("metadata") {
                Some(JsonValue::Object(meta))
                    if meta.get("id") == Some(&JsonValue::String(runtime.into())) =>
                {
                    Some(fields)
                }
                _ => None,
            },
            _ => None,
        })
        .expect("the shipped registry has a github.copilot manifest");
    let Some(JsonValue::Object(spec)) = manifest.get("spec") else {
        panic!("spec");
    };
    assert!(!spec.contains_key("transport"));
    assert!(wefton_contracts::acp_manifest_facts::uses_generic_acp_on(
        "linux", runtime
    ));
    let acp = wefton_transports::acp_manifest::manifest_for(runtime).unwrap();
    assert_eq!(acp.launch.command, "copilot");
    assert_eq!(
        acp.launch.args,
        wefton_contracts::runtime_start::acp_argv(runtime)
    );
    assert_eq!(acp.launch.args.first().map(String::as_str), Some("--acp"));
    let sandboxed = acp.launch.sandboxed_args.unwrap();
    assert_eq!(sandboxed.insert_at, 1);
    assert_eq!(sandboxed.args, ["--allow-all"]);
}

#[cfg(target_os = "linux")]
#[test]
fn agy_admission_requires_the_listed_executable_even_with_confirmation() {
    use crate::app_entry::runtime_fetch::{NoFetch, RuntimeListInputs};
    use crate::app_entry::{
        host_admission::AdmittedCandidate, runtime_isolated::IsolatedRuntimePort,
    };
    struct AgyProbe {
        version: ViaProbe,
        signed_in: bool,
        checks: AtomicUsize,
    }
    impl IsolatedRuntimePort for AgyProbe {
        fn agy_login_status(&self, _: &AdmittedCandidate, _: Duration) -> bool {
            self.checks.fetch_add(1, Ordering::SeqCst);
            self.signed_in
        }
        fn version_line(
            &self,
            candidate: &AdmittedCandidate,
            timeout: Duration,
        ) -> Result<String, &'static str> {
            self.version.version_line(candidate, timeout)
        }
        fn schema_files(
            &self,
            _: &AdmittedCandidate,
            _: &[&str],
            _: Duration,
        ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
            panic!("Antigravity has no schema dump")
        }
    }
    for (hash, signed_in) in [
        (SCRIPT_HASH, true),
        (SCRIPT_HASH, false),
        (D46_CHANGED_HASH, true),
    ] {
        let h = harness();
        let mut list = RuntimeListInputs::production(Arc::new(NoFetch));
        list.source = None;
        list.floor=wefton_contracts::runtime_list::document::parse_document(
            serde_json::to_string(&serde_json::json!({
                "schema":1, "sequence":0, "issued_at":"2026-12-01T00:00:00Z","expires_at":"2027-01-31T00:00:00Z","deny":[],
                "clis":[{"runtime_id":"google.agy","protocol_id":"google.agy.print.v1",
                "min_version":"1.5.30","vendor_evidence_kind":"none",
                "versions":[{"version":"1.5.30","admission":"signed","platforms":[{"os":"linux","arch":"x86_64",
                "executable":{"relpath":"bin/antigravity","sha256":hash},"helpers":[]}]}]}]
            })).unwrap().as_bytes()).unwrap();
        let probe = FakeProbe::new(LocalProbeStatus::PresentUnverified, Some("1.5.30"));
        let isolated = Arc::new(AgyProbe {
            version: ViaProbe(probe.clone()),
            signed_in,
            checks: AtomicUsize::new(0),
        });
        let ports = HostProbePorts {
            probe: Arc::new(Tripwire),
            isolated: isolated.clone(),
            list,
            data_dir_identity: h.root.path().to_string_lossy().into_owned(),
            registry: vec![],
            timeout: Duration::from_secs(3),
        };
        let (report, _) = super::run_host_probe(
            &[
                "--runtime-binary".into(),
                h.binary.to_str().unwrap().into(),
                "--runtime".into(),
                "agy".into(),
                "--confirm-unsigned-runtime".into(),
            ],
            Some(&ports),
            h.state.as_ref(),
            &FrozenClock(now()),
            Some("human:op"),
            None,
        )
        .unwrap();
        let row = &report.results[0];
        assert_eq!(row.runtime, "google.agy");
        let matched = hash == SCRIPT_HASH;
        let accepted = matched && signed_in;
        assert_eq!(isolated.checks.load(Ordering::SeqCst), usize::from(matched));
        assert_eq!(row.ready, accepted, "{row:?}");
        if accepted {
            assert_eq!(row.admission, Some("signed"));
        } else if !signed_in {
            assert_eq!(row.field.as_deref(), Some("login"));
            assert!(rows(&h).is_empty());
        } else {
            assert_eq!(row.field.as_deref(), Some("binary_hash"));
            assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
            assert!(rows(&h).is_empty());
        }
    }
}

/// A pruning pass that cannot remove an entry writes exactly one audit
/// record and returns normally, so the launch continues.
#[cfg(target_os = "linux")]
#[test]
fn failed_snapshot_pruning_writes_one_audit_record_and_continues() {
    use std::os::unix::fs::MetadataExt as _;
    if std::fs::metadata("/proc/self").is_ok_and(|meta| meta.uid() == 0) {
        eprintln!("SKIP: privileged user bypasses file permissions");
        return; // root can unlink from a read-only folder; nothing fails
    }
    let h = harness();
    let current = "c".repeat(64);
    // Two unreferenced copies: the fallback keeps the newest, the older one
    // fails removal, so the pass reports exactly once.
    for (name, secs) in [
        ("d".repeat(64), 1_700_000_000),
        ("e".repeat(64), 1_700_000_100),
    ] {
        let dir = crate::app_entry::runtime_snapshot::snapshots_dir(h.root.path()).join(&name);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/codex"), b"x").unwrap();
        std::fs::File::open(&dir)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }
    let store = crate::app_entry::runtime_snapshot::snapshots_dir(h.root.path());
    struct Restore<'a> {
        path: &'a Path,
    }
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(self.path, std::fs::Permissions::from_mode(0o700));
        }
    }
    let _restore = Restore { path: &store };
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    super::prune_snapshots(&*h.state, "openai.codex", &current, "human:op");
    assert!(
        store.join("d".repeat(64)).exists(),
        "the unremovable copy is kept for the retry"
    );
    let events = h.state.audit().read_since(0, &mut |_| {}).unwrap();
    assert_eq!(events.len(), 1, "exactly one audit record per failed pass");
    assert_eq!(events[0].action, "runtime.snapshot.prune_failed");
    assert_eq!(events[0].actor, "human:op");
    assert_eq!(
        events[0].scope,
        JsonValue::String("runtime:openai.codex".to_string())
    );
}

#[test]
fn live_effort_stored_level_is_accepted_for_its_model_only() {
    use wefton_plugin_rules::manifest::{ManifestFormat, parse_manifest_text};
    let h = harness();
    let state = h.state.as_ref();
    if cfg!(windows) {
        let facts = crate::app_entry::dispatch_choice::acp_facts_for_state(
            state,
            "github.copilot",
            Some("m"),
        )
        .unwrap();
        assert!(!matches!(
            facts,
            wefton_contracts::launch_answer::AcpInput::Facts(_)
        ));
        return;
    }
    let manifest = wefton_transports::acp_manifest::manifest_for("github.copilot").unwrap();
    // The prediction asks the one core with the stored list for this
    // model; the launch checks the same list. The two must agree.
    let ask = |model: &str, level: &str| {
        let live = crate::app_entry::live_efforts::stored_live_efforts(
            state,
            "github.copilot",
            Some(model),
        );
        let wefton_contracts::launch_answer::AcpInput::Facts(acp) =
            crate::app_entry::dispatch_choice::acp_facts_for_state(
                state,
                "github.copilot",
                Some(model),
            )
            .unwrap()
        else {
            panic!("copilot manifest");
        };
        let predicted = wefton_contracts::launch_answer::check_manifest_choice(
            &acp.offered_efforts,
            acp.static_models.as_deref(),
            acp.models_none,
            acp.model_required,
            acp.effort_required,
            Some(model),
            Some(level),
        )
        .map_err(str::to_owned);
        let launched = wefton_transports::acp_manifest::check_choice_live(
            &manifest,
            Some(model),
            Some(level),
            &live,
        )
        .map_err(|error| {
            error
                .details
                .get("reason")
                .and_then(|reason| match reason {
                    wefton_foundation::core_error::JsonValue::String(reason) => {
                        Some(reason.clone())
                    }
                    _ => None,
                })
                .unwrap_or_default()
        });
        assert_eq!(
            predicted, launched,
            "prediction and launch differ for model={model} level={level}"
        );
        launched
    };
    assert!(ask("m", "max").is_err(), "the profile has no max");
    let policy = serde_json::json!({
        "revision": 1,
        "catalog": [{"cli":"copilot","model":"m","cliId":"m","efforts":["low","max"]}],
        "assignments": {"leader": null},
        "agentOverrides": {}
    });
    let JsonValue::Object(fields) =
        parse_manifest_text(&policy.to_string(), ManifestFormat::Json).unwrap()
    else {
        unreachable!()
    };
    state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields,
            },
        )
        .unwrap();
    ask("m", "max").expect("the stored list rules");
    assert!(
        ask("m", "medium").is_err(),
        "it replaces the profile's names"
    );
    ask("other", "medium").expect("a model without a list has the profile");
}

#[test]
fn live_effort_prediction_and_launch_agree() {
    // (runtime, stored levels or none, model, effort): the prediction
    // (the one core with the stored list as input) and the launch
    // check decide the same, so the same request gets the same answer
    // at every caller: launch, prediction, spawn, dispatch, ask,
    // set-model and the models list.
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer,
    };
    use wefton_plugin_rules::manifest::{ManifestFormat, parse_manifest_text};
    let h = harness();
    let state = h.state.as_ref();
    let policy = serde_json::json!({
        "revision": 1,
        "catalog": [
            {"cli":"copilot","model":"m","cliId":"m","efforts":["turbo"]},
            {"cli":"copilot","model":"plain","cliId":"plain","efforts":[]},
            {"cli":"grok","model":"m","cliId":"m","efforts":["tmax"]},
            {"cli":"grok","model":"plain","cliId":"plain","efforts":[]}
        ],
        "assignments": {"leader": null},
        "agentOverrides": {}
    });
    let JsonValue::Object(fields) =
        parse_manifest_text(&policy.to_string(), ManifestFormat::Json).unwrap()
    else {
        unreachable!()
    };
    state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields,
            },
        )
        .unwrap();
    let rows: Vec<CatalogRow> = ["copilot", "grok"]
        .iter()
        .flat_map(|cli| {
            ["m", "plain"].into_iter().map(|model| CatalogRow {
                model: model.to_owned(),
                cli_id: Some(model.to_owned()),
                efforts: Vec::new(),
                namespace: (*cli).to_owned(),
            })
        })
        .collect();
    let os = std::env::consts::OS;
    let table: &[(&str, &str, Option<&str>)] = &[
        ("github.copilot", "m", Some("turbo")),
        ("github.copilot", "m", Some("low")),
        ("github.copilot", "m", None),
        ("github.copilot", "plain", Some("medium")),
        ("github.copilot", "plain", Some("turbo")),
        ("github.copilot", "plain", None),
        ("xai.grok", "m", Some("tmax")),
        ("xai.grok", "m", Some("medium")),
        ("xai.grok", "m", None),
        ("xai.grok", "plain", Some("tmax")),
        ("xai.grok", "plain", None),
    ];
    for &(runtime, model, effort) in table {
        let live = crate::app_entry::live_efforts::stored_live_efforts(state, runtime, Some(model));
        let acp =
            crate::app_entry::dispatch_choice::acp_facts_for_state(state, runtime, Some(model))
                .unwrap();
        let predicted = match answer(&StartQuery {
            runtime,
            role: "worker",
            os,
            model: Some(model),
            effort,
            network: None,
            machine: MachineFacts::default(),
            catalog: &rows,
            acp,
            agent: None,
        }) {
            StartAnswer::Launch(_) => Ok(()),
            StartAnswer::Refused(refusal) => Err(refusal.reason.to_string()),
        };
        if cfg!(windows) {
            assert_eq!(
                predicted,
                Err("runtime_role_unconfirmed".into()),
                "runtime={runtime}"
            );
            continue;
        }
        let manifest = wefton_transports::acp_manifest::manifest_for(runtime).unwrap();
        let launched = wefton_transports::acp_manifest::check_choice_live(
            &manifest,
            Some(model),
            effort,
            &live,
        )
        .map(|_| ())
        .map_err(|error| {
            error
                .details
                .get("reason")
                .and_then(|reason| match reason {
                    wefton_foundation::core_error::JsonValue::String(reason) => {
                        Some(reason.clone())
                    }
                    _ => None,
                })
                .unwrap_or_default()
        });
        assert_eq!(
            predicted, launched,
            "runtime={runtime} model={model} effort={effort:?}"
        );
    }
}

#[test]
fn hprobe_offered_includes_ready_community_runtime() {
    // A community runtime that `runtime community add` marked READY is
    // offered to setup like a probed vendor runtime; anything else in
    // the registry is not. Vendor runtimes still come from probe rows
    // only, so a stale install is never resurrected from the registry.
    let h = harness();
    let dir = h.root.path().join("runtimes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("registry.json"),
        r#"{"version":1,"runtimes":[{"id":"unverified.rehearsal","state":"READY"},{"id":"unverified.draft","state":"PENDING"},{"id":"openai.codex","state":"READY"}]}"#,
    )
    .unwrap();
    let offered = offered_runtimes(h.state.as_ref(), None, now()).unwrap();
    assert!(
        offered.contains(&"unverified.rehearsal".to_string()),
        "ready community runtime is offered: {offered:?}"
    );
    assert!(
        !offered.iter().any(|id| id == "unverified.draft"),
        "non-ready community runtime is not offered: {offered:?}"
    );
    assert!(
        !offered.iter().any(|id| id == "openai.codex"),
        "vendor runtimes still come from probe rows only: {offered:?}"
    );
}

#[test]
fn hprobe_signed_in_community_runtime_skips_vendor_settle_veto() {
    // No vendor runtime is probed, but a READY community runtime is
    // signed in: setup must pass the host probe instead of stopping at
    // `no_runtime_probed`.
    let h = harness();
    let probe = FakeProbe::new(LocalProbeStatus::NotFound, None);
    let dir = h.root.path().join("runtimes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("registry.json"),
        r#"{"version":1,"runtimes":[{"id":"unverified.rehearsal","state":"READY"}]}"#,
    )
    .unwrap();
    let (status, out) = run_with_login_verify(
        &h,
        probe,
        vec![identity(SCRIPT_HASH)],
        &[
            "--runtime",
            "unverified.rehearsal",
            "--login-volume",
            "logins",
            "--login-file",
            "signed-in",
            "--login-not-before",
            "1",
        ],
    );
    assert!(
        !out.contains("no_runtime_probed"),
        "signed-in community runtime passes the host probe: status={status} {out}"
    );
}

#[test]
fn hprobe_signed_in_community_runtime_keeps_probe_refusal_veto() {
    // A signed-in community runtime skips only the `no_runtime_probed`
    // veto: a refused vendor probe (here a --runtime-binary whose hash
    // no longer matches the list) still stops setup.
    let h = harness();
    good_row(&h);
    let binary = h.binary.to_str().unwrap().to_owned();
    let dir = h.root.path().join("runtimes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("registry.json"),
        r#"{"version":1,"runtimes":[{"id":"unverified.rehearsal","state":"READY"}]}"#,
    )
    .unwrap();
    let (status, out) = run_with_login_verify(
        &h,
        FakeProbe::good(),
        vec![reviewed_codex_identity()],
        &[
            "--runtime",
            "unverified.rehearsal",
            "--login-volume",
            "logins",
            "--login-file",
            "signed-in",
            "--login-not-before",
            "1",
            "--runtime-binary",
            &binary,
        ],
    );
    assert_eq!(status, 3, "{out}");
    assert!(
        out.contains("\"reasonCode\":\"runtime_probe_refused\""),
        "refused probe still vetoes a community-signed-in setup: {out}"
    );
}

#[test]
fn hprobe_community_settle_skips_only_the_unprobed_veto() {
    let report_with = |candidate: bool, results: Vec<HostProbeResult>| HostProbeReport {
        results,
        candidate,
        ..Default::default()
    };
    let settle_skipping = |report: &HostProbeReport| {
        let mut emitted = Vec::new();
        let code = report.settle_for_setup(None, true, &mut |line| {
            emitted.push(line.to_owned());
        });
        (code, emitted.join("\n"))
    };
    // Awaiting confirmation still settles as a candidate.
    let (code, out) = settle_skipping(&report_with(true, Vec::new()));
    assert_eq!(code, Some(0));
    assert!(out.contains("\"outcome\":\"candidate\""), "{out}");
    // A refused probe still vetoes.
    let (code, out) = settle_skipping(&report_with(
        false,
        vec![HostProbeResult::refused(
            "openai.codex",
            "binary_hash",
            Some("binary_hash"),
        )],
    ));
    assert_eq!(code, Some(3));
    assert!(
        out.contains("\"reasonCode\":\"runtime_probe_refused\""),
        "{out}"
    );
    // Only the unprobed veto is skipped, silently.
    let (code, out) = settle_skipping(&report_with(
        false,
        vec![HostProbeResult::refused("openai.codex", NOT_SUPPLIED, None)],
    ));
    assert_eq!((code, out.as_str()), (None, ""));
    // Empty and probed reports pass through as before.
    let (code, _) = settle_skipping(&report_with(false, Vec::new()));
    assert_eq!(code, None);
}

#[test]
fn hprobe_selection_keeps_the_requested_refusal_with_another_runtime_admitted() {
    let report = HostProbeReport {
        results: vec![
            HostProbeResult {
                runtime: "openai.codex".into(),
                probed: true,
                ready: true,
                ..Default::default()
            },
            HostProbeResult::refused("meta.muse", "binary_hash", Some("binary_hash")),
        ],
        ..Default::default()
    };

    let mut emitted = Vec::new();
    assert_eq!(
        report.settle_for_setup(Some("meta.muse"), false, &mut |line| {
            emitted.push(line.to_owned());
        }),
        Some(3)
    );
    let line: serde_json::Value = serde_json::from_str(&emitted[0]).unwrap();
    assert_eq!(line["reasonCode"], "runtime_probe_refused", "{line}");
    assert_eq!(line["hostProbe"][1]["runtime"], "meta.muse", "{line}");

    for selected in [None, Some("openai.codex")] {
        assert_eq!(
            report.settle_for_setup(selected, false, &mut |line| panic!("{line}")),
            None
        );
    }
}

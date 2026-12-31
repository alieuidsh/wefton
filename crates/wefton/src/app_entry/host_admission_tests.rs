#[allow(clippy::duplicate_mod)]
#[path = "../../../setup/tests/it/n01_r1b/fakes.rs"]
mod fakes;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use sha2::Digest as _;
use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::runtime_list::admissions::LocalKind;
use wefton_contracts::runtime_list::document::{EvidenceKind, ListDocument};
use wefton_contracts::runtime_list::text::{TextArgs, reason_text};
use wefton_contracts::runtime_list::{
    CONFIRMATION_REQUIRED, HELPER_UNVERIFIED, LAUNCH_UNVERIFIED, LIST_OFFLINE, LIST_REJECTED,
    SCHEMA_UNREVIEWED, USER_CONFIRMED, VERSION_DOWNGRADE,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_plugins::registry::n01_runtime_list_store::{
    read_admissions, write_cache, write_sequence,
};
use wefton_setup::front::{PackageContext, PackageContextStatus};
use wefton_state_ports::store::StatePorts;
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
use wefton_transports::session_rpc::{ReviewedCodexIdentity, reviewed_codex_identity};

use super::{HostProbePorts, HostProbeReport, run_host_probe};
use crate::app_entry::n01_setup::{SetupHandlerPorts, setup_handler};
use crate::app_entry::runtime_fetch::refresh_list;
use crate::app_entry::runtime_test_support::{
    FakeFetch, ScriptedIsolated, SnapshotTempDir, TestKeys, Tripwire, dump_0_171,
    dump_without_read_path, floor_for, list_inputs, snapshot_tempdir, tarball,
};

const EXE: &[u8] = b"#!/bin/sh\necho codex-cli\n";
const HOST: &[u8] = b"code-mode-host";
const BWRAP: &[u8] = b"bundled-bwrap";
const RG: &[u8] = b"bundled-rg";
const PACKAGE_ROOT: &str = "package/vendor/x86_64-unknown-linux-musl";
const REGISTRY_171: &str = "https://registry.npmjs.org/@openai/codex/0.171.0-linux-x64";
const TARBALL_171: &str = "https://registry.npmjs.org/@openai/codex/-/codex-0.171.0-linux-x64.tgz";

fn sha(bytes: &[u8]) -> String {
    wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(bytes))
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn install_identity(version: &'static str) -> ReviewedCodexIdentity {
    ReviewedCodexIdentity {
        runtime_version: version,
        binary_hash: leak(sha(EXE)),
        linux_code_mode_host_hash: leak(sha(HOST)),
        linux_bwrap_hash: leak(sha(BWRAP)),
        linux_rg_hash: leak(sha(RG)),
        ..reviewed_codex_identity()
    }
}

struct Rig {
    root: SnapshotTempDir,
    state: Arc<dyn StatePorts>,
    fetch: Arc<FakeFetch>,
    isolated: Arc<ScriptedIsolated>,
}

fn rig(version_line: &str) -> Rig {
    let root = snapshot_tempdir();
    let base = root.path().to_path_buf();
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
    Rig {
        root,
        state,
        fetch: Arc::new(FakeFetch::default()),
        isolated: ScriptedIsolated::new(version_line, Some(dump_0_171())),
    }
}

fn npm_install(dir: &Path, exe: &[u8], rg: &[u8]) -> PathBuf {
    for (relpath, bytes) in [
        ("bin/codex", exe),
        ("bin/codex-code-mode-host", HOST),
        ("codex-resources/bwrap", BWRAP),
        ("codex-path/rg", rg),
        ("codex-package.json", VERSION_171),
    ] {
        let path = dir.join(relpath);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
    }
    dir.join("bin/codex")
}

/// The version file of the vendor package `npm_install` lays out.
const VERSION_171: &[u8] = b"{\"name\":\"@openai/codex\",\"version\":\"0.171.0\"}";

/// Make an `npm_install` name another release in its version file.
fn name_release(dir: &Path, version: &str) {
    std::fs::write(
        dir.join("codex-package.json"),
        format!("{{\"name\":\"@openai/codex\",\"version\":\"{version}\"}}"),
    )
    .unwrap();
}

fn ports(rig: &Rig, keys: &TestKeys, floor: ListDocument) -> HostProbePorts {
    HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated: rig.isolated.clone(),
        list: list_inputs(floor, keys, rig.fetch.clone()),
        data_dir_identity: rig.root.path().to_string_lossy().into_owned(),
        registry: Vec::new(),
        timeout: Duration::from_secs(3),
    }
}

fn probe(rig: &Rig, ports: &HostProbePorts, binary: &Path, extra: &[&str]) -> HostProbeReport {
    let mut argv = vec![
        "--runtime-binary".to_string(),
        binary.to_str().unwrap().to_string(),
    ];
    argv.extend(extra.iter().map(|word| word.to_string()));
    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let (report, rest) = run_host_probe(
        &argv,
        Some(ports),
        rig.state.as_ref(),
        &clock,
        Some("human:op"),
        None,
    )
    .unwrap();
    assert!(rest.is_empty(), "{rest:?}");
    report
}

fn ready(rig: &Rig) -> bool {
    wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem())
        .unwrap()
        .iter()
        .any(|entry| entry.id == "openai.codex" && entry.state == PluginState::Ready)
}

fn records(rig: &Rig) -> Vec<wefton_contracts::runtime_list::admissions::LocalAdmission> {
    read_admissions(rig.state.filesystem()).unwrap()
}

fn only(report: &HostProbeReport) -> &super::HostProbeResult {
    assert_eq!(report.results.len(), 1, "{report:?}");
    &report.results[0]
}

fn refused_with(report: &HostProbeReport, reason: &str, field: &str) {
    let result = only(report);
    assert!(!result.probed, "{report:?}");
    assert_eq!(result.reason.as_deref(), Some(reason), "{report:?}");
    assert_eq!(result.field.as_deref(), Some(field), "{report:?}");
    assert!(result.message.is_some() || reason == LAUNCH_UNVERIFIED);
}

fn serve_npm_171(rig: &Rig, keys: &TestKeys, exe: &[u8]) {
    let files = [
        (format!("{PACKAGE_ROOT}/bin/codex"), exe),
        (format!("{PACKAGE_ROOT}/bin/codex-code-mode-host"), HOST),
        (format!("{PACKAGE_ROOT}/codex-resources/bwrap"), BWRAP),
        (format!("{PACKAGE_ROOT}/codex-path/rg"), RG),
        (format!("{PACKAGE_ROOT}/codex-package.json"), VERSION_171),
    ];
    let borrowed: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
    let tgz = tarball(&borrowed);
    rig.fetch.serve(
        REGISTRY_171,
        keys.npm_document("@openai/codex", "0.171.0-linux-x64", &tgz, TARBALL_171),
    );
    rig.fetch.serve(TARBALL_171, tgz);
}

fn other_floor() -> ListDocument {
    floor_for(&[reviewed_codex_identity()])
}

#[test]
fn a1_floor_row_admits_signed_offline_and_marks_ready() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let ports = ports(&rig, &keys, floor_for(&[install_identity("0.163.0")]));
    let report = probe(&rig, &ports, &binary, &[]);
    let result = only(&report);
    assert!(result.probed, "{report:?}");
    assert_eq!(result.admission, Some("signed"));
    assert_eq!(result.list_source, Some("floor"));
    assert_eq!(result.protocol_compatible, Some(true));
    assert!(ready(&rig));
    assert!(records(&rig).is_empty(), "a signed row writes no record");
    let line = report.stderr_lines().remove(0);
    assert!(
        !line.contains(LIST_OFFLINE)
            && line.contains("no list source configured")
            && line.contains(" / "),
        "{line}"
    );
    assert!(rig.fetch.calls().is_empty(), "no source, no network");

    let (_, out) = run_setup(&rig, ports, &binary);
    assert!(!out.contains("runtime_probe_refused"), "{out}");
    assert!(out.contains("\"runtimeAdmission\":[{"), "{out}");
    assert!(out.contains("\"admission\":\"signed\""), "{out}");
    assert!(out.contains("\"listSource\":\"floor\""), "{out}");
    assert!(out.contains("\"protocolCompatible\":true"), "{out}");
}

#[test]
fn denied_binary_is_never_executed() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let mut floor = floor_for(&[install_identity("0.163.0")]);
    floor
        .deny
        .push(wefton_contracts::runtime_list::document::DenyEntry {
            runtime_id: "openai.codex".into(),
            version: Some("0.163.0".into()),
            executable_sha256: Some(sha(EXE)),
        });
    let ports = ports(&rig, &keys, floor);
    let report = probe(&rig, &ports, &binary, &[]);
    refused_with(&report, "runtime_version_revoked", "version");
    assert!(
        rig.isolated.calls().is_empty(),
        "a denied binary must never execute: {:?}",
        rig.isolated.calls()
    );
    assert!(!ready(&rig));
}

#[test]
fn helper_swapped_before_execution_is_refused() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let ports = ports(&rig, &keys, floor_for(&[install_identity("0.163.0")]));
    let helper = install.path().join("codex-path/rg");
    std::fs::write(&helper, b"swapped helper bytes").unwrap();
    let report = probe(&rig, &ports, &binary, &[]);
    refused_with(&report, HELPER_UNVERIFIED, "rg");
    assert!(!ready(&rig));
}

struct SwapHelper {
    inner: Arc<ScriptedIsolated>,
    helper: PathBuf,
}

impl crate::app_entry::runtime_isolated::IsolatedRuntimePort for SwapHelper {
    fn version_line(
        &self,
        candidate: &super::super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<String, &'static str> {
        #[cfg(not(windows))]
        std::fs::write(&self.helper, b"swapped helper bytes").unwrap();
        #[cfg(windows)]
        {
            let write = std::fs::write(&self.helper, b"swapped helper bytes")
                .expect_err("the held helper must deny a concurrent write");
            assert_eq!(write.raw_os_error(), Some(32));
            assert!(
                std::fs::rename(&self.helper, self.helper.with_extension("moved")).is_err(),
                "the held helper must deny rename"
            );
            assert_eq!(std::fs::read(&self.helper).unwrap(), RG);
        }
        self.inner.version_line(candidate, timeout)
    }

    fn schema_files(
        &self,
        candidate: &super::super::host_admission::AdmittedCandidate,
        files: &[&str],
        timeout: Duration,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
        self.inner.schema_files(candidate, files, timeout)
    }
}

#[test]
fn setup_runs_the_snapshot_when_a_helper_swaps_before_execution() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let floor = floor_for(&[install_identity("0.163.0")]);
    let ports = HostProbePorts {
        probe: Arc::new(Tripwire),
        isolated: Arc::new(SwapHelper {
            inner: rig.isolated.clone(),
            helper: install.path().join("codex-path/rg"),
        }),
        list: list_inputs(floor, &keys, rig.fetch.clone()),
        data_dir_identity: rig.root.path().to_string_lossy().into_owned(),
        registry: Vec::new(),
        timeout: Duration::from_secs(3),
    };
    let report = probe(&rig, &ports, &binary, &[]);
    #[cfg(not(windows))]
    {
        // The installed helper changes after the snapshot, before execution:
        // the run still uses the verified copy, so it is admitted and ready.
        let result = only(&report);
        assert!(result.probed, "{report:?}");
        assert_eq!(result.admission, Some("signed"));
        assert!(ready(&rig));
        assert!(
            !rig.isolated.calls().is_empty()
                && rig
                    .isolated
                    .calls()
                    .iter()
                    .all(|(_, launch)| launch.contains("runtimes/snapshots")),
            "the probes run the private snapshot: {:?}",
            rig.isolated.calls()
        );
        assert!(
            std::fs::read(install.path().join("codex-path/rg")).unwrap() != RG,
            "the installed helper did change"
        );
        let copy = std::fs::read_dir(rig.root.path().join("runtimes").join("snapshots"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read(copy.join("codex-path/rg")).unwrap(),
            RG,
            "the launched copy still holds the verified helper"
        );
    }
    #[cfg(windows)]
    {
        assert!(only(&report).probed, "{report:?}");
        assert!(ready(&rig));
        let helper_dir = install.path().join("codex-path");
        let target = install.path().join("moved-codex-path");
        std::fs::rename(&helper_dir, &target).unwrap();
        let cmd = std::env::var_os("ComSpec").expect("Windows command interpreter");
        let junction = wefton_testkit::command_from(cmd)
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&helper_dir)
            .arg(&target)
            .output()
            .expect("create helper parent junction");
        assert!(junction.status.success(), "{junction:?}");
        assert_eq!(std::fs::read(helper_dir.join("rg")).unwrap(), RG);

        let junction_rig = self::rig("codex-cli 0.163.0");
        let floor = floor_for(&[install_identity("0.163.0")]);
        let ports = self::ports(&junction_rig, &keys, floor);
        let report = probe(&junction_rig, &ports, &binary, &[]);
        refused_with(&report, HELPER_UNVERIFIED, "rg");
        assert!(junction_rig.isolated.calls().is_empty());
        assert!(!ready(&junction_rig));
    }
}

fn run_setup(rig: &Rig, ports: HostProbePorts, binary: &Path) -> (i32, String) {
    let context = GlobalContext {
        data_dir: rig.root.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let clock = fakes::FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let verify = |_: &str,
                  _: &Path,
                  _: &str,
                  _: std::time::SystemTime,
                  _: std::time::SystemTime|
     -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        Err(fakes::fake_error())
    };
    let handler_ports = SetupHandlerPorts {
        state: rig.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fakes::fronts_over(Arc::new(fakes::FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(|_: &Path| Err(fakes::fake_error())),
        sandbox: None,
        host_probe: Some(ports),
        home_dir: None,
        fetch: None,
    };
    let argv: Vec<String> = [
        "--machine",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--actor",
        "human:op",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    let mut out = Vec::new();
    let status = setup_handler(&argv, &context, handler_ports, &mut out).unwrap();
    (status, String::from_utf8(out).unwrap())
}

#[test]
fn a2_flipped_byte_of_a_listed_version_is_refused_without_network() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let mut flipped = EXE.to_vec();
    flipped[3] ^= 1;
    let binary = npm_install(install.path(), &flipped, RG);
    name_release(install.path(), "0.163.0");
    let ports = ports(&rig, &keys, floor_for(&[install_identity("0.163.0")]));
    let report = probe(&rig, &ports, &binary, &["--confirm-unsigned-runtime"]);
    refused_with(&report, LAUNCH_UNVERIFIED, "binary_hash");
    let mut lines = Vec::new();
    assert_eq!(
        report.settle(&mut |line| lines.push(line.to_owned())),
        Some(3)
    );
    assert!(
        lines[0].contains("\"reasonCode\":\"runtime_probe_refused\""),
        "{lines:?}"
    );
    assert!(!ready(&rig));
    assert!(records(&rig).is_empty());
    assert!(
        !rig.root
            .path()
            .join("runtimes/local-admissions.json")
            .exists()
    );
    assert!(
        rig.fetch.calls().is_empty(),
        "a listed version is never re-admitted locally"
    );
}

#[test]
fn a3_newer_version_is_admitted_local_verified_on_npm_evidence() {
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    serve_npm_171(&rig, &keys, EXE);
    let ports = ports(&rig, &keys, other_floor());
    let report = probe(&rig, &ports, &binary, &[]);
    let result = only(&report);
    assert!(result.probed, "{report:?}");
    assert_eq!(result.admission, Some("local_verified"));
    assert_eq!(result.protocol_compatible, Some(true));
    assert!(ready(&rig));
    let kept = records(&rig);
    assert_eq!(kept.len(), 1);
    let record = &kept[0];
    assert_eq!(
        (record.runtime_id.as_str(), record.version.as_str()),
        ("openai.codex", "0.171.0")
    );
    assert_eq!(
        (record.os.as_str(), record.arch.as_str()),
        ("linux", "x86_64")
    );
    assert_eq!(record.admission, LocalKind::LocalVerified);
    assert_eq!(record.executable_sha256, sha(EXE));
    assert_eq!(record.helpers.len(), 3);
    assert_eq!(record.protocol_id, "openai.codex.app-server.v2");
    assert!(record.contract_digest.starts_with("sha256:"));
    let evidence = record.vendor_evidence.as_ref().unwrap();
    assert_eq!(evidence.npm_platform_version, "0.171.0-linux-x64");
    assert!(evidence.integrity.starts_with("sha512-"));
    assert_eq!(
        evidence.keyid,
        crate::app_entry::runtime_test_support::TEST_NPM_KEY
    );
    assert_eq!(record.data_dir_identity, rig.root.path().to_string_lossy());
    assert_eq!(record.actor, "human:op");
    assert!(record.confirmed_warning.is_none());
    assert_eq!(record.admitted_at, "1970-01-12T13:46:40Z");
    let calls = rig.isolated.calls();
    assert_eq!(
        calls
            .iter()
            .map(|(kind, _)| kind.as_str())
            .collect::<Vec<_>>(),
        ["version", "schema"]
    );
    // The probe launches the verified files: on Linux the private read-only
    // copy the record names, by its verified canonical path on Windows.
    #[cfg(target_os = "linux")]
    {
        let digest = record
            .snapshot
            .as_deref()
            .expect("the record names its copy");
        let copy = rig
            .root
            .path()
            .join("runtimes/snapshots")
            .join(digest)
            .join("bin/codex");
        assert!(
            calls
                .iter()
                .all(|(_, launch)| std::path::Path::new(launch) == copy),
            "{calls:?}"
        );
        assert_eq!(std::fs::read(&copy).unwrap(), EXE);
    }
    #[cfg(not(target_os = "linux"))]
    assert_eq!(record.snapshot, None);
    #[cfg(windows)]
    {
        let pinned = std::fs::canonicalize(&binary).unwrap();
        assert!(
            calls.iter().all(|(_, launch)| Path::new(launch) == pinned),
            "{calls:?}"
        );
    }
    assert!(
        report
            .notices
            .iter()
            .any(|line| line.contains("vendor's signature verified")
                && line.contains(" / ")
                && !line.contains("runtime_local_verified"))
    );

    let second = self::rig("codex-cli 0.171.0");
    std::fs::create_dir_all(second.root.path().join("runtimes")).unwrap();
    std::fs::copy(
        rig.root.path().join("runtimes/local-admissions.json"),
        second.root.path().join("runtimes/local-admissions.json"),
    )
    .unwrap();
    let second_ports = self::ports(&second, &keys, other_floor());
    let report = probe(&second, &second_ports, &binary, &[]);
    refused_with(
        &report,
        wefton_contracts::runtime_list::VENDOR_EVIDENCE_UNREACHABLE,
        "vendor_evidence",
    );
    assert!(!ready(&second));
    assert_eq!(second.fetch.calls(), [REGISTRY_171]);
}

#[test]
fn a3_tarball_content_mismatch_is_vendor_evidence_failed() {
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    serve_npm_171(&rig, &keys, b"another executable");
    let report = probe(&rig, &ports(&rig, &keys, other_floor()), &binary, &[]);
    refused_with(&report, "runtime_vendor_evidence_failed", "vendor_evidence");
    assert!(records(&rig).is_empty() && !ready(&rig));
}

#[test]
fn a5_schema_mismatch_is_refused_even_with_evidence_and_the_flag() {
    let rig = rig("codex-cli 0.171.0");
    *rig.isolated.dump.lock().unwrap() = Some(dump_without_read_path(dump_0_171()));
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    serve_npm_171(&rig, &keys, EXE);
    let report = probe(
        &rig,
        &ports(&rig, &keys, other_floor()),
        &binary,
        &["--confirm-unsigned-runtime"],
    );
    refused_with(&report, SCHEMA_UNREVIEWED, "protocol");
    let result = only(&report);
    assert_eq!(result.protocol_compatible, Some(false));
    assert_eq!(
        result.protocol_mismatch,
        ["v2/AgentMessageDeltaNotification.json#/delta: string vs missing"]
    );
    let json = result.json().to_string();
    assert!(json.contains("\"protocolCompatible\":false"), "{json}");
    assert!(json.contains("\"protocolMismatch\":["), "{json}");
    assert!(json.contains("\"messageZh\":"), "{json}");
    assert!(records(&rig).is_empty() && !ready(&rig));
}

/// A runtime whose vendor publishes no evidence and that has no trust
/// policy (the reviewed Codex policy is dropped, so the block alone decides).
fn unsigned_floor() -> ListDocument {
    let mut floor = other_floor();
    floor.clis[0].vendor_evidence_kind = EvidenceKind::None;
    floor.policies.clear();
    floor
}

#[test]
fn a6_unsigned_vendor_needs_one_confirmation_per_file() {
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let ports = ports(&rig, &keys, unsigned_floor());
    let report = probe(&rig, &ports, &binary, &[]);
    refused_with(&report, CONFIRMATION_REQUIRED, "confirm_unsigned_runtime");
    assert!(
        only(&report)
            .message
            .as_deref()
            .unwrap()
            .contains(&sha(EXE))
    );
    assert!(!ready(&rig));

    let report = probe(&rig, &ports, &binary, &["--confirm-unsigned-runtime"]);
    assert_eq!(
        only(&report).admission,
        Some("user_confirmed"),
        "{report:?}"
    );
    let kept = records(&rig);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].admission, LocalKind::UserConfirmed);
    assert!(kept[0].vendor_evidence.is_none());
    let (warning, _) = reason_text(
        USER_CONFIRMED,
        &TextArgs {
            runtime_id: "openai.codex",
            version: "0.171.0",
            os: "linux",
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(kept[0].confirmed_warning.as_deref(), Some(warning.as_str()));
    assert!(ready(&rig));

    let report = probe(&rig, &ports, &binary, &[]);
    assert_eq!(
        only(&report).admission,
        Some("user_confirmed"),
        "{report:?}"
    );
    assert_eq!(records(&rig).len(), 1);
    let mut flipped = EXE.to_vec();
    flipped[5] ^= 1;
    std::fs::write(&binary, &flipped).unwrap();
    let report = probe(&rig, &ports, &binary, &[]);
    refused_with(&report, CONFIRMATION_REQUIRED, "confirm_unsigned_runtime");
    assert!(
        rig.fetch.calls().is_empty(),
        "an unsigned vendor is never fetched"
    );
}

/// Name project network settings in the fixture state: the
/// community-runtime confirmation must not depend on them. Admission is
/// machine-wide and names no project.
fn project_networks(rig: &Rig, rows: &[(&str, &str)]) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    for (id, network) in rows {
        let mut sandbox = std::collections::BTreeMap::new();
        sandbox.insert(
            "network".to_owned(),
            JsonValue::String((*network).to_owned()),
        );
        let mut policy = std::collections::BTreeMap::new();
        policy.insert("sandbox".to_owned(), JsonValue::Object(sandbox));
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("policy".to_owned(), JsonValue::Object(policy));
        rig.state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: (*id).into(),
                    fields,
                },
            )
            .unwrap();
    }
}

fn confirmation_text(report: &HostProbeReport) -> (&str, &str) {
    let result = only(report);
    assert_eq!(
        result.reason.as_deref(),
        Some(CONFIRMATION_REQUIRED),
        "{report:?}"
    );
    assert_eq!(result.field.as_deref(), Some("confirm_unsigned_runtime"));
    let en = result.message.as_deref().unwrap();
    let zh = result.message_zh.as_deref().unwrap();
    assert!(
        !en.contains('\n') && !zh.contains('\n'),
        "one bilingual line"
    );
    assert!(!en.is_empty() && !zh.is_empty(), "{report:?}");
    (en, zh)
}

#[test]
fn community_confirmation_states_reads_and_declared_destinations() {
    let keys = TestKeys::new();
    let sends_en = "It declares it can send data anywhere on the network. Whether it can reach them is decided by each project's network setting (full or none); a project set to none blocks them.";
    let sends_zh = "它宣告可向網路上的任何地方傳送資料。是否可到達由各專案的網路設定（完整或無）決定；設為無的專案會阻擋它們。";
    // No rows, one full, one none, and mixed full plus none: the
    // confirmation is identical and names no project.
    let fixtures: Vec<Vec<(&str, &str)>> = vec![
        vec![],
        vec![("project-full", "full")],
        vec![("project-none", "none")],
        vec![("project-full", "full"), ("project-none", "none")],
    ];
    let mut seen = Vec::new();
    for rows in &fixtures {
        let fixture = rig("codex-cli 0.171.0");
        project_networks(&fixture, rows);
        let install = tempfile::tempdir().unwrap();
        let binary = npm_install(install.path(), EXE, RG);
        let fixture_ports = ports(&fixture, &keys, unsigned_floor());
        let report = probe(&fixture, &fixture_ports, &binary, &[]);
        let (en, zh) = confirmation_text(&report);
        assert!(
            en.contains("read its workspace files and the login store"),
            "{en}"
        );
        assert!(zh.contains("工作區檔案和登入存放區"), "{zh}");
        assert!(en.contains(sends_en), "{en}");
        assert!(zh.contains(sends_zh), "{zh}");
        for banned in [
            "Under the project's",
            "project-full",
            "project-none",
            "project-fixture",
        ] {
            assert!(!en.contains(banned), "{en}");
            assert!(!zh.contains(banned), "{zh}");
        }
        seen.push((en.to_owned(), zh.to_owned()));
    }
    for pair in &seen {
        assert_eq!(pair, &seen[0], "the confirmation names no project row");
    }

    // The confirmation given admits with the same scope in both languages.
    let confirmed = rig("codex-cli 0.171.0");
    project_networks(&confirmed, &[("project-full", "full")]);
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let confirmed_ports = ports(&confirmed, &keys, unsigned_floor());
    let report = probe(
        &confirmed,
        &confirmed_ports,
        &binary,
        &["--confirm-unsigned-runtime"],
    );
    assert_eq!(
        only(&report).admission,
        Some("user_confirmed"),
        "{report:?}"
    );
    assert!(
        report.notices.iter().any(|line| line
            .contains("read its workspace files and the login store")
            && line.contains("工作區檔案和登入存放區")
            && line.contains(sends_en)
            && line.contains(sends_zh)),
        "the kept confirmation carries the scope: {:?}",
        report.notices
    );
}

#[cfg(target_os = "linux")]
const LAUNCH_PROJECT: &str = "project_11111111111111111111111111111111";
#[cfg(target_os = "linux")]
const LAUNCH_AGENT: &str = "agent_11111111111111111111111111111111";

/// A project and agent row so the production launch gate can run: the
/// signed-row probe test launches through it after the installed file
/// changes.
#[cfg(target_os = "linux")]
fn seed_launch_agent(rig: &Rig) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    let text = |value: &str| JsonValue::String(value.into());
    rig.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: LAUNCH_PROJECT.into(),
                fields: [("name".to_string(), text("project"))]
                    .into_iter()
                    .collect(),
            },
        )
        .unwrap();
    let fields: std::collections::BTreeMap<String, JsonValue> = [
        ("projectId", text(LAUNCH_PROJECT)),
        ("runtimePluginId", text("openai.codex")),
        ("role", text("worker")),
        ("modelId", text("model")),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    rig.state
        .project_store(LAUNCH_PROJECT)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: LAUNCH_AGENT.into(),
                fields,
            },
        )
        .unwrap();
}

#[cfg(target_os = "linux")]
fn launch_scope() -> wefton_execution_ports::transport::LaunchScope {
    use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
    LaunchScope {
        project_id: LAUNCH_PROJECT.into(),
        agent_id: LAUNCH_AGENT.into(),
        session_id: "session".into(),
        mode: RuntimeWriteAccess::Write,
    }
}

#[cfg(target_os = "linux")]
#[test]
fn signed_row_probe_launches_from_the_private_snapshot() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let ports = ports(&rig, &keys, floor_for(&[install_identity("0.163.0")]));
    let report = probe(&rig, &ports, &binary, &[]);
    let result = only(&report);
    assert!(result.probed, "{report:?}");
    assert_eq!(result.admission, Some("signed"));
    assert!(ready(&rig));
    // The probe ran from the private copy, not the installed files.
    let entry = wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem())
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == "openai.codex")
        .expect("ready entry");
    let path = std::path::PathBuf::from(entry.path.expect("ready path"));
    assert!(
        path.to_str()
            .is_some_and(|path| path.contains("runtimes/snapshots")),
        "the runtime runs from the snapshot: {}",
        path.display()
    );
    assert_eq!(std::fs::read(&path).unwrap(), EXE);
    // A byte changed in the installed file after admission does not reach
    // the launched copy.
    let mut tampered = EXE.to_vec();
    tampered[3] ^= 1;
    std::fs::write(&binary, &tampered).unwrap();
    assert!(std::fs::read(&binary).unwrap() != EXE);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        EXE,
        "the launched copy still holds the verified bytes"
    );
    // The production launch after the change still runs the verified
    // copy: the launch gate re-pins the ready record, not the installed
    // file.
    seed_launch_agent(&rig);
    let mut launch_ports = ports;
    launch_ports.registry = vec![(&install_identity("0.163.0")).into()];
    let calls_before = rig.isolated.calls().len();
    crate::app_entry::launch_probe::LaunchProbe::new(
        rig.state.clone(),
        Arc::new(fakes::FrozenClock(
            UNIX_EPOCH + Duration::from_secs(1_000_000),
        )),
        launch_ports,
    )
    .ensure(&launch_scope(), "openai.codex")
    .unwrap();
    let calls = rig.isolated.calls();
    assert_eq!(
        calls.len(),
        calls_before + 1,
        "the launch runs after the change: {calls:?}"
    );
    let rows = rig
        .state
        .project_store(LAUNCH_PROJECT)
        .unwrap()
        .list("runtime-probes", &|_| true)
        .unwrap();
    assert_eq!(rows.len(), 1, "one project row");
    let launched = match rows[0].fields.get("binaryPath") {
        Some(wefton_foundation::core_error::JsonValue::String(path)) => path.clone(),
        other => panic!("binaryPath: {other:?}"),
    };
    assert!(
        launched.contains("runtimes/snapshots"),
        "ensure runs the private snapshot: {launched}"
    );
    assert_eq!(std::fs::read(&launched).unwrap(), EXE);
}

#[cfg(target_os = "linux")]
#[test]
fn signed_row_copy_mismatch_refuses_with_one_bilingual_line() {
    let rig = rig("codex-cli 0.163.0");
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let floor = floor_for(&[install_identity("0.163.0")]);
    let block = &floor.clis[0];
    let pinned = crate::app_entry::host_admission::verify_signed_closure(
        block,
        &binary,
        &sha(EXE),
        "linux",
        "x86_64",
        None,
    )
    .expect("signed row verifies")
    .expect("signed row present");
    let closure = crate::app_entry::host_admission::CheckedClosure::bind_executable(
        Some(pinned),
        &binary,
        &sha(EXE),
    )
    .expect("executable binds");
    // The installed helper changes after verification, before the copy.
    std::fs::write(install.path().join("codex-path/rg"), b"changed").unwrap();
    let refused = super::take_signed_snapshot(
        rig.state.as_ref(),
        "openai.codex",
        block,
        &sha(EXE),
        "linux",
        "x86_64",
        &closure,
    )
    .err()
    .expect("mismatch refuses");
    assert_eq!(
        refused.reason.as_deref(),
        Some(HELPER_UNVERIFIED),
        "{refused:?}"
    );
    let en = refused.message.as_deref().expect("English line");
    let zh = refused.message_zh.as_deref().expect("Chinese line");
    assert!(
        !en.contains('\n') && !zh.contains('\n'),
        "one bilingual line"
    );
    assert!(en.contains("codex-path/rg"), "{en}");
    assert!(zh.contains("codex-path/rg"), "{zh}");
    assert!(zh.chars().any(|c| (c as u32) > 0x2E80), "{zh}");
}

/// ACCEPTANCE: a helper changed after verification, before the.
/// snapshot copy reads it, refuses through the probe entry with one
/// bilingual line naming the file.
#[cfg(target_os = "linux")]
#[test]
fn signed_row_copy_mismatch_refuses_through_the_probe_entry() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    // The updater rewrites the installed helper after verification,
    // before the snapshot copy reads it.
    let helper = install.path().join("codex-path/rg");
    let raced = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = raced.clone();
    super::between_verify_and_copy::set(move || {
        if !flag.get() {
            std::fs::write(&helper, b"changed").unwrap();
            flag.set(true);
        }
    });
    let report = probe(
        &rig,
        &ports(&rig, &keys, floor_for(&[install_identity("0.163.0")])),
        &binary,
        &[],
    );
    super::between_verify_and_copy::clear();
    assert!(
        raced.get(),
        "the helper changed between verification and the copy"
    );
    let result = only(&report);
    assert!(!result.probed, "{report:?}");
    assert_eq!(
        result.reason.as_deref(),
        Some(HELPER_UNVERIFIED),
        "{report:?}"
    );
    assert_eq!(result.field.as_deref(), Some("codex-path/rg"), "{report:?}");
    let en = result.message.as_deref().expect("English line");
    let zh = result.message_zh.as_deref().expect("Chinese line");
    assert!(
        !en.contains('\n') && !zh.contains('\n'),
        "one bilingual line"
    );
    assert!(en.contains("codex-path/rg"), "{en}");
    assert!(zh.contains("codex-path/rg"), "{zh}");
    assert!(zh.chars().any(|c| (c as u32) > 0x2E80), "{zh}");
    assert!(!ready(&rig), "a refused copy admits nothing");
}

#[test]
fn a7_version_below_the_minimum_is_refused_with_the_flag() {
    let rig = rig("codex-cli 0.160.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    name_release(install.path(), "0.160.0");
    for floor in [other_floor(), unsigned_floor()] {
        let report = probe(
            &rig,
            &ports(&rig, &keys, floor),
            &binary,
            &["--confirm-unsigned-runtime"],
        );
        refused_with(&report, VERSION_DOWNGRADE, "version");
    }
    assert!(records(&rig).is_empty() && !ready(&rig));
}

#[test]
fn a8_helper_mismatch_is_refused() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, b"another rg");
    let report = probe(
        &rig,
        &ports(&rig, &keys, floor_for(&[install_identity("0.163.0")])),
        &binary,
        &[],
    );
    refused_with(&report, HELPER_UNVERIFIED, "rg");
    assert!(!ready(&rig));
}

#[test]
fn unknown_protocol_is_reported_and_binary_mismatch_has_bilingual_text() {
    let rig = rig("codex-cli 0.999.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let mut floor = floor_for(&[install_identity("0.163.0")]);
    let mut unknown = floor.clis[0].clone();
    unknown.runtime_id = "example.unknown".into();
    unknown.protocol_id = "example.unknown.v1".into();
    floor.clis.push(unknown);
    let report = probe(&rig, &ports(&rig, &keys, floor), &binary, &[]);
    assert_eq!(report.results.len(), 2);
    for result in &report.results {
        assert!(result.message.is_some());
        assert!(result.message_zh.is_some());
    }
    assert_eq!(report.results[0].reason.as_deref(), Some(LAUNCH_UNVERIFIED));
    assert_eq!(report.results[1].reason.as_deref(), Some(SCHEMA_UNREVIEWED));
    assert_eq!(report.results[1].protocol_compatible, Some(false));
}

#[test]
fn missing_machine_identity_refuses_local_admission() {
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let mut ports = ports(&rig, &keys, other_floor());
    ports.list.machine_id = None;
    let report = probe(&rig, &ports, &binary, &[]);
    refused_with(&report, LAUNCH_UNVERIFIED, "machine_id");
    assert!(!ready(&rig));
    assert!(records(&rig).is_empty());
    assert!(rig.fetch.calls().is_empty());
}

#[test]
fn a8_missing_npm_helper_is_refused() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    std::fs::remove_file(
        binary
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("codex-path/rg"),
    )
    .unwrap();
    let report = probe(
        &rig,
        &ports(&rig, &keys, floor_for(&[install_identity("0.163.0")])),
        &binary,
        &[],
    );
    refused_with(&report, HELPER_UNVERIFIED, "rg");
    assert!(!ready(&rig));
}

#[test]
fn a9_every_rejected_list_keeps_the_previous_cache_byte_identical() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let floor = other_floor();
    let mut newer = floor.clone();
    let mut row = newer.clis[0].versions[0].clone();
    row.version = "0.171.0".into();
    newer.clis[0].versions.push(row.clone());
    let url = "file:///list.json";
    let mut inputs = list_inputs(floor.clone(), &keys, rig.fetch.clone());
    inputs.source = Some(url.into());
    rig.fetch.serve(url, keys.envelope(&newer));
    let loaded = refresh_list(&inputs, rig.state.as_ref());
    assert_eq!(loaded.source.as_str(), "fetched");
    let cache = || {
        rig.state
            .store()
            .get("runtime-lists", "current")
            .unwrap()
            .unwrap()
    };
    let kept = cache();

    let mut bad_signature: serde_json::Value =
        serde_json::from_slice(&keys.envelope(&newer)).unwrap();
    bad_signature["signature"] = crate::app_entry::runtime_test_support::b64(&[0u8; 64]).into();
    let mut lowered = newer.clone();
    lowered.clis[0].min_version = "0.100.0".into();
    let mut dropped = newer.clone();
    dropped.clis[0].versions.remove(0);
    let mut duplicate = newer.clone();
    duplicate.clis[0].versions.push(row);
    let payload = wefton_contracts::runtime_list::document::render_document(&newer);
    for bad in [
        serde_json::to_vec(&bad_signature).unwrap(),
        keys.envelope_bytes(&payload, "unknown-key"),
        keys.envelope(&lowered),
        keys.envelope(&dropped),
        keys.envelope(&duplicate),
    ] {
        rig.fetch.serve(url, bad);
        let loaded = refresh_list(&inputs, rig.state.as_ref());
        assert_eq!(
            loaded.notice.as_ref().map(|(reason, _)| *reason),
            Some(LIST_REJECTED)
        );
        assert_eq!(loaded.source.as_str(), "cached");
        assert!(
            loaded.merged.clis[0]
                .row_by_version("0.171.0", "linux", "x86_64")
                .unwrap()
                .is_some()
        );
        assert_eq!(cache(), kept, "the cache is byte-identical");
    }
}

#[test]
fn refresh_unverifiable_cache_or_sequence_admits_nothing() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let inputs = list_inputs(other_floor(), &keys, rig.fetch.clone());
    let runtimes = rig.root.path().join("runtimes");
    std::fs::create_dir_all(&runtimes).unwrap();
    std::fs::write(runtimes.join("runtime-list.json"), b"corrupt cache").unwrap();
    let loaded = refresh_list(&inputs, rig.state.as_ref());
    assert!(
        loaded.merged.clis.is_empty(),
        "an unverifiable cache must admit nothing: {loaded:?}"
    );
    std::fs::remove_file(runtimes.join("runtime-list.json")).unwrap();
    std::fs::write(runtimes.join("runtime-list.seq"), b"not-a-sequence").unwrap();
    let loaded = refresh_list(&inputs, rig.state.as_ref());
    assert!(
        loaded.merged.clis.is_empty(),
        "an unreadable sequence must admit nothing: {loaded:?}"
    );
}

#[test]
fn a10_host_probe_port_is_never_called_and_both_reads_are_isolated() {
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let report = probe(
        &rig,
        &ports(&rig, &keys, unsigned_floor()),
        &binary,
        &["--confirm-unsigned-runtime"],
    );
    assert!(only(&report).probed, "{report:?}");
    let kinds: Vec<String> = rig
        .isolated
        .calls()
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(kinds, ["version", "schema"]);
}

fn resolved(
    rig: &Rig,
    keys: &TestKeys,
    floor: ListDocument,
) -> Result<
    wefton_contracts::runtime_list::resolve::ResolvedIdentity,
    wefton_contracts::runtime_list::resolve::Refusal,
> {
    crate::app_entry::runtime_launch::resolve_admitted(
        rig.state.as_ref(),
        &rig.root.path().to_string_lossy(),
        &list_inputs(floor, keys, rig.fetch.clone()),
        "openai.codex",
        std::time::SystemTime::now(),
    )
}

fn admit_local(rig: &Rig, keys: &TestKeys, binary: &Path) {
    serve_npm_171(rig, keys, EXE);
    let report = probe(rig, &ports(rig, keys, other_floor()), binary, &[]);
    assert_eq!(
        only(&report).admission,
        Some("local_verified"),
        "{report:?}"
    );
}

#[test]
fn a4_a_signed_row_supersedes_the_local_record_at_launch() {
    use wefton_contracts::runtime_list::resolve::AdmissionKind;
    let rig = rig("codex-cli 0.171.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    admit_local(&rig, &keys, &binary);
    let local = resolved(&rig, &keys, other_floor()).unwrap();
    assert_eq!(local.admission, AdmissionKind::LocalVerified);
    assert_eq!(local.version, "0.171.0");

    let mut newer = other_floor();
    let mut row = newer.clis[0].versions[0].clone();
    row.version = "0.171.0".into();
    row.platforms[0].npm_platform_version = Some("0.171.0-linux-x64".into());
    row.platforms[0].executable.sha256 = sha(b"the vendor's build");
    newer.clis[0].versions.push(row.clone());
    write_cache(rig.state.filesystem(), &keys.envelope(&newer)).unwrap();
    let refusal = resolved(&rig, &keys, other_floor()).unwrap_err();
    assert_eq!(
        (refusal.reason, refusal.field.as_str()),
        (LAUNCH_UNVERIFIED, "binary_hash")
    );

    let mut same = other_floor();
    row.platforms[0].executable.sha256 = sha(EXE);
    same.clis[0].versions.push(row);
    write_cache(rig.state.filesystem(), &keys.envelope(&same)).unwrap();
    let signed = resolved(&rig, &keys, other_floor()).unwrap();
    assert_eq!(signed.admission, AdmissionKind::Signed);
    assert_eq!(signed.version, "0.171.0");
}

#[test]
fn a13_launch_identity_resolves_floor_rows_and_local_records_only_on_their_data_dir() {
    use wefton_contracts::runtime_list::resolve::AdmissionKind;
    use wefton_transports::runtime_identity::identity_from_resolved;
    let rig1 = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let floor = floor_for(&[install_identity("0.163.0")]);
    let report = probe(&rig1, &ports(&rig1, &keys, floor.clone()), &binary, &[]);
    assert!(only(&report).probed, "{report:?}");
    let signed = resolved(&rig1, &keys, floor.clone()).unwrap();
    assert_eq!(signed.admission, AdmissionKind::Signed);
    assert_eq!(identity_from_resolved(&signed), install_identity("0.163.0"));

    let rig2 = rig("codex-cli 0.171.0");
    admit_local(&rig2, &keys, &binary);
    let local = identity_from_resolved(&resolved(&rig2, &keys, other_floor()).unwrap());
    assert_eq!(
        (local.runtime_version, local.binary_hash),
        ("0.171.0", sha(EXE).as_str())
    );
    assert_eq!(local.linux_rg_hash, sha(RG));
    assert_eq!(local.schema_hash, reviewed_codex_identity().schema_hash);

    let other = crate::app_entry::runtime_launch::resolve_admitted(
        rig2.state.as_ref(),
        "/some/other/data-dir",
        &list_inputs(other_floor(), &keys, rig2.fetch.clone()),
        "openai.codex",
        std::time::SystemTime::now(),
    )
    .unwrap_err();
    assert_eq!(
        (other.reason, other.field.as_str()),
        (LAUNCH_UNVERIFIED, "binary_hash")
    );
    let unresolved = crate::app_entry::runtime_launch::admitted_identity_with(
        rig2.state.as_ref(),
        "/some/other/data-dir",
        &list_inputs(other_floor(), &keys, rig2.fetch.clone()),
    );
    assert_eq!(unresolved.binary_hash, "");
    assert_eq!(rig2.fetch.calls(), [REGISTRY_171, TARBALL_171]);
}

#[test]
fn a12_maintenance_refresh_from_a_file_source() {
    use wefton_maintenance::ops_maintenance::RuntimeListRefresh;
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let floor = other_floor();
    let mut newer = floor.clone();
    let mut row = newer.clis[0].versions[0].clone();
    row.version = "0.171.0".into();
    newer.clis[0].versions.push(row);
    let source = tempfile::tempdir().unwrap();
    let list = source.path().join("list.json");
    std::fs::write(&list, keys.envelope(&newer)).unwrap();
    let fetch = Arc::new(crate::app_entry::runtime_fetch::HostFetch::new(
        Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
        rig.root.path().join("runtimes"),
    ));
    let mut inputs = list_inputs(floor.clone(), &keys, fetch.clone());
    inputs.source = Some(format!("file://{}", list.display()));
    let refresh = crate::app_entry::runtime_fetch::MaintenanceListRefresh::new(
        inputs.clone(),
        rig.state.clone(),
    );
    assert_eq!(refresh.refresh(rig.root.path()), None);
    let cache = || {
        rig.state
            .store()
            .get("runtime-lists", "current")
            .unwrap()
            .unwrap()
    };
    let kept = cache();
    let cached = refresh_list(
        &list_inputs(floor.clone(), &keys, fetch.clone()),
        rig.state.as_ref(),
    );
    assert!(
        cached.merged.clis[0]
            .row_by_version("0.171.0", "linux", "x86_64")
            .unwrap()
            .is_some()
    );

    let mut lowered = newer.clone();
    lowered.clis[0].min_version = "0.100.0".into();
    std::fs::write(&list, keys.envelope(&lowered)).unwrap();
    // A look that just happened is not repeated, even when the bytes
    // changed underneath: the cached list keeps serving.
    assert_eq!(refresh.refresh(rig.root.path()), None);
    // A lost look file restarts the count, so the next refresh looks.
    std::fs::remove_file(rig.root.path().join("runtimes").join("runtime-look.json")).unwrap();
    let warning = refresh
        .refresh(rig.root.path())
        .expect("a rejected list warns");
    assert_eq!(
        (warning.step.as_str(), warning.code.as_str()),
        ("runtime_list", LIST_REJECTED)
    );
    assert_eq!(warning.reason.as_deref(), Some(LIST_REJECTED));
    assert!(
        warning
            .message
            .starts_with("maintenance: runtime list cached: runtime_list_rejected")
    );
    assert_eq!(cache(), kept, "the cache is byte-identical");

    let quiet = crate::app_entry::runtime_fetch::MaintenanceListRefresh::new(
        list_inputs(floor, &keys, fetch),
        rig.state.clone(),
    );
    assert_eq!(quiet.refresh(rig.root.path()), None);
    assert_eq!(cache(), kept);
}

#[test]
fn closure_helper_in_codex_path_resolves_without_package_marker() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    let codex_path = root.path().join("codex-path");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&codex_path).unwrap();
    std::fs::write(bin.join("codex.exe"), EXE).unwrap();
    std::fs::write(codex_path.join("rg.exe"), RG).unwrap();
    let resolved = super::super::host_admission::helper_path(
        &bin.join("codex.exe"),
        "bin/codex.exe",
        "codex-path/rg.exe",
    );
    assert_eq!(resolved, Some(codex_path.join("rg.exe")));
}

#[test]
fn closure_missing_helper_is_refused() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("codex.exe");
    std::fs::write(&exe, EXE).unwrap();
    let block = CliBlock {
        runtime_id: "openai.codex".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        min_version: "0.1.0".into(),
        vendor_evidence_kind: EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@openai/codex".into()),
        versions: vec![VersionRow {
            version: "0.1.0".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                egress_hosts: Vec::new(),
                os: "windows".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "bin/codex.exe".into(),
                    sha256: sha(EXE),
                },
                helpers: vec![HelperEntry {
                    name: "rg".into(),
                    relpath: "codex-path/rg.exe".into(),
                    sha256: sha(RG),
                    gates_nested_sandbox_off: false,
                }],

                replaces: None,
            }],
        }],
    };
    let err = super::super::host_admission::verify_signed_closure(
        &block,
        &exe,
        &sha(EXE),
        "windows",
        "x86_64",
        None,
    )
    .unwrap_err();
    assert_eq!(err.reason, HELPER_UNVERIFIED);
}

#[test]
fn closure_alternate_layout_and_symlink_are_refused() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };
    let make_block = || CliBlock {
        runtime_id: "openai.codex".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        min_version: "0.1.0".into(),
        vendor_evidence_kind: EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@openai/codex".into()),
        versions: vec![VersionRow {
            version: "0.1.0".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                egress_hosts: Vec::new(),
                os: "windows".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "bin/codex.exe".into(),
                    sha256: sha(EXE),
                },
                helpers: vec![HelperEntry {
                    name: "rg".into(),
                    relpath: "codex-path/rg.exe".into(),
                    sha256: sha(RG),
                    gates_nested_sandbox_off: false,
                }],

                replaces: None,
            }],
        }],
    };
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("codex.exe");
    std::fs::write(&exe, EXE).unwrap();
    let err = super::super::host_admission::verify_signed_closure(
        &make_block(),
        &exe,
        &sha(EXE),
        "windows",
        "x86_64",
        None,
    )
    .unwrap_err();
    assert_eq!(err.reason, HELPER_UNVERIFIED);
    std::fs::create_dir_all(root.path().join("codex-path")).unwrap();
    std::fs::write(root.path().join("codex-path/rg.exe"), RG).unwrap();
    assert!(
        super::super::host_admission::verify_signed_closure(
            &make_block(),
            &exe,
            &sha(EXE),
            "windows",
            "x86_64",
            None,
        )
        .unwrap()
        .is_some()
    );
    #[cfg(unix)]
    {
        let target = root.path().join("elsewhere-rg");
        std::fs::write(&target, RG).unwrap();
        std::fs::remove_file(root.path().join("codex-path/rg.exe")).unwrap();
        std::os::unix::fs::symlink(&target, root.path().join("codex-path/rg.exe")).unwrap();
        let err = super::super::host_admission::verify_signed_closure(
            &make_block(),
            &exe,
            &sha(EXE),
            "windows",
            "x86_64",
            None,
        )
        .unwrap_err();
        assert_eq!(err.reason, HELPER_UNVERIFIED);
    }
}

#[test]
fn closure_wrong_location_copy_is_refused() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };
    let block = CliBlock {
        runtime_id: "openai.codex".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        min_version: "0.1.0".into(),
        vendor_evidence_kind: EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@openai/codex".into()),
        versions: vec![VersionRow {
            version: "0.1.0".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                egress_hosts: Vec::new(),
                os: "windows".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "bin/codex.exe".into(),
                    sha256: sha(EXE),
                },
                helpers: vec![HelperEntry {
                    name: "rg".into(),
                    relpath: "codex-path/rg.exe".into(),
                    sha256: sha(RG),
                    gates_nested_sandbox_off: false,
                }],

                replaces: None,
            }],
        }],
    };
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("codex.exe");
    std::fs::write(&exe, EXE).unwrap();
    std::fs::write(bin.join("rg.exe"), RG).unwrap();
    let err = super::super::host_admission::verify_signed_closure(
        &block,
        &exe,
        &sha(EXE),
        "windows",
        "x86_64",
        None,
    )
    .unwrap_err();
    assert_eq!(err.reason, HELPER_UNVERIFIED);
    std::fs::create_dir_all(root.path().join("codex-path")).unwrap();
    std::fs::write(root.path().join("codex-path/rg.exe"), RG).unwrap();
    assert!(
        super::super::host_admission::verify_signed_closure(
            &block,
            &exe,
            &sha(EXE),
            "windows",
            "x86_64",
            None,
        )
        .unwrap()
        .is_some()
    );
}

#[test]
fn closure_pins_recheck_refuses_replaced_helper() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };
    let block = CliBlock {
        runtime_id: "openai.codex".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        min_version: "0.1.0".into(),
        vendor_evidence_kind: EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@openai/codex".into()),
        versions: vec![VersionRow {
            version: "0.1.0".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                egress_hosts: Vec::new(),
                os: "windows".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "bin/codex.exe".into(),
                    sha256: sha(EXE),
                },
                helpers: vec![HelperEntry {
                    name: "rg".into(),
                    relpath: "codex-path/rg.exe".into(),
                    sha256: sha(RG),
                    gates_nested_sandbox_off: false,
                }],

                replaces: None,
            }],
        }],
    };
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(root.path().join("codex-path")).unwrap();
    let exe = bin.join("codex.exe");
    std::fs::write(&exe, EXE).unwrap();
    let helper = root.path().join("codex-path/rg.exe");
    std::fs::write(&helper, RG).unwrap();
    let pins = super::super::host_admission::verify_signed_closure(
        &block,
        &exe,
        &sha(EXE),
        "windows",
        "x86_64",
        None,
    )
    .unwrap()
    .expect("signed closure must pin its helpers");
    assert!(pins.recheck().is_ok());
    if std::fs::write(&helper, b"replaced helper bytes").is_ok() {
        let err = pins.recheck().unwrap_err();
        assert_eq!(err.reason, HELPER_UNVERIFIED);
    } else {
        assert!(
            pins.recheck().is_ok(),
            "a write refused by the held handle must leave the pinned helper valid"
        );
    }
}

#[cfg(unix)]
#[test]
fn pin_refuses_symlinked_binary_path() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("real-codex");
    std::fs::write(&target, EXE).unwrap();
    let link = root.path().join("codex");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_eq!(
        super::super::host_pin::pin(&link).err(),
        Some(super::super::host_pin::CHANGED)
    );
    assert!(super::super::host_pin::pin(&target).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn fresh_catalogue_launch_keeps_the_checked_file_when_its_path_is_replaced() {
    use super::super::{n01_compose::discovery_capture, runtime_snapshot::snapshots_dir};
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_feature_ports::plugins::ManifestEntry;

    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let snapshots = snapshots_dir(&data);
    std::fs::create_dir_all(&snapshots).unwrap();
    let path = snapshots.join("runtime");
    std::fs::write(&path, EXE).unwrap();
    let entry = ManifestEntry {
        id: "meta.muse".into(),
        state: PluginState::Ready,
        path: Some(path.to_str().unwrap().into()),
        plugin_version: "1.0.0".into(),
        digest: sha(EXE),
        command: None,
        serve: false,
        report_tested_at: None,
        report_status: None,
        fixture: true,
        manifest: wefton_foundation::core_error::JsonValue::Null,
    };
    let (launch, _held) = discovery_capture().hold_runtime(&data, &entry).unwrap();
    let replacement = snapshots.join("replacement");
    std::fs::write(&replacement, b"other runtime").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert_eq!(std::fs::read(launch).unwrap(), EXE);
}

#[cfg(target_os = "linux")]
#[test]
fn pin_refuses_windows_program_where_interop_is_mounted() {
    if !wefton_isolation_backends::wsl::windows_interop_active() {
        eprintln!("SKIP windows-binary pin test: no WSLInterop rule on this host");
        return;
    }
    // Deliberately no .exe name: the decision is the MZ magic plus the
    // mounted interop rule, never the spelling.
    let root = tempfile::tempdir().unwrap();
    let shim = root.path().join("codex");
    std::fs::write(&shim, b"MZfake-windows-header").unwrap();
    assert_eq!(
        super::super::host_pin::pin(&shim).err(),
        Some(super::super::host_pin::WINDOWS)
    );
    let native = root.path().join("native-codex");
    std::fs::write(&native, EXE).unwrap();
    assert!(super::super::host_pin::pin(&native).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn probe_refuses_windows_program_before_anything_runs() {
    if !wefton_isolation_backends::wsl::windows_interop_active() {
        eprintln!("SKIP windows-binary probe test: no WSLInterop rule on this host");
        return;
    }
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), b"MZfake-windows-header", RG);
    let ports = ports(&rig, &keys, floor_for(&[install_identity("0.163.0")]));
    let report = probe(&rig, &ports, &binary, &[]);
    refused_with(&report, "runtime_binary_windows", "binary");
    let result = only(&report);
    let message = result.message.as_deref().unwrap_or_default();
    assert!(message.contains("Windows program"), "{message}");
    assert!(
        message.contains(&binary.to_string_lossy().into_owned()),
        "the refusal names the path: {message}"
    );
    assert!(
        result
            .message_zh
            .as_deref()
            .is_some_and(|zh| !zh.is_ascii()),
        "{report:?}"
    );
    assert!(
        rig.isolated.calls().is_empty(),
        "a Windows program must never execute: {:?}",
        rig.isolated.calls()
    );
    assert!(!ready(&rig));
}

#[test]
fn launch_refuses_cache_rolled_back_below_sequence_watermark() {
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let floor = floor_for(&[install_identity("0.163.0")]);
    let report = probe(&rig, &ports(&rig, &keys, floor.clone()), &binary, &[]);
    assert!(only(&report).probed, "{report:?}");
    assert!(ready(&rig));
    let fs = rig.state.filesystem();
    let mut doc8 = floor.clone();
    doc8.sequence = 8;
    write_cache(fs, &keys.envelope(&doc8)).unwrap();
    write_sequence(fs, 8).unwrap();
    assert!(resolved(&rig, &keys, floor.clone()).is_ok());
    let mut doc7 = floor.clone();
    doc7.sequence = 7;
    write_cache(fs, &keys.envelope(&doc7)).unwrap();
    let refusal = resolved(&rig, &keys, floor.clone()).unwrap_err();
    assert_eq!(refusal.reason, LAUNCH_UNVERIFIED, "{refusal:?}");
    let cache = rig.root.path().join("runtimes/runtime-list.json");
    std::fs::write(&cache, b"corrupt cache bytes").unwrap();
    assert!(resolved(&rig, &keys, floor.clone()).is_err());
    std::fs::remove_file(&cache).unwrap();
    assert!(resolved(&rig, &keys, floor.clone()).is_err());
    write_cache(fs, &keys.envelope(&doc8)).unwrap();
    let list_file = rig.root.path().join("list8.json");
    std::fs::write(&list_file, keys.envelope(&doc8)).unwrap();
    let inputs = list_inputs(floor.clone(), &keys, rig.fetch.clone());
    for _ in 0..2 {
        let loaded = super::load_list_from_file(
            &inputs,
            rig.state.as_ref(),
            std::time::SystemTime::now(),
            &list_file,
        )
        .unwrap();
        assert_eq!(loaded.merged.sequence, 8);
    }
    std::fs::write(&cache, b"corrupt cache bytes").unwrap();
    let mut doc9 = floor.clone();
    doc9.sequence = 9;
    let list9 = rig.root.path().join("list9.json");
    std::fs::write(&list9, keys.envelope(&doc9)).unwrap();
    let loaded = super::load_list_from_file(
        &inputs,
        rig.state.as_ref(),
        std::time::SystemTime::now(),
        &list9,
    )
    .expect("sequence 9 recovers over a corrupt cache");
    assert_eq!(loaded.merged.sequence, 9);
    assert!(resolved(&rig, &keys, floor.clone()).is_ok());
}

#[test]
fn meta_evidence_refusal_carries_vendor_reason_in_setup_json() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, EvidenceKind, FileEntry, PlatformRow, VersionRow,
    };
    let rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let install = tempfile::tempdir().unwrap();
    let binary = npm_install(install.path(), EXE, RG);
    let mut document = other_floor();
    document.clis.push(CliBlock {
        runtime_id: "meta.muse".into(),
        protocol_id: "meta.muse.one-shot.v1".into(),
        min_version: "1.0.0".into(),
        vendor_evidence_kind: EvidenceKind::MetaManifestSha256,
        npm_package: None,
        versions: vec![VersionRow {
            version: "1.0.0".into(),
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
                manifest_sha256: Some("b".repeat(64)),
                manifest_url: Some("https://example.invalid/manifest".into()),
                executable: FileEntry {
                    relpath: "bin/muse".into(),
                    sha256: "a".repeat(64),
                },
                helpers: Vec::new(),

                replaces: None,
            }],
        }],
    });
    let list_file = rig.root.path().join("meta-list.json");
    std::fs::write(&list_file, keys.envelope(&document)).unwrap();
    let mut ports = ports(&rig, &keys, other_floor());
    ports.list.source = None;
    let (status, out) = run_setup_with_list(
        &rig,
        ports,
        &binary,
        &list_file,
        &["--machine", "--actor", "human:op"],
    );
    assert_ne!(status, 0, "{out}");
    assert!(
        out.contains("\"reason\":\"runtime_vendor_evidence_failed\""),
        "{out}"
    );
}

fn run_setup_with_list(
    rig: &Rig,
    ports: HostProbePorts,
    binary: &Path,
    list_file: &Path,
    flags: &[&str],
) -> (i32, String) {
    let context = GlobalContext {
        data_dir: rig.root.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let clock = fakes::FrozenClock(super::tests::now());
    let verify = |_: &str,
                  _: &Path,
                  _: &str,
                  _: std::time::SystemTime,
                  _: std::time::SystemTime|
     -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        Err(fakes::fake_error())
    };
    let handler_ports = SetupHandlerPorts {
        state: rig.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fakes::fronts_over(Arc::new(fakes::FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(|_: &Path| Err(fakes::fake_error())),
        sandbox: None,
        host_probe: Some(ports),
        home_dir: None,
        fetch: None,
    };
    let argv: Vec<String> = flags
        .iter()
        .chain(
            [
                "--runtime-binary",
                binary.to_str().unwrap(),
                "--runtime-list-file",
                list_file.to_str().unwrap(),
            ]
            .iter(),
        )
        .map(|word| word.to_string())
        .collect();
    let mut out = Vec::new();
    let status = setup_handler(&argv, &context, handler_ports, &mut out).unwrap();
    (status, String::from_utf8(out).unwrap())
}

#[test]
fn catalog_companions_bind_linux_rows_only() {
    use wefton_contracts::runtime_list::document::{
        CliBlock, FileEntry, HelperEntry, PlatformRow, VersionRow,
    };
    let helper = |name: &str, relpath: &str| HelperEntry {
        name: name.into(),
        relpath: relpath.into(),
        sha256: sha(RG),
        gates_nested_sandbox_off: false,
    };
    let block = |os: &str, exe: &str, helpers: Vec<HelperEntry>| CliBlock {
        runtime_id: "openai.codex".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        min_version: "0.1.0".into(),
        vendor_evidence_kind: EvidenceKind::NpmRegistrySignature,
        npm_package: Some("@openai/codex".into()),
        versions: vec![VersionRow {
            version: "0.1.0".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                egress_hosts: Vec::new(),
                os: os.into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: exe.into(),
                    sha256: sha(EXE),
                },
                helpers,

                replaces: None,
            }],
        }],
    };
    let windows = block(
        "windows",
        "bin/codex.exe",
        vec![
            helper("codex-code-mode-host", "bin/codex-code-mode-host.exe"),
            helper("rg", "codex-path/rg.exe"),
        ],
    );
    assert_eq!(
        super::catalog_agreement(&windows, &sha(EXE), "windows", "x86_64"),
        Ok(())
    );
    let linux = block(
        "linux",
        "bin/codex",
        vec![
            helper("codex-code-mode-host", "bin/codex-code-mode-host"),
            helper("rg", "codex-path/rg"),
        ],
    );
    assert_eq!(
        super::catalog_agreement(&linux, &sha(EXE), "linux", "x86_64"),
        Err((HELPER_UNVERIFIED, "catalog"))
    );
}

#[test]
fn trusted_update_local_setup_keeps_pins_and_rejects_alterations() {
    let mut rig = rig("codex-cli 0.163.0");
    let keys = TestKeys::new();
    let floor = floor_for(&[install_identity("0.163.0")]);
    let root = rig.root.path();
    let old = npm_install(&root.join("old"), EXE, RG);
    let report = probe(&rig, &ports(&rig, &keys, floor.clone()), &old, &[]);
    assert!(only(&report).probed, "{report:?}");
    let pin = super::super::host_pin::pin(&old).unwrap();
    let helpers = super::super::host_admission::verify_signed_closure(
        &floor.clis[0],
        &old,
        &sha(EXE),
        "linux",
        "x86_64",
        None,
    )
    .unwrap()
    .unwrap();
    let bytes = b"#!/bin/sh\necho codex-cli 0.178.0\n";
    let new = ReviewedCodexIdentity {
        binary_hash: leak(sha(bytes)),
        ..install_identity("0.178.0")
    };
    let mut doc = floor_for(&[install_identity("0.163.0"), new]);
    doc.sequence = 42;
    let list = root.join("list.json");
    std::fs::write(&list, keys.envelope(&doc)).unwrap();
    rig.isolated = ScriptedIsolated::new("codex-cli 0.178.0", Some(dump_0_171()));
    let registry = root.join("runtimes/registry.json");
    let before = std::fs::read(&registry).unwrap();
    let attempt = |bin: &Path| {
        run_setup_with_list(
            &rig,
            ports(&rig, &keys, floor.clone()),
            bin,
            &list,
            &[
                "--runtime",
                "openai.codex",
                "--actor",
                "human:probe",
                "--json",
            ],
        )
    };
    let claiming = |dir: &str, exe: &[u8], rg: &[u8]| {
        // Each altered install names the signed release it claims to be.
        let binary = npm_install(&root.join(dir), exe, rg);
        name_release(&root.join(dir), "0.178.0");
        binary
    };
    for bad in [
        claiming("bad", b"modified", RG),
        claiming("bad-helper", bytes, b"modified"),
    ] {
        let (code, out) = attempt(&bad);
        assert_ne!(code, 0, "{out}");
        assert_eq!(std::fs::read(&registry).unwrap(), before);
        assert_eq!(pin.rehash().unwrap(), sha(EXE));
        helpers.recheck().unwrap();
        assert!(records(&rig).is_empty());
    }
    let bin = npm_install(&root.join("new"), bytes, RG);
    let (code, out) = attempt(&bin);
    eprintln!("local setup exit={code} {out}");
    assert!(
        out.contains("\"admission\":\"signed\"") && out.contains("\"protocolCompatible\":true"),
        "{out}"
    );
    assert!(ready(&rig));
    let id = resolved(&rig, &keys, floor).unwrap();
    assert_eq!(id.version, "0.178.0");
    assert_eq!(id.executable_sha256, sha(bytes));
    assert_eq!(id.helpers, doc.clis[0].versions[1].platforms[0].helpers);
    assert!(rig.fetch.calls().is_empty());
    helpers.recheck().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn trusted_update_metadata_transport_separates_upstream_from_authority() {
    use crate::app_entry::runtime_fetch::{LoadedList, update_snapshot};
    use crate::app_entry::runtime_updates::{Upstream, refresh_updates, reports};
    use wefton_contracts::runtime_list::refresh::ListSource;
    let rig = rig("codex-cli 0.180.0");
    let keys = TestKeys::new();
    let floor = floor_for(&[install_identity("0.180.0")]);
    let binary = npm_install(&rig.root.path().join("old"), EXE, RG);
    assert!(
        only(&probe(
            &rig,
            &ports(&rig, &keys, floor.clone()),
            &binary,
            &[]
        ))
        .probed
    );
    let calls = rig.isolated.calls();
    let mut inputs = list_inputs(floor.clone(), &keys, rig.fetch.clone());
    let url = "https://fixture.invalid/list";
    let npm = "https://registry.npmjs.org/@openai/codex/latest";
    inputs.source = Some(url.into());
    let table = wefton_artifacts::native_release::acquire::fetch::embedded_table_text();
    let inventory =
        wefton_plugins::registry::n01_registry_file::inventory(rig.state.filesystem()).unwrap();
    let check = |list: &LoadedList, upstream: Option<&Upstream>| {
        let rows = reports(
            rig.root.path(),
            &[],
            table,
            &inventory,
            &inputs,
            list,
            upstream,
        )
        .unwrap();
        let row = &rows[0];
        let (json, _) = wefton_foundation::core_error::canonical_body_digest(&row.json()).unwrap();
        serde_json::from_slice::<serde_json::Value>(&json).unwrap()
    };
    let offline = || update_snapshot(&inputs, rig.root.path());
    assert_eq!(check(&offline(), None)["freshness"], "limited");
    assert!(rig.fetch.calls().is_empty());
    rig.fetch.serve(
        npm,
        br#"{"name":"@openai/codex","version":"0.181.0","dist":{"tarball":"https://unused.invalid"}}"#.to_vec(),
    );
    let (list, upstream) = refresh_updates(&inputs, rig.state.as_ref(), true);
    let notice = list.human_line("setup");
    assert!(notice.contains("remains usable"), "{notice}");
    assert!(notice.contains("retry when enabled"), "{notice}");
    assert!(notice.contains("自動重試"), "{notice}");
    let row = check(&list, upstream.as_ref());
    eprintln!("upstream only {row}");
    assert_eq!(row["status"], "current");
    assert_eq!(row["notice"], LIST_OFFLINE);
    assert_eq!(row["upstream"]["status"], "pending_verification");
    assert_eq!(row["upstream"]["version"], "0.181.0");
    assert!(row["command"].is_null());
    assert_eq!(rig.fetch.calls(), [url, npm]);
    let mut doc = floor_for(&[
        install_identity("0.180.0"),
        ReviewedCodexIdentity {
            binary_hash: leak(sha(b"next")),
            ..install_identity("0.181.0")
        },
    ]);
    doc.sequence = 42;
    rig.fetch.serve(url, keys.envelope(&doc));
    let (list, upstream) = refresh_updates(&inputs, rig.state.as_ref(), true);
    assert_eq!(list.source, ListSource::Fetched);
    let row = check(&list, upstream.as_ref());
    assert_eq!(row["status"], "update_available");
    assert_eq!(row["upstream"]["status"], "observed");
    assert_eq!(row["target"], "0.181.0");
    assert_eq!(check(&offline(), None)["sequence"], 42);
    assert_eq!(rig.isolated.calls(), calls);
    assert_eq!(rig.fetch.calls(), [url, npm, url, npm]);
}

#[test]
fn fetched_copy_is_admitted_under_a_hashless_signed_row() {
    use crate::app_entry::host_admission::{
        AdmissionContext, AdmittedCandidate, FetchedCopy, admit,
    };
    use crate::app_entry::runtime_staged::StagedKind;
    use wefton_contracts::runtime_list::admissions::REVIEWED_TABLE_FETCH;
    use wefton_contracts::runtime_list::resolve::AdmissionKind;
    use wefton_contracts::runtime_list::{RELEASE_EVIDENCE_PENDING, production_floor};

    let floor = production_floor().unwrap();
    let merged = wefton_contracts::runtime_list::merge::merge(&floor, None);
    let block = merged.block("xai.grok").unwrap();
    assert!(
        block
            .versions
            .iter()
            .any(|row| row.version == "2.0.21" && row.platforms.is_empty())
    );
    let policy = merged.policy("xai.grok");
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("grok");
    std::fs::write(&binary, b"#!/bin/sh\necho grok\n").unwrap();
    let candidate =
        AdmittedCandidate::new(binary, "grok".into(), sha(b"#!/bin/sh\necho grok\n"), None);
    let keys = TestKeys::new();
    let inputs = list_inputs(floor, &keys, Arc::new(FakeFetch::default()));
    let isolated = ScriptedIsolated::new("grok 2.0.21", None);
    let sri = {
        use base64::Engine as _;
        format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode([9u8; 64])
        )
    };
    let fetched = FetchedCopy {
        runtime: "xai.grok".into(),
        version: "2.0.21".into(),
        kind: StagedKind::Binary,
        sri,
        url: "https://x.ai/cli/unified/agent-host-2.0.21-linux-x86_64".into(),
    };
    fn context<'a>(
        inputs: &'a crate::app_entry::runtime_fetch::RuntimeListInputs,
        isolated: &'a crate::app_entry::runtime_test_support::ScriptedIsolated,
        policy: Option<&'a wefton_contracts::runtime_list::policy::RuntimePolicy>,
        fetched: Option<&'a FetchedCopy>,
    ) -> AdmissionContext<'a> {
        AdmissionContext {
            inputs,
            isolated,
            records: &[],
            data_dir_identity: "test-data-dir",
            confirm_unsigned: false,
            actor: "human:op",
            now: std::time::SystemTime::now(),
            timeout: Duration::from_secs(5),
            policy,
            update_policy: Default::default(),
            pre_verified: None,
            fetched,
        }
    }
    // Without the fetch, the checksum-only policy still refuses.
    let refusal = admit(
        block,
        &candidate,
        "2.0.21",
        &context(&inputs, &isolated, policy, None),
    )
    .unwrap_err();
    assert_eq!(
        (refusal.reason, refusal.field.as_str()),
        (RELEASE_EVIDENCE_PENDING, "vendor_evidence")
    );
    // With it, the copy is admitted as local_verified with fetch evidence.
    let admitted = admit(
        block,
        &candidate,
        "2.0.21",
        &context(&inputs, &isolated, policy, Some(&fetched)),
    )
    .unwrap();
    assert_eq!(admitted.identity.admission, AdmissionKind::LocalVerified);
    assert!(admitted.identity.evidence_verifiable);
    assert_eq!(admitted.identity.executable_sha256, candidate.sha256());
    let record = admitted.record.unwrap();
    assert_eq!(
        record.vendor_evidence.as_ref().unwrap().kind,
        REVIEWED_TABLE_FETCH
    );
    // The fetch must name the admitted version and the expected kind.
    for bad in [
        FetchedCopy {
            version: "2.0.22".into(),
            ..fetched.clone()
        },
        FetchedCopy {
            kind: StagedKind::Archive,
            ..fetched.clone()
        },
    ] {
        let refusal = admit(
            block,
            &candidate,
            "2.0.21",
            &context(&inputs, &isolated, policy, Some(&bad)),
        )
        .unwrap_err();
        assert_eq!(refusal.reason, RELEASE_EVIDENCE_PENDING);
    }
}

#[test]
fn fetched_copy_over_loopback_http_is_admitted_but_not_over_plain_http() {
    use crate::app_entry::host_admission::{
        AdmissionContext, AdmittedCandidate, FetchedCopy, admit,
    };
    use crate::app_entry::runtime_staged::StagedKind;
    use wefton_contracts::runtime_list::production_floor;
    use wefton_contracts::runtime_list::resolve::AdmissionKind;

    let floor = production_floor().unwrap();
    let merged = wefton_contracts::runtime_list::merge::merge(&floor, None);
    let block = merged.block("xai.grok").unwrap();
    let policy = merged.policy("xai.grok");
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("grok");
    std::fs::write(&binary, b"#!/bin/sh\necho grok\n").unwrap();
    let candidate =
        AdmittedCandidate::new(binary, "grok".into(), sha(b"#!/bin/sh\necho grok\n"), None);
    let keys = TestKeys::new();
    let inputs = list_inputs(floor, &keys, Arc::new(FakeFetch::default()));
    let isolated = ScriptedIsolated::new("grok 2.0.21", None);
    let sri = {
        use base64::Engine as _;
        format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode([9u8; 64])
        )
    };
    fn context<'a>(
        inputs: &'a crate::app_entry::runtime_fetch::RuntimeListInputs,
        isolated: &'a crate::app_entry::runtime_test_support::ScriptedIsolated,
        policy: Option<&'a wefton_contracts::runtime_list::policy::RuntimePolicy>,
        fetched: Option<&'a FetchedCopy>,
    ) -> AdmissionContext<'a> {
        AdmissionContext {
            inputs,
            isolated,
            records: &[],
            data_dir_identity: "test-data-dir",
            confirm_unsigned: false,
            actor: "human:op",
            now: std::time::SystemTime::now(),
            timeout: Duration::from_secs(5),
            policy,
            update_policy: Default::default(),
            pre_verified: None,
            fetched,
        }
    }
    // Loopback http is the fixture transport the fetch layer admits; the
    // evidence shape is otherwise exactly the reviewed-table shape.
    let loopback = FetchedCopy {
        runtime: "xai.grok".into(),
        version: "2.0.21".into(),
        kind: StagedKind::Binary,
        sri: sri.clone(),
        url: "http://127.0.0.1:9/grok".into(),
    };
    let admitted = admit(
        block,
        &candidate,
        "2.0.21",
        &context(&inputs, &isolated, policy, Some(&loopback)),
    )
    .unwrap();
    assert_eq!(admitted.identity.admission, AdmissionKind::LocalVerified);
    assert!(admitted.identity.evidence_verifiable);
    // Any other plain-http origin stays refused.
    let plain = FetchedCopy {
        url: "http://example.com/grok".into(),
        ..loopback
    };
    admit(
        block,
        &candidate,
        "2.0.21",
        &context(&inputs, &isolated, policy, Some(&plain)),
    )
    .unwrap_err();
}

#[path = "host_policy_tests.rs"]
mod policy_tests;

#[cfg(target_os = "linux")]
#[test]
fn a_windows_program_refusal_names_the_file() {
    let result = super::super::host_probe::HostProbeResult::refused_program(
        "openai.codex",
        super::super::host_pin::WINDOWS,
        std::path::Path::new("/opt/tools/codex"),
    );
    let message = result.message.unwrap_or_default();
    assert!(message.contains("/opt/tools/codex"), "{message}");
}

#[test]
fn binary_checksum_alone_never_admits_even_when_confirmed() {
    use crate::app_entry::host_admission::{AdmissionContext, AdmittedCandidate, admit};
    use wefton_contracts::runtime_list::document::{CliBlock, FileEntry, PlatformRow, VersionRow};
    use wefton_contracts::runtime_list::policy::UpdatePolicy;

    let rig = rig("grok 2.0.21");
    let keys = TestKeys::new();
    let inputs = list_inputs(
        floor_for(&[install_identity("0.163.0")]),
        &keys,
        rig.fetch.clone(),
    );
    let binary = rig.root.path().join("grok");
    std::fs::write(&binary, b"grok-bytes").unwrap();
    let block = CliBlock {
        runtime_id: "xai.grok".into(),
        protocol_id: "xai.grok.acp.v1".into(),
        min_version: "2.0.21".into(),
        vendor_evidence_kind: EvidenceKind::HttpsBinarySha512,
        npm_package: None,
        versions: vec![VersionRow {
            version: "2.0.21".into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                fallback_models: None,
                egress_hosts: Vec::new(),
                os: "linux".into(),
                arch: "x86_64".into(),
                npm_platform_version: None,
                archive_sri: Some(format!("sha512-{}", "A".repeat(86))),
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "grok".into(),
                    sha256: "a".repeat(64),
                },
                helpers: Vec::new(),
                replaces: None,
            }],
        }],
    };
    let context = |confirm_unsigned| AdmissionContext {
        inputs: &inputs,
        isolated: rig.isolated.as_ref(),
        records: &[],
        data_dir_identity: "test-data-dir",
        confirm_unsigned,
        actor: "human:op",
        now: UNIX_EPOCH,
        timeout: Duration::from_secs(3),
        policy: None,
        update_policy: UpdatePolicy::AskEachVersion,
        pre_verified: None,
        fetched: None,
    };
    // An unlisted version is refused for vendor evidence even with a
    // confirmation: the checksum alone never admits.
    let candidate =
        AdmittedCandidate::new(binary.clone(), "test-launch".into(), "b".repeat(64), None);
    for confirm_unsigned in [false, true] {
        let refusal = admit(&block, &candidate, "9.9.9", &context(confirm_unsigned)).unwrap_err();
        assert_eq!(
            (refusal.reason, refusal.field.as_str()),
            (
                wefton_contracts::runtime_list::VENDOR_EVIDENCE_FAILED,
                "vendor_evidence"
            ),
            "confirm={confirm_unsigned}"
        );
    }
    // A listed version with a mismatched binary is refused at the hash
    // gate, likewise regardless of confirmation.
    for confirm_unsigned in [false, true] {
        let refusal = admit(&block, &candidate, "2.0.21", &context(confirm_unsigned)).unwrap_err();
        assert_eq!(
            (refusal.reason, refusal.field.as_str()),
            (
                wefton_contracts::runtime_list::LAUNCH_UNVERIFIED,
                "binary_hash"
            ),
            "confirm={confirm_unsigned}"
        );
    }
}

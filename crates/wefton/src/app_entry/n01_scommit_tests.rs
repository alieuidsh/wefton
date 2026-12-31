#[allow(clippy::duplicate_mod)]
#[path = "../../../setup/tests/it/n01_r1b/fakes.rs"]
mod fakes;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use fakes::{FakeState, FrozenClock, fronts_over};
use wefton_execution_ports::process::{
    LocalProbePort, LocalProbeRequest, LocalProbeResult, LocalProbeStatus,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_setup::front::{PackageContext, PackageContextStatus};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
use wefton_transports::session_rpc::{ReviewedCodexIdentity, reviewed_codex_identity};

use super::boundary_factory;
use crate::app_entry::host_probe::HostProbePorts;
use crate::app_entry::n01_setup::{SetupHandlerPorts, setup_handler};
use crate::app_entry::n01_setup_sandbox::RecordedSandboxOwner;

const ANSWERS: &[u8] = br#"{"runtime":"openai.codex","useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[]}"#;

const ABSENT_MESSAGE: &str = "setup commit requires authorized durable setup owner operations";

const SCRIPT_HASH: &str = "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183";
const SCRIPT: &[u8] = b"#!/bin/sh\necho 0.180.0\n";

struct GoodProbe;

impl LocalProbePort for GoodProbe {
    fn probe_local_executable(
        &self,
        _request: &LocalProbeRequest,
    ) -> Result<LocalProbeResult, WeftonError> {
        Ok(LocalProbeResult {
            name: "openai.codex".into(),
            found: true,
            path: None,
            version: Some("codex-cli 0.180.0".into()),
            help_flags_observed: Vec::new(),
            status: LocalProbeStatus::PresentUnverified,
            note: String::new(),
            reason: None,
        })
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
}

struct Root {
    dir: wefton_testkit::ForceTempDir,
    login: tempfile::TempDir,
    runtime: PathBuf,
    answers: PathBuf,
    state: Arc<dyn StatePorts>,
}

fn root() -> Root {
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let base = dir.path().to_path_buf();
    let login = tempfile::tempdir().unwrap();
    std::fs::write(login.path().join("auth.json"), b"{\"signed\":\"in\"}").unwrap();
    let runtime = login.path().join("fake-codex");
    std::fs::write(&runtime, SCRIPT).unwrap();
    std::fs::write(
        runtime.parent().unwrap().join("codex-code-mode-host"),
        SCRIPT,
    )
    .unwrap();
    std::fs::create_dir_all(login.path().join("codex-resources")).unwrap();
    std::fs::write(login.path().join("codex-resources/bwrap"), SCRIPT).unwrap();
    std::fs::create_dir_all(login.path().join("codex-path")).unwrap();
    std::fs::write(login.path().join("codex-path/rg"), SCRIPT).unwrap();
    let answers = base.join("answers.json");
    std::fs::write(&answers, ANSWERS).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: base.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: base.join("audit.log"),
        lock_timeout: Duration::from_secs(5),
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
    Root {
        dir,
        login,
        runtime,
        answers,
        state,
    }
}

fn backend(root: &Root, name: &str, mode: u32) -> PathBuf {
    let dir = root.dir.path().join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\necho 1\n", mode).unwrap();
    path
}

fn record(root: &Root, runtime: &str, executable: &Path) {
    let config = serde_json::json!({
        "kind": "container", "runtime": runtime, "executable": executable,
        "image": "img", "network": "none", "write": [], "read_only": []
    });
    std::fs::write(root.dir.path().join("sandbox.json"), config.to_string()).unwrap();
}

fn write_sandbox(root: &Root) {
    record(root, "bubblewrap", &backend(root, "bwrap", 0o755));
}

fn setup(root: &Root, machine: bool) -> (i32, String) {
    setup_with_login_flags(root, machine, true)
}

fn setup_with_login_flags(root: &Root, machine: bool, login_flags: bool) -> (i32, String) {
    let context = GlobalContext {
        data_dir: root.dir.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: machine,
        platform: "linux".to_string(),
    };
    let clock = FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let verify = |_: &str,
                  _: &Path,
                  _: &str,
                  _: std::time::SystemTime,
                  now: std::time::SystemTime|
     -> Result<std::time::SystemTime, WeftonError> { Ok(now) };
    let ports = SetupHandlerPorts {
        state: root.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(Arc::new(FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: boundary_factory(root.state.clone()),
        sandbox: Some(Arc::new(RecordedSandboxOwner::new(
            root.dir.path().to_path_buf(),
        ))),
        host_probe: Some(HostProbePorts {
            probe: Arc::new(crate::app_entry::runtime_test_support::Tripwire),
            isolated: Arc::new(crate::app_entry::runtime_test_support::ViaProbe(Arc::new(
                GoodProbe,
            ))),
            list: crate::app_entry::runtime_test_support::list_inputs(
                crate::app_entry::runtime_test_support::floor_for(&[ReviewedCodexIdentity {
                    binary_hash: SCRIPT_HASH,
                    linux_code_mode_host_hash: SCRIPT_HASH,
                    linux_bwrap_hash: SCRIPT_HASH,
                    linux_rg_hash: SCRIPT_HASH,
                    ..reviewed_codex_identity()
                }]),
                &crate::app_entry::runtime_test_support::TestKeys::new(),
                Arc::new(crate::app_entry::runtime_test_support::FakeFetch::default()),
            ),
            data_dir_identity: root.dir.path().to_string_lossy().into_owned(),
            registry: vec![
                (&ReviewedCodexIdentity {
                    binary_hash: SCRIPT_HASH,
                    ..reviewed_codex_identity()
                })
                    .into(),
            ],
            timeout: Duration::from_secs(3),
        }),
        home_dir: None,
        fetch: None,
    };
    let mut argv = Vec::new();
    if machine {
        argv.push("--machine".to_string());
    }
    for word in [
        "--answers-file",
        root.answers.to_str().unwrap(),
        "--confirm",
        "--actor",
        "human:test",
        "--runtime-binary",
        root.runtime.to_str().unwrap(),
    ] {
        argv.push(word.to_string());
    }
    if login_flags {
        for word in [
            "--login-volume",
            root.login.path().to_str().unwrap(),
            "--login-file",
            "auth.json",
            "--login-not-before",
            "0",
        ] {
            argv.push(word.to_string());
        }
    }
    let mut out = Vec::new();
    let status = match setup_handler(&argv, &context, ports, &mut out) {
        Ok(status) => status,
        Err(error) => {
            out.extend_from_slice(
                format!(
                    "error: {}
",
                    error.message
                )
                .as_bytes(),
            );
            1
        }
    };
    (status, String::from_utf8(out).unwrap())
}

fn context(dir: &Path) -> PathBuf {
    dir.join("context.json")
}

#[test]
fn scommit_run_setup_confirmed_commits() {
    let root = root();
    write_sandbox(&root);
    let (status, report) = setup(&root, true);
    assert_eq!(status, 0, "{report}");
    assert!(report.contains("\"outcome\":\"committed\""), "{report}");
    assert!(report.contains("\"runtimeAdmission\":[{"), "{report}");
    assert!(report.contains("\"admission\":\"signed\""), "{report}");
    assert!(report.contains("\"listSource\":\"floor\""), "{report}");
    let written = std::fs::read_to_string(context(root.dir.path())).expect("context.json");
    let sandbox = root.dir.path().join("sandbox.json");
    let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(
        parsed["codexSignInFile"].as_str(),
        root.login.path().join("auth.json").to_str()
    );
    assert_eq!(
        parsed["setupSandbox"].as_str(),
        sandbox.to_str(),
        "{written}"
    );
}

#[test]
fn scommit_initialize_refuses_and_context_removed() {
    let root = root();
    let (status, report) = setup(&root, true);
    assert_ne!(status, 0, "{report}");
    assert!(
        !report.contains("\"reasonCode\":\"no_runtime_probed\""),
        "the host probe passed; the refusal is the sandbox's: {report}"
    );
    assert!(
        !context(root.dir.path()).exists(),
        "context.json must be removed: {report}"
    );
    assert!(
        !root.dir.path().join("sandbox.json").exists(),
        "setup never initializes a sandbox: {report}"
    );
    assert!(!report.contains("\"outcome\":\"committed\""), "{report}");
}

#[test]
fn scommit_bad_sandbox_is_refused_with_no_context() {
    let root = root();
    std::fs::write(
        root.dir.path().join("sandbox.json"),
        br#"{"kind":"container","runtime":"docker","executable":"/bin/sh"}"#,
    )
    .unwrap();
    let (status, report) = setup(&root, true);
    assert_ne!(status, 0, "{report}");
    assert!(
        report.contains("wefton setup") && !report.contains("sandbox init"),
        "{report}"
    );
    assert!(!context(root.dir.path()).exists(), "{report}");
}

#[test]
fn scommit_non_executable_or_wrong_binary_is_refused_with_no_context() {
    for (executable, why) in [
        (None, "not executable"),
        (Some("/bin/sh"), "must be the `bwrap` binary"),
    ] {
        let root = root();
        let path = match executable {
            Some(path) => PathBuf::from(path),
            None => backend(&root, "bwrap", 0o644),
        };
        record(&root, "bubblewrap", &path);
        let (status, report) = setup(&root, true);
        assert_ne!(status, 0, "{report}");
        assert!(report.contains(why), "{report}");
        assert!(
            report.contains("wefton setup") && !report.contains("sandbox init"),
            "{report}"
        );
        assert!(!context(root.dir.path()).exists(), "{report}");
    }
}

#[test]
fn scommit_setup_recorded_outside_login_is_refused_at_launch() {
    let root = root();
    write_sandbox(&root);
    let (status, report) = setup(&root, true);
    assert_eq!(status, 0, "{report}");
    // The fake login lives in its own tempdir (like ~/.codex), never under
    // <data-dir>/logins, and setup recorded it via --login-volume/--login-file.
    let written = std::fs::read_to_string(context(root.dir.path())).expect("context.json");
    let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
    let recorded = root.login.path().join("auth.json");
    assert_eq!(parsed["codexSignInFile"].as_str(), recorded.to_str());
    assert_eq!(
        parsed["codexSignInApprovedFile"].as_str(),
        recorded.to_str(),
        "setup must record its approval of the exact file: {written}"
    );
    // The recorded pair is outside wefton's own place, so the real launch
    // pre-check (spawn's login_approved probe) must refuse it: no exception
    // for a setup-recorded file. The person is told the one remedy.
    let error = crate::app_entry::spawn_preflight::login_approved(
        root.state.as_ref(),
        Some("openai.codex"),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "current_policy_sign_in_outside_logins".into()
        )),
        "{error:?}"
    );
    assert!(
        error.message.contains("`wefton login codex`"),
        "{}",
        error.message
    );
}

#[test]
fn scommit_hand_edited_sign_in_outside_approved_location_is_refused() {
    let root = root();
    write_sandbox(&root);
    let (status, report) = setup(&root, true);
    assert_eq!(status, 0, "{report}");
    let original = std::fs::read_to_string(context(root.dir.path())).expect("context.json");
    let mut document: serde_json::Value = serde_json::from_str(&original).unwrap();
    // Hand-edit only codexSignInFile: an owned fake file elsewhere, then a
    // system path. Neither was recorded by setup, so both must be refused.
    let elsewhere = root.dir.path().join("elsewhere-auth.json");
    std::fs::write(&elsewhere, b"fake").unwrap();
    for target in [
        elsewhere,
        PathBuf::from("/etc/wefton-not-approved-auth.json"),
    ] {
        document["codexSignInFile"] = serde_json::Value::String(target.to_str().unwrap().into());
        std::fs::write(
            context(root.dir.path()),
            serde_json::Value::Object(document.as_object().unwrap().clone()).to_string(),
        )
        .unwrap();
        let error = crate::app_entry::spawn_preflight::login_approved(
            root.state.as_ref(),
            Some("openai.codex"),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "current_policy_sign_in_outside_logins".into()
            )),
            "{target:?}: {error:?}"
        );
        assert!(
            error.message.contains("`wefton login codex`"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("請執行 `wefton login codex`"),
            "{}",
            error.message
        );
    }
}

#[test]
fn scommit_setup_without_codex_takes_a_stale_outside_pair_out() {
    let root = root();
    write_sandbox(&root);
    let (status, report) = setup(&root, true);
    assert_eq!(status, 0, "{report}");
    let written = std::fs::read_to_string(context(root.dir.path())).expect("context.json");
    let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert!(
        parsed.get("codexSignInFile").is_some(),
        "first setup records the pair: {written}"
    );
    // The next setup selects no runtime, so it records no fresh pair:
    // the carried-over outside pair visibly survives unless the stale
    // strip in publish takes it out (without this, a re-recorded pair
    // masks the strip and the test stays green on the mutant).
    std::fs::write(
        &root.answers,
        br#"{"useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[]}"#,
    )
    .unwrap();
    let (status, report) = setup_with_login_flags(&root, true, false);
    assert_eq!(status, 0, "{report}");
    let written = std::fs::read_to_string(context(root.dir.path())).expect("context.json");
    let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert!(
        parsed.get("codexSignInFile").is_none(),
        "no outside pair survives setup: {written}"
    );
    assert!(
        parsed.get("codexSignInApprovedFile").is_none(),
        "no outside approval survives setup: {written}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn scommit_discovers_codex_login_without_flags() {
    let root = root();
    write_sandbox(&root);
    let home = root.dir.path().join("home");
    let codex = root.dir.path().join("logins/openai.codex");
    std::fs::create_dir_all(&codex).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.dir.path().join("logins"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
        let auth = codex.join("auth.json");
        std::fs::write(&auth, b"{\"signed\":\"in\"}").unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let now_secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let nanos = |secs: u64| JsonValue::String(((secs as u128) * 1_000_000_000).to_string());
    root.state
        .store()
        .insert(
            "runtime-probes",
            &InsertRecord {
                id: "probe-codex".to_string(),
                fields: [
                    (
                        "runtime".to_string(),
                        JsonValue::String("openai.codex".to_string()),
                    ),
                    ("observedAtNanos".to_string(), nanos(now_secs - 600)),
                    ("expiresAtNanos".to_string(), nanos(now_secs + 3600)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let global_context = GlobalContext {
        data_dir: root.dir.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let clock = wefton_process::clock::NativeClock;
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime| {
        wefton_sign_in::signin_login::verify_login_file(
            root.state.filesystem(),
            runtime,
            volume,
            name,
            not_before,
            now,
        )
    };
    let ports = SetupHandlerPorts {
        state: root.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(Arc::new(FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: boundary_factory(root.state.clone()),
        sandbox: Some(Arc::new(RecordedSandboxOwner::new(
            root.dir.path().to_path_buf(),
        ))),
        host_probe: None,
        home_dir: Some(&home),
        fetch: None,
    };
    let argv: Vec<String> = [
        "--machine",
        "--confirm",
        "--answers-file",
        root.answers.to_str().unwrap(),
        "--actor",
        "human:test",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut out = Vec::new();
    let status = setup_handler(&argv, &global_context, ports, &mut out).unwrap();
    let report = String::from_utf8(out).unwrap();
    assert_eq!(status, 0, "{report}");
    assert!(report.contains("\"outcome\":\"committed\""), "{report}");
    assert!(!report.contains("signin:"), "{report}");
    let written = std::fs::read_to_string(context(root.dir.path())).expect("context.json");
    let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(
        parsed["codexSignInFile"].as_str(),
        codex.join("auth.json").to_str(),
        "{written}"
    );
}

#[test]
fn scommit_no_machine_front_still_commits_with_admission() {
    let root = root();
    write_sandbox(&root);
    let (status, report) = setup(&root, false);
    assert_eq!(status, 0, "{report}");
    assert!(report.contains("\"outcome\":\"committed\""), "{report}");
    assert!(report.contains("\"runtimeAdmission\":[{"), "{report}");
    assert!(!report.contains(ABSENT_MESSAGE), "{report}");
    assert!(context(root.dir.path()).exists(), "{report}");
}

fn run_d20(root: &Root, admitted: bool, argv: Vec<String>) -> (i32, String) {
    let context_dir = GlobalContext {
        data_dir: root.dir.path().to_path_buf(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let clock = FrozenClock(UNIX_EPOCH + Duration::from_secs(1_000_000));
    let verify = |_: &str,
                  _: &Path,
                  _: &str,
                  _: std::time::SystemTime,
                  now: std::time::SystemTime|
     -> Result<std::time::SystemTime, WeftonError> { Ok(now) };
    let registry_identity = if admitted {
        ReviewedCodexIdentity {
            binary_hash: SCRIPT_HASH,
            ..reviewed_codex_identity()
        }
    } else {
        reviewed_codex_identity()
    };
    let ports = SetupHandlerPorts {
        state: root.state.as_ref(),
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(Arc::new(FakeState::default())),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: boundary_factory(root.state.clone()),
        sandbox: Some(Arc::new(RecordedSandboxOwner::new(
            root.dir.path().to_path_buf(),
        ))),
        host_probe: Some(HostProbePorts {
            probe: Arc::new(crate::app_entry::runtime_test_support::Tripwire),
            isolated: Arc::new(crate::app_entry::runtime_test_support::ViaProbe(Arc::new(
                GoodProbe,
            ))),
            list: crate::app_entry::runtime_test_support::list_inputs(
                crate::app_entry::runtime_test_support::floor_for(&[if admitted {
                    ReviewedCodexIdentity {
                        binary_hash: SCRIPT_HASH,
                        linux_code_mode_host_hash: SCRIPT_HASH,
                        linux_bwrap_hash: SCRIPT_HASH,
                        linux_rg_hash: SCRIPT_HASH,
                        ..reviewed_codex_identity()
                    }
                } else {
                    reviewed_codex_identity()
                }]),
                &crate::app_entry::runtime_test_support::TestKeys::new(),
                Arc::new(crate::app_entry::runtime_test_support::FakeFetch::default()),
            ),
            data_dir_identity: root.dir.path().to_string_lossy().into_owned(),
            registry: vec![(&registry_identity).into()],
            timeout: Duration::from_secs(3),
        }),
        home_dir: None,
        fetch: None,
    };
    let mut out = Vec::new();
    let status = match setup_handler(&argv, &context_dir, ports, &mut out) {
        Ok(status) => status,
        Err(error) => {
            out.extend_from_slice(format!("error: {}\n", error.message).as_bytes());
            1
        }
    };
    (status, String::from_utf8(out).unwrap())
}

fn d20_argv(root: &Root) -> Vec<String> {
    [
        "--runtime",
        "openai.codex",
        "--runtime-binary",
        root.runtime.to_str().unwrap(),
        "--actor",
        "human:test",
        "--login-volume",
        root.login.path().to_str().unwrap(),
        "--login-file",
        "auth.json",
        "--login-not-before",
        "0",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[test]
fn d20_no_confirm_without_answers_shows_missing_not_hint() {
    // A4: while answers are missing, "add --confirm" is the wrong next
    // move; the line names the missing answers and their form instead.
    let root = root();
    let (status, out) = run_d20(&root, true, d20_argv(&root));
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"runtimeAdmission\":[{"), "{out}");
    assert!(out.contains("\"admission\":\"signed\""), "{out}");
    assert!(out.contains("\"ready\":true"), "{out}");
    assert!(!out.contains("add --confirm"), "{out}");
    assert!(out.contains("\"missing\":[\"useDefaults\"]"), "{out}");
    assert!(
        out.contains("\"answersExample\":{\"useDefaults\":true}"),
        "{out}"
    );
    assert!(!out.contains(ABSENT_MESSAGE), "{out}");
}

#[test]
fn d20_answers_without_confirm_shows_confirm_hint() {
    // With every answer given, confirming is the sole remaining step and
    // the hint says so.
    let root = root();
    let mut argv = d20_argv(&root);
    argv.push("--answers-file".to_string());
    argv.push(root.answers.to_str().unwrap().to_string());
    let (status, out) = run_d20(&root, true, argv);
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"missing\":[\"confirm\"]"), "{out}");
    assert!(out.contains("Admission passed; add --confirm"), "{out}");
    assert!(out.contains("\u{8acb}\u{52a0} --confirm"), "{out}");
    assert!(!out.contains(ABSENT_MESSAGE), "{out}");
    assert!(
        !out.contains("setup flag-to-answer binding is unavailable"),
        "{out}"
    );
}

#[test]
fn d20_no_machine_no_confirm_shows_admission_and_confirm_hint() {
    // Join: A4 narrows the batch's hint to the sole-remaining-step
    // case; with answers still missing the line names them instead,
    // while the admission itself still shows without a machine.
    let root = root();
    let (status, out) = run_d20(&root, true, d20_argv(&root));
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("\"runtimeAdmission\":[{"), "{out}");
    assert!(out.contains("\"admission\":\"signed\""), "{out}");
    assert!(out.contains("\"ready\":true"), "{out}");
    assert!(
        out.contains("The runtime is admitted. The rest of setup is not finished; see missing."),
        "{out}"
    );
    assert!(!out.contains(ABSENT_MESSAGE), "{out}");
    assert!(
        !out.contains("setup flag-to-answer binding is unavailable"),
        "{out}"
    );
}

#[test]
fn d20_confirm_runtime_flag_is_answer_without_answers_file() {
    let root = root();
    let mut argv = d20_argv(&root);
    argv.extend(["--confirm".to_string(), "--defaults".to_string()]);
    let (status, out) = run_d20(&root, true, argv);
    // With --confirm --defaults and no answers file, defaults now supply
    // environmentReady and loginRuntimes instead of stopping on missing input.
    assert_eq!(status, 1, "{out}");
    let parsed: serde_json::Value = serde_json::from_str(out.lines().next().unwrap_or(""))
        .unwrap_or_else(|error| panic!("{error}: {out}"));
    assert_eq!(parsed["plan"]["runtime"], "openai.codex", "{out}");
    assert_eq!(parsed["status"], "ready", "{out}");
    assert_eq!(parsed["admissionPassed"], true, "{out}");
    assert_eq!(parsed["missing"], serde_json::json!([]), "{out}");
    assert!(
        !out.contains("\"status\":\"preparation-required\""),
        "{out}"
    );
    assert!(!out.contains(ABSENT_MESSAGE), "{out}");
    assert!(
        !out.contains("setup flag-to-answer binding is unavailable"),
        "{out}"
    );
}

#[test]
fn d20_refused_admission_shows_reason_without_machine() {
    let root = root();
    let (status, out) = run_d20(&root, false, d20_argv(&root));
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("selected_launch_unverified"), "{out}");
    assert!(out.contains("\"field\":\"binary_hash\""), "{out}");
    assert!(!out.contains(ABSENT_MESSAGE), "{out}");
}

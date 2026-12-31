#[cfg(target_os = "linux")]
#[path = "../login_health_support/mod.rs"]
mod login_health_support;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_sign_in::signin_login::{self, LoginBounds, SigninInputs};

struct Poison;

impl wefton_state_ports::store::StatePorts for Poison {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected construction call")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected construction call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected construction call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected construction call")
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected construction call")
    }
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for Poison {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected construction call")
    }
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected construction call")
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        panic!("unexpected construction call")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn run_check(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
}

impl wefton_feature_ports::isolation::IsolationService for Poison {
    fn authorize_launch(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<
        wefton_feature_ports::isolation::AuthorizedLaunch,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn prepare_mount(
        &self,
        _plan: &wefton_feature_ports::isolation::MountPlan,
    ) -> Result<
        wefton_feature_ports::isolation::MountPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn credential_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn egress_plan(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::isolation::EgressPlan,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
    fn launch_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected construction call")
    }
}

impl wefton_sign_in::signin_record::SigninRecordingPort for Poison {
    fn write(
        &self,
        _destination: wefton_sign_in::signin_record::SigninRecordingDestination,
        _record: &wefton_foundation::signin_record_value::SanitizedSigninRecord,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected construction call")
    }
}

fn constructor_counts() -> [usize; 7] {
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(Poison);
    let backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend> =
        Arc::new(Poison);
    let isolation: Arc<dyn wefton_feature_ports::isolation::IsolationService> = Arc::new(Poison);
    let recording: Arc<dyn wefton_sign_in::signin_record::SigninRecordingPort> = Arc::new(Poison);
    let held = Arc::new(wefton_foundation::redact::held_value_registry());
    let reads = Arc::new(AtomicUsize::new(0));
    let clock_reads = Arc::clone(&reads);
    let clock: Arc<dyn Fn() -> std::time::Duration + Send + Sync> = Arc::new(move || {
        clock_reads.fetch_add(1, Ordering::SeqCst);
        std::time::Duration::ZERO
    });
    let resolver: signin_login::RecordedSandboxFn =
        Arc::new(|_| panic!("unexpected resolver call"));
    let inputs = SigninInputs {
        login_table: wefton_foundation::core_error::JsonValue::Null,
        cli_aliases: std::collections::BTreeMap::new(),
        monotonic_now: Arc::clone(&clock),
        bounds: LoginBounds {
            phase_ms: 1,
            lifetime_ms: 2,
            dispose_ms: 3,
        },
        redaction: wefton_foundation::signin_redact::SigninRedactionPolicy {
            trusted_log_paths: Vec::new(),
        },
        held: Arc::clone(&held),
        recorded_sandbox: Arc::clone(&resolver),
    };
    let coordinator = signin_login::signin_coordinator(
        Arc::clone(&state),
        Arc::clone(&backend),
        Arc::clone(&isolation),
        Arc::clone(&recording),
        inputs,
    );
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let counts = [
        Arc::strong_count(&state),
        Arc::strong_count(&backend),
        Arc::strong_count(&isolation),
        Arc::strong_count(&recording),
        Arc::strong_count(&held),
        Arc::strong_count(&clock),
        Arc::strong_count(&resolver),
    ];
    drop(coordinator);
    assert_eq!(Arc::strong_count(&held), 1);
    assert_eq!(Arc::strong_count(&recording), 1);
    counts
}

#[test]
fn constructor_retains_arcs_without_calls() {
    assert_eq!(constructor_counts()[0], 2);
}

#[test]
fn constructor_retains_backend_without_calls() {
    assert_eq!(constructor_counts()[1], 2);
}

#[test]
fn constructor_retains_isolation_without_calls() {
    assert_eq!(constructor_counts()[2], 2);
}

#[test]
fn constructor_retains_recording_without_calls() {
    assert_eq!(constructor_counts()[3], 2);
}

#[test]
fn constructor_retains_input_arcs_without_calls() {
    assert_eq!(&constructor_counts()[4..], &[2, 2, 2]);
}

#[test]
fn phase_bound_is_sixty_thousand_ms() {
    assert_eq!(signin_login::login_phase_ms(), 60_000);
}

#[test]
fn lifetime_bound_is_nine_hundred_thousand_ms() {
    assert_eq!(signin_login::login_lifetime_ms(), 900_000);
}

#[test]
fn dispose_bound_is_five_thousand_ms() {
    assert_eq!(signin_login::login_dispose_ms(), 5_000);
}

#[cfg(target_os = "linux")]
mod login_health_acceptance {
    use super::login_health_support::{Clock, Notices, Store};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
    use wefton_process::{clock::NativeClock, tree_supervision::native_tree_supervisor};
    use wefton_sign_in::login_health::{
        CliProbe, DEFAULT_INTERVAL, LoginProbe, PortCliProbe, ProbeOutcome, check_health,
    };

    struct FixtureDir(PathBuf);

    impl FixtureDir {
        fn new() -> Self {
            static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
            let base = std::path::absolute(std::env::temp_dir()).unwrap();
            for _ in 0..1000 {
                let path = base.join(format!(
                    "wefton-login-health-{}-{}",
                    std::process::id(),
                    SEQUENCE.fetch_add(1, Ordering::Relaxed)
                ));
                match std::fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => panic!("cannot create fixture directory: {err}"),
                }
            }
            panic!(
                "1000 login fixture directories already exist in {}",
                base.display()
            );
        }

        fn script(&self, name: &str, body: &str) -> PathBuf {
            let script = self.0.join(name);
            std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            script
        }
    }

    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn launch_in(cwd: &Path) -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            command: String::new(),
            argv: Vec::new(),
            cwd: cwd.to_path_buf(),
            environment: Default::default(),
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "login-health-test".into(),
                phase: "cleanup".into(),
                remaining_ms: 5000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }

    #[test]
    fn login_health_ignores_unselected_non_utf8_path() {
        use std::os::unix::ffi::OsStringExt;
        let dir = FixtureDir::new();
        let script = dir.script(
            "login-health-cli",
            "printf '%s\\n' '{\"id\":2,\"result\":{\"account\":{}}}'",
        );
        let cli = CliProbe {
            codex: script.clone(),
            muse: PathBuf::from(std::ffi::OsString::from_vec(vec![0xff])),
            grok: script,
            timeout: Duration::from_secs(3),
        };
        let process = native_tree_supervisor(false);
        let probe = PortCliProbe {
            cli: &cli,
            process: &process,
            clock: &NativeClock,
            request: launch_in(&dir.0),
            presence: wefton_sign_in::login_health::LoginPresence::default(),
        };
        assert_eq!(probe.probe("codex"), ProbeOutcome::Ok);
    }

    #[test]
    fn login_health_classification() {
        let dir = FixtureDir::new();
        let script = dir.script(
            "login-health-cli",
            r#"/bin/cat response; exit "$(/bin/cat status)""#,
        );
        let cli = CliProbe {
            codex: script.clone(),
            muse: script.clone(),
            grok: script,
            timeout: Duration::from_secs(3),
        };
        let process = native_tree_supervisor(false);
        let probe = PortCliProbe {
            cli: &cli,
            process: &process,
            clock: &NativeClock,
            request: launch_in(&dir.0),
            presence: wefton_sign_in::login_health::LoginPresence::default(),
        };
        for (runtime, status, output, expected) in [
            (
                "codex",
                "1",
                "refresh_token_reused",
                ProbeOutcome::RefreshReused,
            ),
            (
                "codex",
                "1",
                "Account credentials changed during refresh",
                ProbeOutcome::RefreshReused,
            ),
            (
                "codex",
                "1",
                "Authentication required",
                ProbeOutcome::NotLoggedIn,
            ),
            ("codex", "1", "JSON-RPC -32000", ProbeOutcome::NotLoggedIn),
            ("codex", "1", "HTTP 401", ProbeOutcome::Revoked),
            (
                "codex",
                "0",
                r#"{"id":2,"result":{"account":{"type":"chatgpt"}}}"#,
                ProbeOutcome::Ok,
            ),
            (
                "codex",
                "0",
                r#"{"id":2,"result":{"account":null}}"#,
                ProbeOutcome::NotLoggedIn,
            ),
            // The JSON answer decides first: a "401" in an account
            // e-mail address or a path means nothing.
            (
                "codex",
                "0",
                r#"{"id":2,"result":{"account":{"email":"agent401@example.com","cwd":"/work/agent401"}}}"#,
                ProbeOutcome::Ok,
            ),
            (
                "codex",
                "0",
                r#"{"id":2,"error":{"code":-32000,"message":"authentication required"}}"#,
                ProbeOutcome::NotLoggedIn,
            ),
            (
                "codex",
                "0",
                r#"{"id":2,"error":{"code":401,"message":"revoked"}}"#,
                ProbeOutcome::Revoked,
            ),
            (
                "codex",
                "1",
                r#"{"id":2,"result":{"account":null}}"#,
                ProbeOutcome::NotLoggedIn,
            ),
            ("muse", "1", "not logged in", ProbeOutcome::NotLoggedIn),
            ("grok", "0", r#"{"status":"ok"}"#, ProbeOutcome::Ok),
            (
                "grok",
                "1",
                "Error: Not signed in. To authenticate without a browser, run:\n  grok login --device-code",
                ProbeOutcome::NotLoggedIn,
            ),
            (
                "grok",
                "1",
                r#"{"status":"bad"}"#,
                ProbeOutcome::Unknown("bad".into()),
            ),
            (
                "codex",
                "0",
                "unrecognized",
                ProbeOutcome::Unknown("unrecognized response".into()),
            ),
        ] {
            std::fs::write(dir.0.join("response"), output).unwrap();
            std::fs::write(dir.0.join("status"), status).unwrap();
            assert_eq!(probe.probe(runtime), expected);
        }
    }

    #[test]
    fn login_health_schedule_and_notice() {
        let dir = FixtureDir::new();
        let script = dir.script(
            "login-health-cli",
            r#"IFS= read -r response < response
printf '%s\n' "$response""#,
        );
        let cli = CliProbe {
            codex: script.clone(),
            muse: script.clone(),
            grok: script,
            timeout: Duration::from_secs(3),
        };
        let process = native_tree_supervisor(false);
        let probe = PortCliProbe {
            cli: &cli,
            process: &process,
            clock: &NativeClock,
            request: launch_in(&dir.0),
            presence: wefton_sign_in::login_health::LoginPresence::default(),
        };
        let mut store = Store::default();
        let mut notices = Notices::default();
        let day = DEFAULT_INTERVAL;
        let now = UNIX_EPOCH + day;
        let response = dir.0.join("response");
        let ok = r#"{"id":2,"result":{"account":{}}}"#;
        std::fs::write(&response, format!("{ok}\n")).unwrap();
        assert_eq!(
            check_health(
                &probe,
                &mut store,
                &mut notices,
                "codex",
                &Clock(now),
                day,
                false
            )
            .unwrap()
            .outcome,
            ProbeOutcome::Ok
        );
        std::fs::write(&response, "HTTP 401\n").unwrap();
        assert!(
            check_health(
                &probe,
                &mut store,
                &mut notices,
                "codex",
                &Clock(now + day - Duration::from_secs(1)),
                day,
                false
            )
            .is_none()
        );
        assert!(notices.0.is_empty());
        let clock = Clock(now + day);
        assert_eq!(
            check_health(
                &probe,
                &mut store,
                &mut notices,
                "codex",
                &clock,
                day,
                false
            )
            .unwrap()
            .outcome,
            ProbeOutcome::Revoked
        );
        assert_eq!(notices.0, ["codex revoked"]);
        check_health(&probe, &mut store, &mut notices, "codex", &clock, day, true);
        assert_eq!(notices.0, ["codex revoked"]);
        std::fs::write(&response, format!("{ok}\n")).unwrap();
        check_health(&probe, &mut store, &mut notices, "codex", &clock, day, true);
        std::fs::write(&response, "HTTP 401\n").unwrap();
        check_health(&probe, &mut store, &mut notices, "codex", &clock, day, true);
        assert_eq!(notices.0, ["codex revoked", "codex revoked"]);

        std::fs::write(&response, "{\"status\":\"ok\"}\n").unwrap();
        check_health(&probe, &mut store, &mut notices, "grok", &clock, day, false);
        std::fs::write(&response, "{\"status\":\"sk-test-SECRET\"}\n").unwrap();
        check_health(&probe, &mut store, &mut notices, "grok", &clock, day, true);
        assert_eq!(
            notices.0,
            ["codex revoked", "codex revoked", "grok unknown"]
        );
    }

    #[test]
    fn login_health_fake_cli_and_timeout() {
        let dir = FixtureDir::new();
        let cli = CliProbe {
            codex: dir.script("login-health-codex", r#"[ "$1" = app-server ] || exit 2
input=$(/bin/cat)
case "$input" in *initialize*account/read*) printf '%s\n' '{"id":2,"result":{"account":{}}}' ;; *) exit 3 ;; esac"#),
            muse: dir.script("login-health-muse", r#"[ "$1" = usage ] && [ "$2" = --json ] || exit 2
printf '%s\n' 'not logged in'
exit 1"#),
            grok: dir.script("login-health-grok", r#"[ "$1" = usage ] && [ "$2" = --json ] || exit 2
printf '%s\n' '{"status":"ok"}'"#),
            timeout: Duration::from_secs(1),
        };
        let process = native_tree_supervisor(false);
        let probe = PortCliProbe {
            cli: &cli,
            process: &process,
            clock: &NativeClock,
            request: launch_in(&dir.0),
            presence: wefton_sign_in::login_health::LoginPresence::default(),
        };
        assert_eq!(probe.probe("openai.codex"), ProbeOutcome::Ok);
        assert_eq!(probe.probe("muse"), ProbeOutcome::NotLoggedIn);
        assert_eq!(probe.probe("grok"), ProbeOutcome::Ok);
        // Copilot/agy login health launches NO CLI at all;
        // before the first ACP open it reports Unknown with the manifest
        // hint (a spawn would have produced "spawn failed" instead).
        for runtime in ["agy", "copilot", "unverified.copilot"] {
            match probe.probe(runtime) {
                ProbeOutcome::Unknown(message) => {
                    assert!(
                        message.contains("unknown before first ACP open")
                            || message.contains("unknown runtime"),
                        "{runtime}: {message}"
                    );
                }
                other => panic!("{runtime}: expected Unknown, got {other:?}"),
            }
        }
        dir.script(
            "login-health-grok",
            "printf '%s' \"$$\" > pid\nexec sleep 3600",
        );
        assert_eq!(probe.probe("grok"), ProbeOutcome::Unknown("timeout".into()));
        let pid: u32 = std::fs::read_to_string(dir.0.join("pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            std::fs::metadata(format!("/proc/{pid}"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound,
            "the probe child must be reaped"
        );
    }

    #[test]
    fn login_health_timeout_kills_grandchild() {
        let dir = FixtureDir::new();
        let stub = dir.script(
            "login-health-grok",
            "sleep 3600 & echo $! > grandchild\necho $$ > root\nwait",
        );
        let cli = CliProbe {
            codex: stub.clone(),
            muse: stub.clone(),
            grok: stub,
            timeout: Duration::from_millis(300),
        };
        let process = native_tree_supervisor(false);
        let probe = PortCliProbe {
            cli: &cli,
            process: &process,
            clock: &NativeClock,
            request: launch_in(&dir.0),
            presence: wefton_sign_in::login_health::LoginPresence::default(),
        };
        assert_eq!(probe.probe("grok"), ProbeOutcome::Unknown("timeout".into()));
        for name in ["root", "grandchild"] {
            let pid: u32 = std::fs::read_to_string(dir.0.join(name))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while std::path::Path::new(&format!("/proc/{pid}")).exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "pid {pid} survived login-health timeout"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(test)]
mod acp_hint_tests {
    #[test]
    fn acp_login_hint_from_manifest() {
        assert_eq!(
            wefton_sign_in::login_health::acp_login_hint("github.copilot").as_deref(),
            Some(
                "Run `wefton login copilot`, and approve plain-text storage in `logins/github.copilot/config.json` inside wefton's data folder when it asks: wefton's sandbox cannot use the system credential store. / 請執行 `wefton login copilot`，並在詢問時同意以純文字存入 wefton 資料夾中的 `logins/github.copilot/config.json`：wefton 的沙箱無法使用系統金鑰存放區。"
            )
        );
        assert!(wefton_sign_in::login_health::acp_login_hint("unknown.runtime").is_none());
    }
}

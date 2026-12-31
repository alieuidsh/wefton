//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sign_in::signin_login::{
    LoginBounds, SigninCoordinator, SigninInputs, signin_coordinator,
};

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text,
        _ => "<missing reason>",
    }
}

struct IdleFs {
    result: Result<bool, WeftonError>,
    touches: AtomicUsize,
}

impl wefton_state_ports::store::StatePorts for IdleFs {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected store")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials")
    }
    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        panic!("unexpected project store")
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for IdleFs {
    fn entry_stat(
        &self,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        panic!("unexpected stat")
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        panic!("unexpected real path")
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        self.touches.fetch_add(1, Ordering::SeqCst);
        self.result.clone()
    }
    fn checked_path(
        &self,
        _: &Path,
        _: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        panic!("unexpected checked path")
    }
    fn acquire(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        panic!("unexpected acquire")
    }
    fn allocate_disposable_copy(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        panic!("unexpected copy")
    }
}

struct IdlePorts;

impl wefton_execution_ports::isolation_backend::IsolationBackend for IdlePorts {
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

impl wefton_feature_ports::isolation::IsolationService for IdlePorts {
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

impl wefton_sign_in::signin_record::SigninRecordingPort for IdlePorts {
    fn write(
        &self,
        _destination: wefton_sign_in::signin_record::SigninRecordingDestination,
        _record: &wefton_foundation::signin_record_value::SanitizedSigninRecord,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected construction call")
    }
}

fn obj(values: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        values
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn string(s: &str) -> JsonValue {
    JsonValue::String(s.to_string())
}

fn fixture_table(
    table: JsonValue,
    result: Result<bool, WeftonError>,
) -> (SigninCoordinator, Arc<IdleFs>) {
    let fs = Arc::new(IdleFs {
        result,
        touches: AtomicUsize::new(0),
    });
    let inputs = SigninInputs {
        login_table: table,
        cli_aliases: BTreeMap::from([
            (
                "amb".to_string(),
                vec!["openai.codex".to_string(), "api".to_string()],
            ),
            (
                "bad".to_string(),
                vec!["openai.codex".to_string(), "missing".to_string()],
            ),
            ("cx".to_string(), vec!["openai.codex".to_string()]),
            ("key".to_string(), vec!["api".to_string()]),
        ]),
        monotonic_now: Arc::new(|| panic!("unexpected clock")),
        bounds: LoginBounds {
            phase_ms: 1,
            lifetime_ms: 2,
            dispose_ms: 3,
        },
        redaction: wefton_foundation::signin_redact::SigninRedactionPolicy {
            trusted_log_paths: Vec::new(),
        },
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        recorded_sandbox: Arc::new(|_| panic!("unexpected resolver")),
    };
    (
        signin_coordinator(
            fs.clone(),
            Arc::new(IdlePorts),
            Arc::new(IdlePorts),
            Arc::new(IdlePorts),
            inputs,
        ),
        fs,
    )
}

fn login_table() -> JsonValue {
    obj(vec![
        (
            "runtimes",
            obj(vec![(
                "openai.codex",
                obj(vec![(
                    "status",
                    obj(vec![
                        ("command", string("codex")),
                        (
                            "args",
                            JsonValue::Array(vec![string("login"), string("status")]),
                        ),
                    ]),
                )]),
            )]),
        ),
        ("protectedFolders", JsonValue::Array(vec![string("shared")])),
    ])
}

fn login_args(name: Option<&str>) -> wefton_sign_in::signin_login::LoginArgs {
    wefton_sign_in::signin_login::LoginArgs {
        runtime_id: "openai.codex".to_string(),
        sandbox: None,
        name: name.map(str::to_string),
        network: None,
        log_only: false,
        logins_dir: None,
        storage: None,
        force_reuse: false,
        dry_run: false,
        actor: "human:tester".to_string(),
        data_dir: std::path::PathBuf::from("/data"),
    }
}

#[test]
fn f38_run_login_wires_folder_name_decision() {
    let (service, fs) = fixture_table(login_table(), Ok(true));
    let mut lines: Vec<String> = Vec::new();
    let error = wefton_sign_in::signin_login::run_login(
        &service,
        &login_args(Some("Bad Name")),
        &mut |line: &str| lines.push(line.to_string()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "login_folder_name_invalid");
    assert!(lines.is_empty());

    assert_eq!(fs.touches.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn f38_run_login_refuses_protected_folder() {
    let (service, fs) = fixture_table(login_table(), Ok(true));
    let mut lines: Vec<String> = Vec::new();
    let error = wefton_sign_in::signin_login::run_login(
        &service,
        &login_args(Some("shared")),
        &mut |line: &str| lines.push(line.to_string()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&error), "login_folder_protected");
    assert_eq!(
        error.details.get("name"),
        Some(&JsonValue::String("shared".to_string()))
    );
    assert!(lines.is_empty());
    assert_eq!(fs.touches.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn f38_run_login_valid_name_still_needs_launch() {
    let (service, fs) = fixture_table(login_table(), Ok(true));
    let mut lines: Vec<String> = Vec::new();
    let error = wefton_sign_in::signin_login::run_login(
        &service,
        &login_args(Some("good-name")),
        &mut |line: &str| lines.push(line.to_string()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(reason_of(&error), "login_launch_unavailable");
    assert!(lines.is_empty());
    assert_eq!(fs.touches.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn f38_run_login_folder_refusals_are_bilingual() {
    let (service, fs) = fixture_table(login_table(), Ok(true));
    for (name, reason, english, chinese) in [
        (
            "shared",
            "login_folder_protected",
            "host-derived login folder",
            "主機衍生的登入資料夾",
        ),
        (
            "Bad Name",
            "login_folder_name_invalid",
            "plain lower-case",
            "小寫",
        ),
    ] {
        for force_reuse in [false, true] {
            let mut args = login_args(Some(name));
            args.force_reuse = force_reuse;
            let error = wefton_sign_in::signin_login::run_login(&service, &args, &mut |_| {
                panic!("refusal must not print output")
            })
            .unwrap_err();
            assert_eq!(reason_of(&error), reason);
            assert!(error.message.contains(english), "{}", error.message);
            assert!(
                error.message.contains(chinese),
                "missing zh-TW: {}",
                error.message
            );
        }
    }
    assert_eq!(fs.touches.load(Ordering::SeqCst), 0);
}

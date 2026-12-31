pub(crate) use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
pub(crate) use wefton_feature_ports::signin::SigninService;
pub(crate) use wefton_foundation::core_error::{ErrorCode, JsonValue as J, WeftonError};
pub(crate) use wefton_sign_in::signin_login::{
    LoginBounds, SigninCoordinator, SigninInputs, signin_coordinator,
};
struct Poison;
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
pub(crate) const ABSOLUTE_LOGIN: &str = if cfg!(windows) {
    r"C:\fake\login"
} else {
    "/fake/login"
};
pub(crate) struct Fake {
    result: Result<bool, WeftonError>,
    pub(crate) calls: AtomicUsize,
}
impl wefton_state_ports::store::StatePorts for Fake {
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
impl wefton_state_ports::filesystem::FilesystemPort for Fake {
    fn entry_stat(
        &self,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        panic!("unexpected stat")
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        panic!("unexpected real path")
    }
    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        assert!(path == Path::new(ABSOLUTE_LOGIN), "selected path");
        self.calls.fetch_add(1, Ordering::SeqCst);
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
pub(crate) fn obj(values: Vec<(&str, J)>) -> J {
    J::Object(
        values
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}
pub(crate) fn string(s: &str) -> J {
    J::String(s.to_string())
}
pub(crate) fn fixture(
    folder: Option<&str>,
    result: Result<bool, WeftonError>,
) -> (SigninCoordinator, Arc<Fake>) {
    fixture_value(folder.map(string), result)
}
pub(crate) fn fixture_value(
    folder: Option<J>,
    result: Result<bool, WeftonError>,
) -> (SigninCoordinator, Arc<Fake>) {
    let mut row = vec![(
        "status",
        obj(vec![
            ("command", string("codex")),
            ("args", J::Array(vec![string("login"), string("status")])),
        ]),
    )];
    if let Some(path) = folder {
        row.push(("hostLoginDir", path));
    }
    let table = obj(vec![
        ("runtimes", obj(vec![("openai.codex", obj(row))])),
        ("no_login", obj(vec![("api", string("api key"))])),
    ]);
    fixture_table(table, result)
}
pub(crate) fn fixture_table(
    table: J,
    result: Result<bool, WeftonError>,
) -> (SigninCoordinator, Arc<Fake>) {
    fixture_aliases(
        table,
        BTreeMap::from([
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
        result,
    )
}
pub(crate) fn fixture_aliases(
    table: J,
    aliases: BTreeMap<String, Vec<String>>,
    result: Result<bool, WeftonError>,
) -> (SigninCoordinator, Arc<Fake>) {
    fixture_aliases_held(
        table,
        aliases,
        result,
        Arc::new(wefton_foundation::redact::held_value_registry()),
    )
}
pub(crate) fn fixture_aliases_held(
    table: J,
    aliases: BTreeMap<String, Vec<String>>,
    result: Result<bool, WeftonError>,
    held: Arc<wefton_foundation::redact::HeldValueRegistry>,
) -> (SigninCoordinator, Arc<Fake>) {
    let fs = Arc::new(Fake {
        result,
        calls: AtomicUsize::new(0),
    });
    let inputs = SigninInputs {
        login_table: table,
        cli_aliases: aliases,
        monotonic_now: Arc::new(|| panic!("unexpected clock")),
        bounds: LoginBounds {
            phase_ms: 1,
            lifetime_ms: 2,
            dispose_ms: 3,
        },
        redaction: wefton_foundation::signin_redact::SigninRedactionPolicy {
            trusted_log_paths: Vec::new(),
        },
        held,
        recorded_sandbox: Arc::new(|_| panic!("unexpected resolver")),
    };
    (
        signin_coordinator(
            fs.clone(),
            Arc::new(Poison),
            Arc::new(Poison),
            Arc::new(Poison),
            inputs,
        ),
        fs,
    )
}
pub(crate) fn expected_error(id: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::from([
            ("reason".to_string(), string("login_unsupported")),
            ("pluginId".to_string(), string(id)),
        ]),
    }
}
pub(crate) fn edge_fixture(value: Option<J>, runtimes: bool) -> (SigninCoordinator, Arc<Fake>) {
    let status = obj(vec![
        ("command", string("codex")),
        ("args", J::Array(vec![string("login"), string("status")])),
    ]);
    let mut row = vec![("hostLoginDir", string(ABSOLUTE_LOGIN))];
    if runtimes {
        row.push(("status", status));
    } else if let Some(v) = value.clone() {
        row.push(("status", v));
    }
    let mut table = vec![("no_login", obj(vec![("api", string("api key"))]))];
    match (runtimes, value) {
        (true, Some(v)) => table.push(("runtimes", v)),
        (true, None) => {}
        (false, _) => table.push(("runtimes", obj(vec![("openai.codex", obj(row))]))),
    }
    fixture_table(obj(table), Ok(true))
}
pub(crate) fn edge_error(value: Option<J>, runtimes: bool, status: bool) -> (WeftonError, usize) {
    let (service, fs) = edge_fixture(value, runtimes);
    let error = if status {
        service
            .login_status("openai.codex")
            .expect_err("invalid table")
    } else {
        service
            .plan_login("openai.codex")
            .expect_err("invalid table")
    };
    (error, fs.calls.load(Ordering::SeqCst))
}

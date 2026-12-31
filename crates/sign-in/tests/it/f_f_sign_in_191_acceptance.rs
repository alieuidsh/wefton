use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_feature_ports::signin::SigninService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sign_in::signin_login::{LoginBounds, SigninInputs, signin_coordinator};
use wefton_state_ports::credentials::{
    CredentialLease, CredentialPort, credential_reference, credential_reference_text,
};

const SECRET: &[u8] = b"sign-in-191-secret";

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}
fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}
fn reason(err: &WeftonError) -> String {
    match err.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}
fn expect_reason<T>(result: Result<T, WeftonError>, code: ErrorCode, why: &str) {
    let err = match result {
        Ok(_) => panic!("{why} returned Ok"),
        Err(err) => err,
    };
    assert_eq!(err.code, code, "{err:?}");
    assert_eq!(reason(&err), why, "{err:?}");
    assert!(
        !format!("{err:?}").contains("sign-in-191-secret"),
        "{err:?}"
    );
}

enum RootKind {
    Closed,
    Unavailable,
    Path(PathBuf),
}
enum EngineStep {
    Done(i32, Vec<u8>, Vec<u8>),
    Stop(WeftonError),
}
struct HeldSecret {
    reference: String,
    context: UsageLaunchContext,
    secret: Vec<u8>,
    close_fails: bool,
}
struct HeldLease {
    secret: Vec<u8>,
    context: UsageLaunchContext,
    close_fails: bool,
}
struct SeatPorts {
    root: RootKind,
    saved: Option<HeldSecret>,
    acquired: Mutex<Vec<(String, UsageLaunchContext)>>,
    replies: Mutex<Vec<EngineStep>>,
    calls: Mutex<Vec<(Vec<String>, Duration)>>,
}
impl wefton_state_ports::store::StatePorts for SeatPorts {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("store was not selected")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("audit was not selected")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn CredentialPort {
        if self.saved.is_none() {
            panic!("credential port was not selected");
        }
        self
    }
    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        panic!("project store was not selected")
    }
}
impl wefton_state_ports::filesystem::FilesystemPort for SeatPorts {
    fn entry_stat(
        &self,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        panic!("entry stat was not selected")
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        panic!("real path was not selected")
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        panic!("readable dir was not selected")
    }
    fn checked_path(
        &self,
        _: &Path,
        _: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        panic!("checked path was not selected")
    }
    fn acquire(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        panic!("filesystem acquire was not selected")
    }
    fn allocate_disposable_copy(
        &self,
        _: &wefton_state_ports::filesystem::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        panic!("disposable copy was not selected")
    }
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        match &self.root {
            RootKind::Closed => panic!("bound data root was not selected"),
            RootKind::Unavailable => Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "bound data root identity is unavailable".into(),
                details: BTreeMap::new(),
            }),
            RootKind::Path(path) => Ok(path.clone()),
        }
    }
}
impl CredentialLease for HeldLease {
    fn launch_context(&self) -> &UsageLaunchContext {
        &self.context
    }
    fn with_secret(
        &self,
        use_secret: &mut dyn FnMut(&[u8]) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        use_secret(&self.secret)
    }
    fn persist_refresh_token(
        &mut self,
        _: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        panic!("credential refresh was not selected")
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        if self.close_fails {
            Err(WeftonError {
                code: ErrorCode::IoError,
                message: "credential lease close failed".into(),
                details: BTreeMap::from([("reason".into(), s("credential_lease_close_failed"))]),
            })
        } else {
            Ok(())
        }
    }
}
impl CredentialPort for SeatPorts {
    fn save(
        &self,
        _: &UsageLaunchContext,
        _: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        panic!("credential save was not selected")
    }
    fn acquire(
        &self,
        reference: &wefton_state_ports::credentials::CredentialReference,
        context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        let saved = self
            .saved
            .as_ref()
            .expect("credential port was not selected");
        let text = credential_reference_text(reference).to_string();
        self.acquired
            .lock()
            .expect("acquired")
            .push((text.clone(), context.clone()));
        if text != saved.reference || context != &saved.context {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "credential store identity or access mismatch".into(),
                details: BTreeMap::from([("reason".into(), s("credential_store_refused"))]),
            });
        }
        Ok(Box::new(HeldLease {
            secret: saved.secret.clone(),
            context: context.clone(),
            close_fails: saved.close_fails,
        }))
    }
}
impl wefton_execution_ports::isolation_backend::IsolationBackend for SeatPorts {
    fn engine_command(
        &self,
        argv: &[String],
        timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.calls
            .lock()
            .expect("calls")
            .push((argv.to_vec(), timeout));
        let step = self.replies.lock().expect("replies").pop();
        match step {
            Some(EngineStep::Done(code, out, err)) => Ok((code, out, err)),
            Some(EngineStep::Stop(error)) => Err(error),
            None => panic!("engine command was not selected: {argv:?}"),
        }
    }
    fn probe(
        &self,
        _: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        panic!("probe was not selected")
    }
    fn spawn(
        &self,
        _: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        panic!("spawn was not selected")
    }
    fn network_apply(
        &self,
        _: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        panic!("network apply was not selected")
    }
    fn exec_bounded(
        &self,
        _: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        panic!("exec bounded was not selected")
    }
}
struct Idle;
impl wefton_feature_ports::isolation::IsolationService for Idle {
    fn authorize_launch(
        &self,
        _: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError> {
        panic!("authorize launch was not selected")
    }
    fn prepare_mount(
        &self,
        _: &wefton_feature_ports::isolation::MountPlan,
    ) -> Result<wefton_feature_ports::isolation::MountPlan, WeftonError> {
        panic!("prepare mount was not selected")
    }
    fn credential_context(&self, _: &str) -> Result<UsageLaunchContext, WeftonError> {
        panic!("credential context was not selected")
    }
    fn egress_plan(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::isolation::EgressPlan, WeftonError> {
        panic!("egress plan was not selected")
    }
    fn launch_context(&self, _: &str) -> Result<UsageLaunchContext, WeftonError> {
        panic!("launch context was not selected")
    }
}
impl wefton_sign_in::signin_record::SigninRecordingPort for Idle {
    fn write(
        &self,
        _: wefton_sign_in::signin_record::SigninRecordingDestination,
        _: &wefton_foundation::signin_record_value::SanitizedSigninRecord,
    ) -> Result<(), WeftonError> {
        panic!("recording was not selected")
    }
}

fn seat(root: RootKind, saved: Option<HeldSecret>, replies: Vec<EngineStep>) -> Arc<SeatPorts> {
    Arc::new(SeatPorts {
        root,
        saved,
        acquired: Mutex::new(Vec::new()),
        replies: Mutex::new(replies),
        calls: Mutex::new(Vec::new()),
    })
}
fn coordinator(
    table: JsonValue,
    ports: Arc<SeatPorts>,
) -> wefton_sign_in::signin_login::SigninCoordinator {
    let inputs = SigninInputs {
        login_table: table,
        cli_aliases: BTreeMap::new(),
        monotonic_now: Arc::new(|| panic!("clock was not selected")),
        bounds: LoginBounds {
            phase_ms: 60_000,
            lifetime_ms: 900_000,
            dispose_ms: 5_000,
        },
        redaction: wefton_foundation::signin_redact::SigninRedactionPolicy {
            trusted_log_paths: Vec::new(),
        },
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        recorded_sandbox: Arc::new(|_| panic!("recorded sandbox was not selected")),
    };
    signin_coordinator(ports.clone(), ports, Arc::new(Idle), Arc::new(Idle), inputs)
}
fn runtime(id: &str, fields: Vec<(&str, JsonValue)>) -> JsonValue {
    obj(vec![("runtimes", obj(vec![(id, obj(fields))]))])
}
fn binding(
    reference: &str,
    root: &str,
    ctx_ref: Option<&str>,
    launch: &str,
    identity: &str,
) -> JsonValue {
    obj(vec![
        ("reference", s(reference)),
        ("dataRoot", s(root)),
        ("effectiveOsIdentity", s(identity)),
        ("launchContextRef", s(launch)),
        (
            "credentialReference",
            match ctx_ref {
                Some(text) => s(text),
                None => JsonValue::Null,
            },
        ),
        (
            "accessRequirements",
            JsonValue::Array(vec![s("usage-reading")]),
        ),
    ])
}
#[cfg(windows)]
const DATA_ROOT: &str = r"C:\wefton";
#[cfg(not(windows))]
const DATA_ROOT: &str = "/var/lib/wefton";
#[cfg(windows)]
const OTHER_DATA_ROOT: &str = r"C:\other";
#[cfg(not(windows))]
const OTHER_DATA_ROOT: &str = "/var/lib/other";
const REFERENCE: &str = "WEFTON_SAVED_API_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
fn launch_context(launch: &str) -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: "uid:1".into(),
        launch_context_ref: launch.into(),
        credential_reference: None,
        access_requirements: vec!["usage-reading".into()],
    }
}
fn held(context: UsageLaunchContext, close_fails: bool) -> HeldSecret {
    assert!(credential_reference(REFERENCE).is_ok());
    HeldSecret {
        reference: REFERENCE.to_string(),
        context,
        secret: SECRET.to_vec(),
        close_fails,
    }
}

#[test]
fn credential_reference_refuses_absent_binding() {
    let ports = seat(RootKind::Closed, None, Vec::new());
    let coord = coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports);
    expect_reason(
        coord.credential_reference("vendor.codex"),
        ErrorCode::Unsupported,
        "credential_binding_unavailable",
    );
}
#[test]
fn credential_reference_refuses_inconsistent_reference() {
    let ports = seat(RootKind::Closed, None, Vec::new());
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding("not-a-reference", DATA_ROOT, None, "launch-191", "uid:1"),
        )],
    );
    expect_reason(
        coordinator(row, ports).credential_reference("vendor.codex"),
        ErrorCode::Forbidden,
        "credential_binding_inconsistent",
    );
}
#[test]
fn credential_reference_refuses_relative_data_root() {
    let ports = seat(RootKind::Closed, None, Vec::new());
    let reference = "WEFTON_SAVED_API_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(reference, "relative/root", None, "launch-191", "uid:1"),
        )],
    );
    expect_reason(
        coordinator(row, ports).credential_reference("vendor.codex"),
        ErrorCode::Forbidden,
        "credential_binding_inconsistent",
    );
}
#[test]
fn credential_reference_refuses_context_reference_mismatch() {
    let ports = seat(RootKind::Closed, None, Vec::new());
    let reference = "WEFTON_SAVED_API_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let other = "WEFTON_SAVED_API_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(reference, DATA_ROOT, Some(other), "launch-191", "uid:1"),
        )],
    );
    expect_reason(
        coordinator(row, ports).credential_reference("vendor.codex"),
        ErrorCode::Forbidden,
        "credential_binding_inconsistent",
    );
}
#[test]
fn credential_reference_refuses_mismatched_data_root() {
    let ports = seat(RootKind::Path(PathBuf::from(DATA_ROOT)), None, Vec::new());
    let reference = "WEFTON_SAVED_API_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(reference, OTHER_DATA_ROOT, None, "launch-191", "uid:1"),
        )],
    );
    expect_reason(
        coordinator(row, ports).credential_reference("vendor.codex"),
        ErrorCode::Forbidden,
        "credential_binding_inconsistent",
    );
}
#[test]
fn credential_reference_refuses_unavailable_data_root() {
    let ports = seat(RootKind::Unavailable, None, Vec::new());
    let reference = "WEFTON_SAVED_API_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(reference, DATA_ROOT, None, "launch-191", "uid:1"),
        )],
    );
    expect_reason(
        coordinator(row, ports).credential_reference("vendor.codex"),
        ErrorCode::Unsupported,
        "credential_binding_unavailable",
    );
}
#[test]
fn credential_reference_unknown_runtime_is_login_unsupported() {
    let ports = seat(RootKind::Closed, None, Vec::new());
    expect_reason(
        coordinator(runtime("vendor.codex", vec![]), ports).credential_reference("missing"),
        ErrorCode::InvalidInput,
        "login_unsupported",
    );
}
#[test]
fn credential_reference_acquires_selected_binding() {
    let context = launch_context("launch-191");
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(REFERENCE, DATA_ROOT, None, "launch-191", "uid:1"),
        )],
    );
    let ports = seat(
        RootKind::Path(PathBuf::from(DATA_ROOT)),
        Some(held(context.clone(), false)),
        Vec::new(),
    );
    let acquired = coordinator(row, ports.clone())
        .credential_reference("vendor.codex")
        .expect("acquire");
    assert_eq!(acquired, wefton_feature_ports::signin::CredentialReference);
    let shown = format!("{acquired:?}");
    assert!(!shown.contains("sign-in-191-secret"));
    assert!(!shown.contains(REFERENCE));
    {
        let calls = ports.acquired.lock().expect("acquired");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, REFERENCE);
        assert_eq!(calls[0].1, context);
    }
    let again = ports
        .acquire(
            &credential_reference(REFERENCE).expect("reference"),
            &context,
        )
        .expect("reacquire");
    again
        .with_secret(&mut |bytes| {
            assert_eq!(bytes, SECRET);
            Ok(())
        })
        .expect("secret");
    again.close().expect("close");
}
#[test]
fn credential_reference_propagates_acquire_failure() {
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(REFERENCE, DATA_ROOT, None, "other-launch", "uid:1"),
        )],
    );
    let ports = seat(
        RootKind::Path(PathBuf::from(DATA_ROOT)),
        Some(held(launch_context("launch-191"), false)),
        Vec::new(),
    );
    expect_reason(
        coordinator(row, ports.clone()).credential_reference("vendor.codex"),
        ErrorCode::Forbidden,
        "credential_store_refused",
    );
    assert_eq!(ports.acquired.lock().expect("acquired").len(), 1);
}
#[test]
fn credential_reference_propagates_close_failure() {
    let context = launch_context("launch-191");
    let row = runtime(
        "vendor.codex",
        vec![(
            "credentialBinding",
            binding(REFERENCE, DATA_ROOT, None, "launch-191", "uid:1"),
        )],
    );
    let ports = seat(
        RootKind::Path(PathBuf::from(DATA_ROOT)),
        Some(held(context, true)),
        Vec::new(),
    );
    expect_reason(
        coordinator(row, ports).credential_reference("vendor.codex"),
        ErrorCode::IoError,
        "credential_lease_close_failed",
    );
}

fn volume(runtime: &str, name: &str, created: Option<&str>) -> Vec<u8> {
    let created = match created {
        Some(text) => format!(",\"CreatedAt\":\"{text}\""),
        None => String::new(),
    };
    format!(
        "[{{\"Labels\":{{\"WEFTON_LOGIN\":\"true\",\"WEFTON_RUNTIME\":\"{runtime}\",\"WEFTON_LOGIN_NAME\":\"{name}\"}}{created}}}]"
    ).into_bytes()
}
fn inspect(bytes: Vec<u8>) -> EngineStep {
    EngineStep::Done(0, bytes, Vec::new())
}
fn calls_of(ports: &SeatPorts) -> Vec<(Vec<String>, Duration)> {
    ports.calls.lock().expect("calls").clone()
}

#[test]
fn earlier_login_store_reports_owned_idle_volume() {
    let bytes = volume("vendor.codex", "alpha", Some("2024-03-01T12:00:00Z"));
    let ports = seat(
        RootKind::Closed,
        None,
        vec![
            EngineStep::Done(0, b"[]".to_vec(), Vec::new()),
            inspect(bytes),
        ],
    );
    let coord = coordinator(
        runtime("vendor.codex", vec![("folder", s("alpha"))]),
        ports.clone(),
    );
    let record = coord
        .earlier_login_store("codex")
        .expect("store")
        .expect("some");
    assert!(record.owned);
    assert!(!record.in_use);
    assert_eq!(
        record.label,
        "found a sign-in from an earlier wefton install (created 2024-03-01T12:00:00Z)"
    );
    let created = record.created.expect("created");
    assert_eq!(
        created
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_secs(),
        1_709_294_400
    );
    let calls = calls_of(&ports);
    assert_eq!(
        calls[0].0,
        vec!["volume", "inspect", "wefton-login-vendor.codex-alpha"]
    );
    assert_eq!(calls[0].1, Duration::from_millis(60_000));
    assert_eq!(
        calls[1].0,
        vec![
            "ps",
            "-a",
            "--filter",
            "volume=wefton-login-vendor.codex-alpha",
            "--format",
            "json"
        ]
    );
    assert!(
        calls
            .iter()
            .all(|call| !call.0.iter().any(|arg| arg == "ls"))
    );
}
#[test]
fn earlier_login_store_reports_volume_in_use() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![
            EngineStep::Done(0, b"[{\"Id\":\"c1\"}]".to_vec(), Vec::new()),
            inspect(volume(
                "vendor.codex",
                "alpha",
                Some("2024-03-01T12:00:00Z"),
            )),
        ],
    );
    let record = coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
        .earlier_login_store("vendor.codex")
        .expect("store")
        .expect("some");
    assert!(record.in_use && record.owned);
}
#[test]
fn earlier_login_store_absence_is_none() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![EngineStep::Done(
            1,
            Vec::new(),
            b"Error: No Such Volume".to_vec(),
        )],
    );
    let found = coordinator(
        runtime("vendor.codex", vec![("folder", s("alpha"))]),
        ports.clone(),
    )
    .earlier_login_store("vendor.codex")
    .expect("absence");
    assert!(found.is_none());
    assert_eq!(calls_of(&ports).len(), 1);
}
#[test]
fn earlier_login_store_refuses_ambiguous_absence_diagnostic() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![EngineStep::Done(
            1,
            Vec::new(),
            b"Error: no such volume, engine is unavailable".to_vec(),
        )],
    );
    expect_reason(
        coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
            .earlier_login_store("vendor.codex"),
        ErrorCode::IoError,
        "login_store_inspect_failed",
    );
}
#[test]
fn earlier_login_store_refuses_without_selected_name() {
    let ports = seat(RootKind::Closed, None, Vec::new());
    expect_reason(
        coordinator(runtime("vendor.codex", vec![]), ports).earlier_login_store("vendor.codex"),
        ErrorCode::Unsupported,
        "login_store_selection_unavailable",
    );
}
#[test]
fn earlier_login_store_uses_custom_name() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![EngineStep::Done(1, b"no such volume".to_vec(), Vec::new())],
    );
    let row = runtime(
        "vendor.codex",
        vec![("folder", s("alpha")), ("selectedName", s("custom1"))],
    );
    assert!(
        coordinator(row, ports.clone())
            .earlier_login_store("vendor.codex")
            .expect("none")
            .is_none()
    );
    assert_eq!(
        calls_of(&ports)[0].0,
        vec!["volume", "inspect", "wefton-login-vendor.codex-custom1"]
    );
}
#[test]
fn earlier_login_store_refuses_label_conflict() {
    let bytes = volume("other.runtime", "alpha", None);
    let ports = seat(RootKind::Closed, None, vec![inspect(bytes)]);
    expect_reason(
        coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
            .earlier_login_store("vendor.codex"),
        ErrorCode::Forbidden,
        "login_volume_conflict",
    );
}
#[test]
fn earlier_login_store_refuses_inspect_failure() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![EngineStep::Done(1, b"Error: boom".to_vec(), Vec::new())],
    );
    expect_reason(
        coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
            .earlier_login_store("vendor.codex"),
        ErrorCode::IoError,
        "login_store_inspect_failed",
    );
}
#[test]
fn earlier_login_store_refuses_malformed_metadata() {
    let ports = seat(RootKind::Closed, None, vec![inspect(b"[]".to_vec())]);
    expect_reason(
        coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
            .earlier_login_store("vendor.codex"),
        ErrorCode::IoError,
        "login_store_metadata_malformed",
    );
}
#[test]
fn earlier_login_store_refuses_unknown_use() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![
            EngineStep::Done(1, b"ps failed".to_vec(), Vec::new()),
            inspect(volume("vendor.codex", "alpha", None)),
        ],
    );
    expect_reason(
        coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
            .earlier_login_store("vendor.codex"),
        ErrorCode::IoError,
        "login_store_use_unknown",
    );
}
#[test]
fn earlier_login_store_date_unavailable() {
    let ports = seat(
        RootKind::Closed,
        None,
        vec![
            EngineStep::Done(0, b"[]".to_vec(), Vec::new()),
            inspect(volume("vendor.codex", "alpha", Some("yesterday"))),
        ],
    );
    let record = coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
        .earlier_login_store("vendor.codex")
        .expect("store")
        .expect("some");
    assert!(record.created.is_none());
    assert_eq!(
        record.label,
        "found a sign-in from an earlier wefton install (created date unavailable)"
    );
    assert!(record.owned);
}
#[test]
fn earlier_login_store_propagates_engine_failure() {
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: "engine down".into(),
        details: BTreeMap::from([("reason".into(), s("deadline"))]),
    };
    let ports = seat(RootKind::Closed, None, vec![EngineStep::Stop(error)]);
    expect_reason(
        coordinator(runtime("vendor.codex", vec![("folder", s("alpha"))]), ports)
            .earlier_login_store("vendor.codex"),
        ErrorCode::IoError,
        "deadline",
    );
}

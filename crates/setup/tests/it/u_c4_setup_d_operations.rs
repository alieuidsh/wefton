use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::process::{ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::signin::SigninService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_setup::front::SetupExitCode;
use wefton_setup::operations::{
    PendingLoginState, SetupOperations, login_status_poll_interval_ms, operation_exit_code,
    operation_timing_logged, pending_login_state, poll_login_status, run_setup_operation,
    setup_operations,
};
use wefton_setup_rules::front_args::{SetupFront, SetupFrontArgs, SetupOperation};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{DurableCommit, StatePorts, StorePort};

fn host_path(unix: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{unix}"))
    } else {
        PathBuf::from(unix)
    }
}

fn fake_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fake port: not reached by this test".to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
struct CountingCred {
    calls: AtomicUsize,
}

impl CredentialPort for CountingCred {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
}

struct FakeState {
    store: wefton_testkit::FakeStore,
    audit: wefton_testkit::FakeAudit,
    fs: wefton_testkit::FakeFilesystemPort,
    cred: CountingCred,
}

impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(fake_error())
    }

    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.cred
    }
}

#[derive(Default)]
struct CountingSignin {
    calls: AtomicUsize,
}

impl SigninService for CountingSignin {
    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<wefton_feature_ports::signin::LoginStoreRecord>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }

    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::CredentialReference, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
}

#[derive(Default)]
struct CountingProcess {
    spawns: AtomicUsize,
}

impl ProcessPort for CountingProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(fake_error())
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(fake_error())
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fake_error())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(fake_error())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(fake_error())
    }
}

struct Harness {
    ops: SetupOperations,
    state: Arc<FakeState>,
    signin: Arc<CountingSignin>,
    process: Arc<CountingProcess>,
}

fn harness() -> Harness {
    let state = Arc::new(FakeState {
        store: wefton_testkit::FakeStore::new(),
        audit: wefton_testkit::FakeAudit::new(),
        fs: wefton_testkit::FakeFilesystemPort::new(),
        cred: CountingCred::default(),
    });
    let signin = Arc::new(CountingSignin::default());
    let process = Arc::new(CountingProcess::default());
    let ops = setup_operations(state.clone(), signin.clone(), process.clone());
    Harness {
        ops,
        state,
        signin,
        process,
    }
}

fn flat(confirmed: bool) -> SetupFrontArgs {
    SetupFrontArgs {
        front: SetupFront::Operation,
        operation: None,
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: None,
        overwrite: false,
        confirmed,
    }
}

fn run(
    h: &Harness,
    operation: SetupOperation,
    args: &SetupFrontArgs,
    dir: Option<&Path>,
) -> JsonValue {
    match run_setup_operation(&h.ops, operation, args, dir) {
        Ok(value) => value,
        Err(_) => panic!("operation refused unexpectedly"),
    }
}

fn obj<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn unavailable() -> JsonValue {
    obj([("available", JsonValue::Bool(false))])
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wefton-c4-setup-d-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the fixture directory is readable")
        .map(|entry| {
            entry
                .expect("the directory entry is readable")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn listed_ops() -> [SetupOperation; 6] {
    [
        SetupOperation::Discover,
        SetupOperation::Action,
        SetupOperation::LoginPrepare,
        SetupOperation::PrepareSettings,
        SetupOperation::SkillsCopy,
        SetupOperation::ApiTest,
    ]
}

#[test]
fn f3_operation_exit_code_available_false_is_2() {
    let result = obj([("available", JsonValue::Bool(false))]);
    assert!(matches!(
        operation_exit_code(&result),
        SetupExitCode::Invalid
    ));
}

#[test]
fn f3_operation_exit_code_other_result_is_0() {
    let result = obj([("actions", JsonValue::Array(Vec::new()))]);
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn f3_operation_exit_code_available_true_is_0() {
    let result = obj([
        ("available", JsonValue::Bool(true)),
        ("id", JsonValue::String("login-1".to_string())),
    ]);
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn f3d_login_status_poll_interval_is_200_ms() {
    assert_eq!(login_status_poll_interval_ms(), 200);
}

#[test]
fn f3d_pending_login_state_running() {
    assert!(matches!(
        pending_login_state("running"),
        Some(PendingLoginState::Running)
    ));
}

#[test]
fn f3d_pending_login_state_waiting() {
    assert!(matches!(
        pending_login_state("waiting"),
        Some(PendingLoginState::Waiting)
    ));
}

#[test]
fn f3d_pending_login_state_checking() {
    assert!(matches!(
        pending_login_state("checking"),
        Some(PendingLoginState::Checking)
    ));
}

#[test]
fn f3d_pending_login_state_terminal_is_none() {
    for state in ["complete", "failed", "cancelled"] {
        assert!(pending_login_state(state).is_none(), "{state} is terminal");
    }
}

#[test]
fn f3g_timing_logged_for_confirmed_listed_ops() {
    for operation in listed_ops() {
        assert!(operation_timing_logged(operation, true, true));
    }
}

#[test]
fn f3g_timing_not_logged_when_unconfirmed() {
    for operation in listed_ops() {
        assert!(!operation_timing_logged(operation, false, true));
    }
}

#[test]
fn f3g_timing_not_logged_for_unknown_action() {
    assert!(!operation_timing_logged(
        SetupOperation::Action,
        true,
        false
    ));
}

#[test]
fn f3g_timing_not_logged_for_unlisted_ops() {
    let unlisted = [
        SetupOperation::Actions,
        SetupOperation::Describe,
        SetupOperation::Skills,
        SetupOperation::LoginStart,
        SetupOperation::LoginStatus,
    ];
    for operation in unlisted {
        assert!(!operation_timing_logged(operation, true, true));
    }
}

#[test]
fn b15_unconfirmed_discover_creates_no_state() {
    let h = harness();
    let dir = scratch("b15-unconfirmed");
    let result = run(&h, SetupOperation::Discover, &flat(false), Some(&dir));
    assert_eq!(result, unavailable());
    assert!(!dir.exists(), "an unconfirmed preview creates no data dir");
    assert!(!dir.join("setup").join("session.log").exists());
}

#[test]
fn b15_confirmed_discover_absent_dir_creates_nothing() {
    let h = harness();
    let dir = scratch("b15-absent");
    let result = run(&h, SetupOperation::Discover, &flat(true), Some(&dir));
    assert_eq!(result, unavailable());
    assert!(!dir.exists(), "no data dir is created for an absent one");
}

#[test]
fn w203b_unconfirmed_action_leaves_dir_empty() {
    let h = harness();
    let dir = scratch("w203b-unconfirmed");
    std::fs::create_dir_all(&dir).expect("the fixture directory is created");
    let mut args = flat(false);
    args.name = Some("win32-git".to_string());
    let result = run(&h, SetupOperation::Action, &args, Some(&dir));
    assert_eq!(result, unavailable());
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(listing(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn w203b_unknown_action_leaves_dir_empty() {
    let h = harness();
    let dir = scratch("w203b-unknown");
    std::fs::create_dir_all(&dir).expect("the fixture directory is created");
    let mut args = flat(true);
    args.name = Some("unknown".to_string());
    let result = run(&h, SetupOperation::Action, &args, Some(&dir));
    assert_eq!(result, unavailable());
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(listing(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn f3d_login_start_unconfirmed_is_unavailable() {
    let h = harness();
    let mut args = flat(false);
    args.runtime = Some("github.copilot".to_string());
    let result = run(&h, SetupOperation::LoginStart, &args, None);
    assert_eq!(result, unavailable());
    assert_eq!(h.signin.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn f3e_restart_unconfirmed_is_unavailable() {
    let h = harness();
    let result = run(&h, SetupOperation::Restart, &flat(false), None);
    assert_eq!(result, unavailable());
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn f3f_api_test_unconfirmed_makes_no_billable_call() {
    let h = harness();
    let mut args = flat(false);
    args.name = None;
    let result = run(&h, SetupOperation::ApiTest, &args, None);
    assert_eq!(result, unavailable());
    assert_eq!(h.signin.calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.state.cred.calls.load(Ordering::SeqCst), 0);
}

fn poll(h: &Harness, id: &str) -> (SetupExitCode, Vec<JsonValue>) {
    let mut seen: Vec<JsonValue> = Vec::new();
    let code = match poll_login_status(&h.ops, id, &mut |value: &JsonValue| {
        seen.push(value.clone())
    }) {
        Ok(code) => code,
        Err(_) => panic!("poll refused unexpectedly"),
    };
    (code, seen)
}

fn absent() -> JsonValue {
    obj([("present", JsonValue::Bool(false))])
}

#[test]
fn edge_setup_operations_binds_ports() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::Actions, &flat(false), None),
        obj([("actions", JsonValue::Array(Vec::new()))])
    );
}

#[test]
fn edge_run_actions_is_empty_list() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::Actions, &flat(false), None),
        obj([("actions", JsonValue::Array(Vec::new()))])
    );
}

#[test]
fn edge_run_discover_absent_member_is_unavailable() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::Discover, &flat(true), None),
        unavailable()
    );
}

#[test]
fn edge_run_skills_lists_skip_choice() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::Skills, &flat(false), None),
        obj([
            (
                "choices",
                JsonValue::Array(vec![JsonValue::String("skip".to_string())])
            ),
            // Without a terminal there is no choosing
            // here, so the answer says how.
            (
                "next",
                JsonValue::String(
                    "pick one with: wefton setup --operation skills-copy --target <choice> --confirmed"
                        .to_string()
                )
            ),
            (
                "nextZh",
                JsonValue::String(
                    "請以下列指令選擇其一：wefton setup --operation skills-copy --target <選項> --confirmed"
                        .to_string()
                )
            ),
        ])
    );
}

#[test]
fn edge_run_login_status_valid_id_is_absent() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some("login-1".to_string());
    assert_eq!(run(&h, SetupOperation::LoginStatus, &args, None), absent());
}

#[test]
fn edge_run_login_status_empty_id_is_unavailable() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some(String::new());
    assert_eq!(
        run(&h, SetupOperation::LoginStatus, &args, None),
        unavailable()
    );
}

#[test]
fn edge_run_login_status_blank_id_is_unavailable() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some("   ".to_string());
    assert_eq!(
        run(&h, SetupOperation::LoginStatus, &args, None),
        unavailable()
    );
}

#[test]
fn edge_run_login_status_absent_id_is_unavailable() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::LoginStatus, &flat(false), None),
        unavailable()
    );
}

#[test]
fn edge_run_login_status_unknown_id_is_absent() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some("login-missing".to_string());
    assert_eq!(run(&h, SetupOperation::LoginStatus, &args, None), absent());
}

#[test]
fn edge_run_login_status_length_bound() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some("a".repeat(127));
    assert_eq!(run(&h, SetupOperation::LoginStatus, &args, None), absent());
    args.id = Some("a".repeat(128));
    assert_eq!(run(&h, SetupOperation::LoginStatus, &args, None), absent());
    args.id = Some("a".repeat(129));
    assert_eq!(
        run(&h, SetupOperation::LoginStatus, &args, None),
        unavailable()
    );
}

#[test]
fn edge_run_login_status_dash_id_is_absent() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some("-1".to_string());
    assert_eq!(run(&h, SetupOperation::LoginStatus, &args, None), absent());
}

#[test]
fn edge_run_login_status_non_ascii_id_is_unavailable() {
    let h = harness();
    let mut args = flat(false);
    args.id = Some("login-\u{e9}".to_string());
    assert_eq!(
        run(&h, SetupOperation::LoginStatus, &args, None),
        unavailable()
    );
}

#[test]
fn edge_run_prepare_settings_confirmed_discovers_nothing() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::PrepareSettings, &flat(true), None),
        unavailable()
    );
}

#[test]
fn edge_run_action_empty_name_is_unavailable() {
    let h = harness();
    let mut args = flat(true);
    args.name = Some(String::new());
    assert_eq!(run(&h, SetupOperation::Action, &args, None), unavailable());
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn edge_run_action_blank_name_is_unavailable() {
    let h = harness();
    let mut args = flat(true);
    args.name = Some("   ".to_string());
    assert_eq!(run(&h, SetupOperation::Action, &args, None), unavailable());
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn edge_run_action_absent_name_is_unavailable() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::Action, &flat(true), None),
        unavailable()
    );
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn edge_run_action_unknown_names_are_unavailable() {
    let h = harness();
    for name in ["0", "-1", "win32-\u{e9}", "win32-git"] {
        let mut args = flat(true);
        args.name = Some(name.to_string());
        assert_eq!(
            run(&h, SetupOperation::Action, &args, None),
            unavailable(),
            "name {name}"
        );
    }
    assert_eq!(h.process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn edge_run_empty_or_blank_data_dir_writes_nothing() {
    let h = harness();
    let root = scratch("blank-data-dir");
    for name in ["", "   ", "0"] {
        let dir = root.join(name);
        assert_eq!(
            run(&h, SetupOperation::Discover, &flat(false), Some(&dir)),
            unavailable()
        );
        assert!(!dir.exists());
    }
    assert!(!root.exists());
}

#[test]
fn edge_run_absent_data_dir_option_is_unavailable() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::Discover, &flat(false), None),
        unavailable()
    );
}

#[test]
fn edge_run_non_ascii_data_dir_writes_nothing() {
    let h = harness();
    let dir = scratch("caf\u{e9}-unconfirmed");
    assert_eq!(
        run(&h, SetupOperation::Discover, &flat(false), Some(&dir)),
        unavailable()
    );
    assert!(!dir.exists());
}

#[test]
fn edge_exit_code_text_is_done() {
    for text in ["", "   "] {
        let result = JsonValue::String(text.to_string());
        assert!(
            matches!(operation_exit_code(&result), SetupExitCode::Done),
            "unexpected text result"
        );
    }
}

#[test]
fn edge_exit_code_empty_map_is_done() {
    assert!(matches!(operation_exit_code(&obj([])), SetupExitCode::Done));
}

#[test]
fn edge_exit_code_zero_is_done() {
    let result = JsonValue::Number(JsonNumber::Unsigned(0));
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn edge_exit_code_null_is_done() {
    assert!(matches!(
        operation_exit_code(&JsonValue::Null),
        SetupExitCode::Done
    ));
}

#[test]
fn edge_exit_code_extra_field_is_done() {
    let result = obj([
        ("available", JsonValue::Bool(true)),
        ("extra", JsonValue::Number(JsonNumber::Unsigned(1))),
    ]);
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn edge_exit_code_string_available_is_done() {
    let result = obj([("available", JsonValue::String("false".to_string()))]);
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn edge_exit_code_negative_is_done() {
    let result = JsonValue::Number(JsonNumber::Signed(-1));
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn edge_exit_code_array_is_done() {
    let result = JsonValue::Array(vec![JsonValue::Bool(false)]);
    assert!(matches!(operation_exit_code(&result), SetupExitCode::Done));
}

#[test]
fn edge_exit_code_non_ascii_keeps_invalid() {
    let result = obj([
        ("available", JsonValue::Bool(false)),
        ("note", JsonValue::String("\u{e9}".to_string())),
    ]);
    assert!(matches!(
        operation_exit_code(&result),
        SetupExitCode::Invalid
    ));
}

#[test]
fn edge_pending_state_blank_is_terminal() {
    for state in ["", "   "] {
        assert!(
            pending_login_state(state).is_none(),
            "unexpected state result"
        );
    }
}

#[test]
fn edge_pending_state_zero_is_terminal() {
    assert!(pending_login_state("0").is_none());
}

#[test]
fn edge_pending_state_unknown_is_terminal() {
    for state in ["queued", "-1", "Running"] {
        assert!(
            pending_login_state(state).is_none(),
            "unexpected state result"
        );
    }
}

#[test]
fn edge_pending_state_non_ascii_is_terminal() {
    assert!(pending_login_state("r\u{fa}nning").is_none());
}

#[test]
fn edge_timing_confirmed_discover_is_logged() {
    assert!(operation_timing_logged(
        SetupOperation::Discover,
        true,
        false
    ));
}

#[test]
fn edge_timing_known_action_is_logged() {
    assert!(operation_timing_logged(SetupOperation::Action, true, true));
}

#[test]
fn edge_poll_reports_absent_once() {
    let h = harness();
    let (code, seen) = poll(&h, "login-1");
    assert!(matches!(code, SetupExitCode::Invalid));
    assert_eq!(seen, vec![absent()]);
}

#[test]
fn edge_poll_empty_or_blank_id_is_invalid() {
    let h = harness();
    for id in ["", "   "] {
        let (code, seen) = poll(&h, id);
        assert!(
            matches!(code, SetupExitCode::Invalid),
            "unexpected id result"
        );
        assert_eq!(seen, vec![unavailable()], "unexpected id result");
    }
}

#[test]
fn edge_poll_zero_and_unknown_ids_are_absent() {
    let h = harness();
    for id in ["0", "login-missing", "-1"] {
        let (code, seen) = poll(&h, id);
        assert!(
            matches!(code, SetupExitCode::Invalid),
            "unexpected id result"
        );
        assert_eq!(seen, vec![absent()], "unexpected id result");
    }
}

#[test]
fn edge_poll_length_bound() {
    let h = harness();
    let (code, seen) = poll(&h, &"a".repeat(127));
    assert!(matches!(code, SetupExitCode::Invalid));
    assert_eq!(seen, vec![absent()]);
    let (code, seen) = poll(&h, &"a".repeat(128));
    assert!(matches!(code, SetupExitCode::Invalid));
    assert_eq!(seen, vec![absent()]);
    let (code, seen) = poll(&h, &"a".repeat(129));
    assert!(matches!(code, SetupExitCode::Invalid));
    assert_eq!(seen, vec![unavailable()]);
}

#[test]
fn edge_poll_non_ascii_id_is_invalid() {
    let h = harness();
    let (code, seen) = poll(&h, "login-\u{e9}");
    assert!(matches!(code, SetupExitCode::Invalid));
    assert_eq!(seen, vec![unavailable()]);
}

#[test]
fn edge_run_prepare_progress_without_owner_uses_reference_fallback() {
    let h = harness();
    let mut args = flat(false);
    args.runtime = Some("fixture".to_string());
    assert_eq!(
        run(&h, SetupOperation::PrepareProgress, &args, None),
        obj([
            ("active", JsonValue::Bool(false)),
            ("runtime", JsonValue::String("fixture".to_string())),
        ])
    );
}

#[test]
fn edge_run_logins_recheck_without_owner_is_unavailable() {
    // No recheck runs here, so the answer must not say ok.
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::LoginsRecheck, &flat(false), None),
        unavailable()
    );
}

#[test]
fn edge_run_action_progress_without_owner_uses_reference_fallback() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::ActionProgress, &flat(false), None),
        obj([("elevated", JsonValue::Bool(false))])
    );
}

#[test]
fn edge_run_resume_claim_without_owner_is_unavailable() {
    // Nothing is claimed here, so the answer must not say claimed.
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::ResumeClaim, &flat(false), None),
        unavailable()
    );
}

/// A `setup --operation` word that performs no act
/// must not answer success. With no identifying input every variant
/// either answers unavailable or exactly its pinned static JSON. The
/// match is exhaustive on purpose: a new variant fails to compile
/// until it is classified here (and listed in `all_operations`).
fn static_answer(operation: &SetupOperation) -> Option<JsonValue> {
    match operation {
        SetupOperation::Actions => Some(obj([("actions", JsonValue::Array(Vec::new()))])),
        SetupOperation::Skills => Some(obj([
            (
                "choices",
                JsonValue::Array(vec![JsonValue::String("skip".into())]),
            ),
            (
                "next",
                JsonValue::String(
                    "pick one with: wefton setup --operation skills-copy --target <choice> --confirmed"
                        .into(),
                ),
            ),
            (
                "nextZh",
                JsonValue::String(
                    "請以下列指令選擇其一：wefton setup --operation skills-copy --target <選項> --confirmed"
                        .into(),
                ),
            ),
        ])),
        SetupOperation::PrepareProgress => Some(obj([("active", JsonValue::Bool(false))])),
        SetupOperation::ActionProgress => Some(obj([("elevated", JsonValue::Bool(false))])),
        SetupOperation::ImagePrewarmProgress => Some(obj([
            ("active", JsonValue::Bool(false)),
            ("states", JsonValue::Object(BTreeMap::new())),
        ])),
        SetupOperation::Describe
        | SetupOperation::Action
        | SetupOperation::AgentsSelect
        | SetupOperation::ImagePrewarm
        | SetupOperation::SkillsCopy
        | SetupOperation::LoginOptions
        | SetupOperation::LoginTerminal
        | SetupOperation::LoginPrepare
        | SetupOperation::LoginStart
        | SetupOperation::LoginStatus
        | SetupOperation::LoginAnswer
        | SetupOperation::LoginCancel
        | SetupOperation::LoginsRecheck
        | SetupOperation::Discover
        | SetupOperation::PrepareSettings
        | SetupOperation::ResumeClaim
        | SetupOperation::Restart
        | SetupOperation::ApiOptions
        | SetupOperation::ApiTest => None,
    }
}

fn all_operations() -> Vec<SetupOperation> {
    vec![
        SetupOperation::Actions,
        SetupOperation::Describe,
        SetupOperation::Action,
        SetupOperation::AgentsSelect,
        SetupOperation::ImagePrewarm,
        SetupOperation::ImagePrewarmProgress,
        SetupOperation::Skills,
        SetupOperation::SkillsCopy,
        SetupOperation::LoginOptions,
        SetupOperation::LoginTerminal,
        SetupOperation::LoginPrepare,
        SetupOperation::LoginStart,
        SetupOperation::LoginStatus,
        SetupOperation::LoginAnswer,
        SetupOperation::LoginCancel,
        SetupOperation::LoginsRecheck,
        SetupOperation::Discover,
        SetupOperation::PrepareSettings,
        SetupOperation::PrepareProgress,
        SetupOperation::ActionProgress,
        SetupOperation::ResumeClaim,
        SetupOperation::Restart,
        SetupOperation::ApiOptions,
        SetupOperation::ApiTest,
    ]
}

#[test]
fn operations_without_input_answer_unavailable_or_pinned_static() {
    for operation in all_operations() {
        let h = harness();
        let result = run(&h, operation.clone(), &flat(false), None);
        match static_answer(&operation) {
            Some(expected) => assert_eq!(result, expected, "{operation:?}"),
            None => assert_eq!(result, unavailable(), "{operation:?} must not say ok"),
        }
    }
}

#[test]
fn edge_run_prepare_settings_unconfirmed_is_unavailable() {
    let h = harness();
    assert_eq!(
        run(&h, SetupOperation::PrepareSettings, &flat(false), None),
        unavailable()
    );
}

#[test]
fn edge_run_secret_field_is_unavailable() {
    let h = harness();
    let mut args = flat(false);
    args.runtime = Some("sk-secret-value".to_string());
    assert_eq!(
        run(&h, SetupOperation::PrepareProgress, &args, None),
        unavailable()
    );
    let mut args = flat(false);
    args.name = Some("sk-secret-value".to_string());
    assert_eq!(run(&h, SetupOperation::Actions, &args, None), unavailable());
}

#[test]
fn edge_run_secret_shapes_and_paths_are_unavailable() {
    let h = harness();
    for value in [
        "ghp_x",
        "github_pat_x",
        "Bearer !",
        "password = x",
        "api-key:x",
        "https://user:password@example.test",
    ] {
        let mut args = flat(false);
        args.target = Some(value.to_string());
        assert_eq!(run(&h, SetupOperation::Actions, &args, None), unavailable());
    }
    let mut args = flat(false);
    args.answers_file = Some(PathBuf::from("sk_secret"));
    assert_eq!(run(&h, SetupOperation::Actions, &args, None), unavailable());
    let mut args = flat(false);
    args.sandbox = Some(PathBuf::from("sk_secret"));
    assert_eq!(run(&h, SetupOperation::Actions, &args, None), unavailable());
    assert_eq!(
        run(
            &h,
            SetupOperation::Actions,
            &flat(false),
            Some(Path::new("sk_secret"))
        ),
        unavailable()
    );
}

#[test]
fn setup_fronts_binds_injected_owner_ports() {
    let h = harness();
    let _fronts = wefton_setup::front::setup_fronts(
        h.state.clone(),
        Arc::new(h.ops.clone()),
        "operator".to_string(),
    );
}

#[test]
fn front_routes_unavailable_operation_and_refuses_packaged_terminal() {
    use wefton_setup::front::{
        PackageContext, PackageContextStatus, route_setup_front, setup_fronts,
    };
    use wefton_setup_rules::engine::{SetupEvaluationInput, setup_defaults};
    let h = harness();
    let fronts = setup_fronts(h.state.clone(), Arc::new(h.ops), "user".into());
    let mut args = flat(false);
    args.operation = Some(SetupOperation::Discover);
    let input = SetupEvaluationInput {
        answers: obj([]),
        defaults: setup_defaults(host_path("/tmp/data").as_path(), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    let mut lines = Vec::new();
    let mut prompt = |_: &wefton_setup_rules::engine::SetupQuestion| Ok(None);
    let mut line = |s: &str| lines.push(s.to_string());
    let unpackaged = PackageContext {
        status: PackageContextStatus::Unpackaged,
        pid: 0,
    };
    let code = route_setup_front(
        &fronts,
        &args,
        &[],
        &unpackaged,
        &input,
        &mut prompt,
        &mut line,
    )
    .unwrap();
    assert_eq!(code, SetupExitCode::Invalid);
    assert_eq!(lines, vec!["{\"available\":false}"]);
    lines.clear();
    let packaged = PackageContext {
        status: PackageContextStatus::Packaged,
        pid: 1,
    };
    let code = route_setup_front(
        &fronts,
        &args,
        &[],
        &packaged,
        &input,
        &mut prompt,
        &mut |s| lines.push(s.to_string()),
    )
    .unwrap();
    assert_eq!(code, SetupExitCode::RefusedTerminal);
    assert!(lines[0].contains("packagedTerminal"));
}

#[test]
fn confirmed_write_refuses_until_owners_exist() {
    use wefton_feature_ports::setup::SetupScreen;
    use wefton_setup_rules::engine::{SetupEvaluationInput, evaluate_setup, setup_defaults};
    use wefton_setup_rules::i18n::SetupLanguage;
    let input = SetupEvaluationInput {
        answers: obj([]),
        defaults: setup_defaults(host_path("/tmp/data").as_path(), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    let mut result = evaluate_setup(&input, SetupScreen::Welcome, SetupLanguage::En).unwrap();
    result.status = wefton_setup_rules::engine::SetupStatus::Ready;
    result.answers.confirm = Some(true);
    result.answers.data_dir = Some(host_path("/tmp/data").display().to_string());
    result.resolved_data_dir = Some(host_path("/tmp/data").display().to_string());
    let h = harness();
    let fronts = wefton_setup::front::setup_fronts(h.state.clone(), Arc::new(h.ops), "user".into());
    assert_eq!(
        wefton_setup::front::commit_confirmed_setup(
            &fronts,
            &result,
            host_path("/opt/wefton").as_path()
        )
        .unwrap_err()
        .code,
        ErrorCode::Unsupported
    );
}

#[test]
fn machine_front_evaluates_decline_without_writing() {
    use wefton_setup::front::{
        PackageContext, PackageContextStatus, route_setup_front, setup_fronts,
    };
    use wefton_setup_rules::engine::{SetupEvaluationInput, setup_defaults};
    let h = harness();
    let fronts = setup_fronts(h.state.clone(), Arc::new(h.ops), "user".into());
    let mut args = flat(false);
    args.front = SetupFront::Machine;
    args.defaults = true;
    let input = SetupEvaluationInput {
        answers: obj([("confirm", JsonValue::Bool(false))]),
        defaults: setup_defaults(host_path("/tmp/data").as_path(), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    let package = PackageContext {
        status: PackageContextStatus::Unpackaged,
        pid: 0,
    };
    let mut lines = vec![];
    let code = route_setup_front(
        &fronts,
        &args,
        &[],
        &package,
        &input,
        &mut |_: &wefton_setup_rules::engine::SetupQuestion| panic!("unexpected prompt"),
        &mut |s| lines.push(s.to_owned()),
    )
    .unwrap();
    assert_eq!(code, SetupExitCode::Done);
    assert!(lines[0].contains("cancelled"));
}

#[test]
fn machine_front_reads_and_validates_answers_files() {
    use wefton_setup::front::{
        PackageContext, PackageContextStatus, route_setup_front, setup_fronts,
    };
    use wefton_setup_rules::engine::{SetupEvaluationInput, setup_defaults};

    let h = harness();
    let fronts = setup_fronts(h.state.clone(), Arc::new(h.ops), "user".into())
        .with_answers_reader(Arc::new(|path| std::fs::read(path).ok()))
        .with_installed_command(host_path("/opt/wefton"));
    let dir = scratch("front-answers");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("answers.json");
    let data = dir.join("data");
    let mut args = flat(false);
    args.front = SetupFront::Machine;
    args.answers_file = Some(file.clone());
    let input = SetupEvaluationInput {
        answers: obj([]),
        defaults: setup_defaults(&data, None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    let package = PackageContext {
        status: PackageContextStatus::Unpackaged,
        pid: 0,
    };

    let run = || {
        let mut lines = Vec::new();
        let exit = route_setup_front(
            &fronts,
            &args,
            &[],
            &package,
            &input,
            &mut |_| panic!("machine setup must not prompt"),
            &mut |line| lines.push(line.to_owned()),
        );
        (exit, lines)
    };
    let (exit, lines) = run();
    assert_eq!(exit.unwrap(), SetupExitCode::Invalid);
    assert!(lines[0].contains(r#""fieldId":"answers""#));
    std::fs::write(&file, b"{").unwrap();
    let (exit, lines) = run();
    assert_eq!(exit.unwrap(), SetupExitCode::Invalid);
    assert!(lines[0].contains(r#""fieldId":"answers""#));
    std::fs::write(&file, br#"{"variant":"no-such-variant"}"#).unwrap();
    let (exit, lines) = run();
    assert_eq!(exit.unwrap(), SetupExitCode::Invalid);
    assert!(lines[0].contains(r#""fieldId":"variant""#));
    std::fs::write(
        &file,
        br#"{"useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[],"confirm":true}"#,
    )
    .unwrap();
    let (exit, lines) = run();
    assert_eq!(exit.unwrap(), SetupExitCode::Done);
    assert!(lines[0].contains(r#""status":"preparationRequired""#));
    assert!(!lines[0].contains(r#""status":"ready""#));
    assert!(!data.exists());
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn confirm_that_cannot_complete_exits_nonzero_with_reason() {
    use wefton_setup::front::{
        PackageContext, PackageContextStatus, route_setup_front, setup_fronts,
    };
    use wefton_setup_rules::engine::{SetupEvaluationInput, setup_defaults};

    let h = harness();
    let fronts = setup_fronts(h.state.clone(), Arc::new(h.ops), "user".into())
        .with_installed_command(host_path("/opt/wefton"));
    let mut args = flat(false);
    args.front = SetupFront::Machine;
    args.defaults = true;
    args.confirm = true;
    let input = SetupEvaluationInput {
        answers: obj([]),
        defaults: setup_defaults(host_path("/tmp/wefton-confirm-data").as_path(), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    let package = PackageContext {
        status: PackageContextStatus::Unpackaged,
        pid: 0,
    };
    let mut lines = Vec::new();
    let exit = route_setup_front(
        &fronts,
        &args,
        &[],
        &package,
        &input,
        &mut |_| panic!("machine setup must not prompt"),
        &mut |line| lines.push(line.to_owned()),
    )
    .unwrap();
    assert_eq!(exit, SetupExitCode::MissingItems);
    assert_eq!(wefton_setup::front::setup_exit_status(exit), 3);
    assert!(lines[0].contains(r#""reasonCode":"preparationRequired""#));
    assert!(!host_path("/tmp/wefton-confirm-data").as_path().exists());
}

#[test]
fn confirm_with_empty_answers_exits_nonzero_with_reason() {
    use wefton_setup::front::{
        PackageContext, PackageContextStatus, route_setup_front, setup_fronts,
    };
    use wefton_setup_rules::engine::{SetupEvaluationInput, setup_defaults};

    let h = harness();
    let fronts = setup_fronts(h.state.clone(), Arc::new(h.ops), "user".into())
        .with_installed_command(host_path("/opt/wefton"));
    let mut args = flat(false);
    args.front = SetupFront::Machine;
    args.confirm = true;
    let input = SetupEvaluationInput {
        answers: obj([]),
        defaults: setup_defaults(host_path("/tmp/wefton-confirm-empty").as_path(), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    let package = PackageContext {
        status: PackageContextStatus::Unpackaged,
        pid: 0,
    };
    let mut lines = Vec::new();
    let exit = route_setup_front(
        &fronts,
        &args,
        &[],
        &package,
        &input,
        &mut |_| panic!("machine setup must not prompt"),
        &mut |line| lines.push(line.to_owned()),
    )
    .unwrap();
    assert_eq!(exit, SetupExitCode::MissingItems);
    assert!(lines[0].contains(r#""status":"questions""#));
    assert!(lines[0].contains(r#""reasonCode":"questions""#));
    assert!(!host_path("/tmp/wefton-confirm-empty").as_path().exists());
}

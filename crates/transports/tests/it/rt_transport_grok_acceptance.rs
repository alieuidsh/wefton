//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::rt_transport_acp_common::*;
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::policy::{ApprovalDecision, GuardDecision, PolicyPreset, PolicyService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::acp_driver::{
    AcpSessionConfig, ModelVia, acp_protocol_version, cancellation_ack_bound_ms,
    max_buffered_updates, open_acp_transport, steer_acceptance_window_ms,
};
use wefton_transports::acp_permission::{
    PermissionAnswer, PermissionGate, PermissionMode, approval_decision_bound_ms, gated_allow,
    permission_answer, permission_rejection, read_permission_allowed, read_root,
};

#[test]
fn rt_grok_protocol_version() {
    assert_eq!(acp_protocol_version(), 1);
}

#[test]
fn rt_grok_update_limit() {
    assert_eq!(max_buffered_updates(), 1000);
}

#[test]
fn rt_grok_steer_window() {
    assert_eq!(steer_acceptance_window_ms(), 250);
}

#[test]
fn rt_grok_cancel_bound() {
    assert_eq!(cancellation_ack_bound_ms(), 10000);
}

#[test]
fn rt_grok_approval_bound() {
    assert_eq!(approval_decision_bound_ms(), 300000);
}

struct CountingProcess {
    spawns: AtomicUsize,
}

fn process_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "unused".to_string(),
        details: BTreeMap::new(),
    }
}

impl ProcessPort for CountingProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(None)
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(process_error())
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(process_error())
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(process_error())
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(process_error())
    }

    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(process_error())
    }
}

struct PanicPolicy;

impl PolicyService for PanicPolicy {
    fn approval(&self, _action: &str) -> Result<ApprovalDecision, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn guard(&self, _action: &str) -> Result<GuardDecision, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn presets(&self) -> Result<Vec<PolicyPreset>, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn call_policy(&self, _preset_id: &str) -> Result<PolicyPreset, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<JsonValue, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn list_approvals(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<JsonValue, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }

    fn effective_project_limits(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        panic!("policy must not be consulted for pre-spawn validation");
    }
}

fn session_config(read_roots: Vec<String>, env_from: BTreeMap<String, String>) -> AcpSessionConfig {
    AcpSessionConfig {
        command: "does-not-run".to_string(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::from("/tmp/rt-grok-fixture"),
        env_from,
        env_literals: std::collections::BTreeMap::new(),
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots,
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: Vec::new(),
        resume_supported: None,
    }
}

fn counting_process() -> std::sync::Arc<CountingProcess> {
    std::sync::Arc::new(CountingProcess {
        spawns: AtomicUsize::new(0),
    })
}

#[test]
fn rt_grok_transport_invalid_root() {
    for bad in ["relative/root", "/ref/game/*.js", "/"] {
        let process = counting_process();
        let config = session_config(vec![bad.to_string()], BTreeMap::new());
        let error = match open_acp_transport(
            process.clone(),
            BTreeMap::new(),
            std::sync::Arc::new(PanicPolicy),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
            config,
            Box::new(|_| {}),
        ) {
            Err(error) => error,
            Ok(_) => panic!("invalid root must fail before spawn"),
        };
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
        assert_eq!(reason_of(&error), "invalid_read_root", "{bad}");
        assert_eq!(
            process.spawns.load(Ordering::SeqCst),
            0,
            "no child may start with an invalid root"
        );
    }
}

#[test]
fn rt_grok_transport_invalid_credential() {
    let process = counting_process();
    let config = session_config(
        vec!["/ref/game".to_string()],
        BTreeMap::from([(
            "ACP_CHILD_KEY".to_string(),
            "WEFTON_ACP_TEST_SOURCE".to_string(),
        )]),
    );
    let parent = BTreeMap::from([(
        "UNRELATED_VAR".to_string(),
        "sentinel-parent-value-9z".to_string(),
    )]);
    let error = match open_acp_transport(
        process.clone(),
        parent,
        std::sync::Arc::new(PanicPolicy),
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        config,
        Box::new(|_| {}),
    ) {
        Err(error) => error,
        Ok(_) => panic!("missing env_from source must fail before spawn"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "credential_env_missing");
    assert!(
        error.message.contains("WEFTON_ACP_TEST_SOURCE"),
        "failure names only the variable: {}",
        error.message
    );
    assert!(
        !error.message.contains("sentinel-parent-value-9z"),
        "failure carries no value: {}",
        error.message
    );
    assert_eq!(
        process.spawns.load(Ordering::SeqCst),
        0,
        "no child may start with an unset credential source"
    );
    let process = counting_process();
    let config = session_config(
        vec!["/ref/game".to_string()],
        BTreeMap::from([(
            "ACP_CHILD_KEY".to_string(),
            "WEFTON_ACP_TEST_SOURCE".to_string(),
        )]),
    );
    let parent = BTreeMap::from([(
        "WEFTON_ACP_TEST_SOURCE".to_string(),
        "sentinel-parent-value-9z".to_string(),
    )]);
    let _transport = open_acp_transport(
        process.clone(),
        parent,
        std::sync::Arc::new(PanicPolicy),
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .expect("ACP construction succeeds");
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn rt_grok_read_root() {
    assert_eq!(
        wefton_transports::acp_permission::read_root_text(
            &read_root("/ref//game/./x/../").unwrap()
        ),
        "/ref/game"
    );
    assert_eq!(
        wefton_transports::acp_permission::read_root_text(&read_root("/ref/game/").unwrap()),
        "/ref/game"
    );
    assert_eq!(
        wefton_transports::acp_permission::read_root_text(&read_root("/ref/game").unwrap()),
        "/ref/game"
    );
}

#[test]
fn rt_grok_read_root_relative() {
    for bad in ["ref/game", "game/a.js", ""] {
        let error = read_root(bad).expect_err("relative root must be refused");
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad:?}");
        assert_eq!(reason_of(&error), "invalid_read_root", "{bad:?}");
    }
}

#[test]
fn rt_grok_read_root_glob() {
    for bad in ["/a*b", "/*", "/ref/**"] {
        let error = read_root(bad).expect_err("glob root must be refused");
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
        assert_eq!(reason_of(&error), "invalid_read_root", "{bad}");
    }
}

#[test]
fn rt_grok_read_root_bare() {
    for bad in ["/", "//"] {
        let error = read_root(bad).expect_err("bare root must be refused");
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
        assert_eq!(reason_of(&error), "invalid_read_root", "{bad}");
    }
}

#[test]
fn rt_grok_read_permission() {
    fn allowed_read_shapes() {
        let game = roots(&["/ref/game"]);
        let params = request(tool_call(&[
            ("title", s("read")),
            ("kind", s("read")),
            (
                "locations",
                array(vec![object(&[("path", s("/ref/game/a.js"))])]),
            ),
        ]));
        assert!(read_permission_allowed(&params, &game));
        let params = request(tool_call(&[
            ("title", s("external_directory")),
            ("kind", s("search")),
            (
                "rawInput",
                object(&[("filepath", s("/ref/game/src/main.js"))]),
            ),
        ]));
        assert!(read_permission_allowed(&params, &game));

        let params = request(tool_call(&[
            ("title", s("/ref/game/remove-me")),
            ("kind", s("other")),
            (
                "rawInput",
                object(&[
                    ("filepath", s("/ref/game/refcheck.txt")),
                    ("parentDir", s("/ref/game")),
                ]),
            ),
        ]));
        assert!(read_permission_allowed(&params, &game));
        for pattern in ["/ref/game/*", "/ref/game/**"] {
            let params = request(tool_call(&[
                ("title", s("external_directory")),
                ("kind", s("other")),
                ("rawInput", object(&[("patterns", array(vec![s(pattern)]))])),
            ]));
            assert!(read_permission_allowed(&params, &game), "{pattern}");
        }
        for path in ["/ref/game/a/../b.txt", "/ref/game\\a.js"] {
            let params = request(tool_call(&[
                ("title", s("read")),
                ("kind", s("read")),
                ("locations", array(vec![object(&[("path", s(path))])])),
            ]));
            assert!(read_permission_allowed(&params, &game), "{path}");
        }
    }
    fn denied_write_shapes() {
        let game = roots(&["/ref/game"]);
        for kind in ["edit", "execute", "fetch", "delete", "move"] {
            let params = request(tool_call(&[
                ("title", s("external_directory")),
                ("kind", s(kind)),
                ("rawInput", object(&[("filepath", s("/ref/game/a.js"))])),
            ]));
            assert!(!read_permission_allowed(&params, &game), "{kind}");
        }
        for title in [
            "write_file",
            "create_dir",
            "remove",
            "run_bash",
            "exec",
            "shell",
            "apply_patch",
            "fetch_url",
            "command_run",
        ] {
            let params = request(tool_call(&[
                ("title", s(title)),
                ("kind", s("read")),
                (
                    "locations",
                    array(vec![object(&[("path", s("/ref/game/a.js"))])]),
                ),
            ]));
            assert!(!read_permission_allowed(&params, &game), "{title}");
        }
        let params = request(tool_call(&[
            ("title", s("external_directory")),
            ("kind", s("other")),
            (
                "rawInput",
                object(&[("filepath", s("/ref/game/a.js")), ("permission", s("bash"))]),
            ),
        ]));
        assert!(!read_permission_allowed(&params, &game));
    }
    fn containment_refusals() {
        let game = roots(&["/ref/game"]);
        for path in ["/etc/passwd", "/ref/gameX/a.js", "/ref/game/../../etc"] {
            let params = request(tool_call(&[
                ("title", s("read")),
                ("kind", s("read")),
                ("locations", array(vec![object(&[("path", s(path))])])),
            ]));
            assert!(!read_permission_allowed(&params, &game), "{path}");
        }
        let params = request(tool_call(&[
            ("title", s("external_directory")),
            ("kind", s("other")),
            (
                "rawInput",
                object(&[("paths", array(vec![s("/ref/game/a.js"), s("/etc/shadow")]))]),
            ),
        ]));
        assert!(!read_permission_allowed(&params, &game));
        for path in [
            "/ref/game/a%2e%2e/x",
            "/ref/game/a\0b",
            "game/a.js",
            "/ref/game/*.js",
        ] {
            let params = request(tool_call(&[
                ("title", s("read")),
                ("kind", s("read")),
                ("locations", array(vec![object(&[("path", s(path))])])),
            ]));
            assert!(!read_permission_allowed(&params, &game), "{path:?}");
        }
    }
    fn malformed_requests_fail_closed() {
        let game = roots(&["/ref/game"]);
        let params = request(tool_call(&[
            ("title", s("external_directory")),
            ("kind", s("other")),
            ("rawInput", object(&[("filepath", s("/ref/game/a.js"))])),
        ]));
        assert!(!read_permission_allowed(&params, &[]));
        for extra in ["command", "content", "diff", "newPath"] {
            let params = request(tool_call(&[
                ("title", s("read")),
                ("kind", s("read")),
                (
                    "rawInput",
                    object(&[("filepath", s("/ref/game/a.js")), (extra, s("x"))]),
                ),
            ]));
            assert!(!read_permission_allowed(&params, &game), "{extra}");
        }
        for locations in [
            array(vec![object(&[("path", s("/ref/game/a.js"))]), object(&[])]),
            s("x"),
        ] {
            let params = request(tool_call(&[
                ("title", s("read")),
                ("kind", s("read")),
                ("locations", locations),
            ]));
            assert!(!read_permission_allowed(&params, &game));
        }
        let params = request(tool_call(&[
            ("title", s("read")),
            ("kind", s("read")),
            (
                "rawInput",
                object(&[
                    ("filepath", s("/ref/game/a.js")),
                    ("path", JsonValue::Bool(true)),
                ]),
            ),
        ]));
        assert!(!read_permission_allowed(&params, &game));
        let params = request(tool_call(&[("title", s("read")), ("kind", s("read"))]));
        assert!(!read_permission_allowed(&params, &game));
        for (raw, allowed) in [
            (object(&[]), false),
            (object(&[("filepath", s(""))]), false),
            (object(&[("parentDir", s("/ref/game"))]), true),
        ] {
            let params = request(tool_call(&[
                ("title", s("/ref/game")),
                ("kind", s("other")),
                ("rawInput", raw),
            ]));
            assert_eq!(read_permission_allowed(&params, &game), allowed);
        }
    }
    allowed_read_shapes();
    denied_write_shapes();
    containment_refusals();
    malformed_requests_fail_closed();
}

#[test]
fn rt_grok_write_gate() {
    fn allow_all_wins() {
        for (write, mode) in [
            (false, None),
            (true, None),
            (false, Some(PermissionMode::Gated)),
            (true, Some(PermissionMode::Gated)),
        ] {
            assert!(
                gated_allow(&PermissionGate {
                    allow_all_permissions: true,
                    write,
                    permission_mode: mode,
                }),
                "{write:?}"
            );
        }
    }
    fn gated_write_allows() {
        assert!(gated_allow(&PermissionGate {
            allow_all_permissions: false,
            write: true,
            permission_mode: Some(PermissionMode::Gated),
        }));
    }
    fn everything_else_denies() {
        for (write, mode) in [
            (false, Some(PermissionMode::Gated)),
            (false, None),
            (true, None),
        ] {
            let denied = !gated_allow(&PermissionGate {
                allow_all_permissions: false,
                write,
                permission_mode: mode,
            });
            assert!(denied, "{write:?}");
        }
    }
    allow_all_wins();
    gated_write_allows();
    everything_else_denies();
}

#[test]
fn rt_grok_permission_options() {
    let params = object(&[(
        "options",
        array(vec![
            option("always", "allow_always"),
            option("once", "allow_once"),
        ]),
    )]);
    assert_eq!(
        permission_answer(&params, true, &[]),
        PermissionAnswer::Selected {
            option_id: "once".to_string()
        }
    );
    let params = object(&[(
        "options",
        array(vec![
            option("always", "reject_always"),
            option("once", "reject_once"),
        ]),
    )]);
    assert_eq!(
        permission_answer(&params, false, &[]),
        PermissionAnswer::Selected {
            option_id: "once".to_string()
        }
    );
}

#[test]
fn rt_grok_permission_options_repeated() {
    let params = object(&[(
        "options",
        array(vec![
            option("first", "allow_once"),
            option("second", "allow_once"),
        ]),
    )]);
    assert_eq!(
        permission_answer(&params, true, &[]),
        PermissionAnswer::Selected {
            option_id: "first".to_string()
        }
    );
    let params = object(&[(
        "options",
        array(vec![
            object(&[("kind", s("reject_once"))]),
            object(&[("kind", s("reject_once")), ("optionId", s(""))]),
            option("kept", "reject_once"),
        ]),
    )]);
    assert_eq!(
        permission_answer(&params, false, &[]),
        PermissionAnswer::Selected {
            option_id: "kept".to_string()
        }
    );
}

#[test]
fn rt_grok_permission_no_option() {
    let params = object(&[("options", array(vec![option("r", "reject_once")]))]);
    assert_eq!(
        permission_answer(&params, true, &[]),
        PermissionAnswer::Cancelled
    );
    assert_eq!(
        permission_answer(&object(&[("options", array(vec![]))]), false, &[]),
        PermissionAnswer::Cancelled
    );
    assert_eq!(
        permission_answer(&JsonValue::Null, true, &[]),
        PermissionAnswer::Cancelled
    );
}

#[test]
fn rt_grok_rejection_allowed() {
    let held = wefton_foundation::redact::held_value_registry();
    let game = roots(&["/ref/game"]);
    let edit = request(tool_call(&[
        ("title", s("edit")),
        ("kind", s("edit")),
        (
            "locations",
            array(vec![object(&[("path", s("/work/x.js"))])]),
        ),
    ]));
    assert_eq!(permission_rejection(&edit, true, &[], &held), None);
    let read = request(tool_call(&[
        ("title", s("read")),
        ("kind", s("read")),
        (
            "locations",
            array(vec![object(&[("path", s("/ref/game/a.js"))])]),
        ),
    ]));
    assert_eq!(permission_rejection(&read, false, &game, &held), None);
}

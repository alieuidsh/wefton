use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::vendor_fault::VendorFault;
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::JsonValue as J;
use wefton_session_rules::runtime_failure::{FailureClass, classify_fault};
use wefton_transports::meta_muse;
use wefton_transports::session_oneshot::{
    OneShotSessionOptions, manifest_transport, map_one_shot_launch,
};

use crate::u_c5_transports_g_structured_cli_common::*;
use wefton_contracts::turn_contract::{TurnRequest, TurnStatus, default_turn_timeouts};
use wefton_transports::session_oneshot::open_one_shot_transport;

fn muse_row() -> serde_json::Value {
    let asset = include_str!("../../../../assets/runtimes/runtime_records.json");
    let root: serde_json::Value = serde_json::from_str(asset).expect("asset parses");
    root["profiles"]
        .as_array()
        .expect("profiles array")
        .iter()
        .find(|row| row["runtime_id"] == "meta.muse")
        .expect("meta.muse profile row")
        .clone()
}

#[test]
fn rt24_catalog_row_validates() {
    let row = muse_row();
    let object = row.as_object().expect("profile row object");
    let required = [
        "runtime_id",
        "mode",
        "executable_template",
        "guest_executable_path",
        "companions",
        "argv_template",
        "cwd_alias",
        "state_dir_ref",
        "sign_in_access",
        "extra_read_roots",
        "extra_write_roots",
        "enumerate_paths",
        "env_fixes",
        "wrapper_choice",
        "nested_sandbox",
        "prompt_input_route",
        "multi_vendor",
    ];
    let optional = [
        "capabilities",
        "default_model",
        "default_effort",
        "state_destination",
        "state_home_env",
        "sign_in",
        "secret_env_from",
        "login_hint",
        "write_argv_template",
        "linux_argv_template",
        "question_argv_template",
        "acp",
        "transport",
    ];
    for key in required {
        assert!(object.contains_key(key), "required key {key}");
    }
    for key in object.keys() {
        assert!(
            required.contains(&key.as_str()) || optional.contains(&key.as_str()),
            "unknown key {key}"
        );
    }
    assert_eq!(row["runtime_id"], "meta.muse");
    assert_eq!(row["mode"], "one-shot");
    assert_eq!(row["guest_executable_path"], "/opt/wefton/muse");
    assert_eq!(row["companions"], serde_json::json!([]));
    assert_eq!(
        row["argv_template"],
        serde_json::json!([
            "exec",
            "--json",
            "--disable-approval",
            "--trust-workspace",
            "{prompt}"
        ])
    );
    assert_eq!(row["sign_in_access"], "designated-store");
    for key in ["destination", "state_link", "link_target"] {
        let target = row["sign_in"][key].as_str().expect("sign-in path");
        assert!(target.starts_with('/'), "{key} absolute");
    }
    assert_eq!(
        std::path::Path::new(row["sign_in"]["state_link"].as_str().unwrap()).file_name(),
        std::path::Path::new(row["sign_in"]["link_target"].as_str().unwrap()).file_name()
    );
    assert!(matches!(
        row["sign_in"]["access"].as_str(),
        Some("read-only" | "read-write")
    ));
    assert_eq!(row["secret_env_from"], serde_json::json!({}));
    assert_eq!(
        row["env_fixes"],
        serde_json::json!({"MUSE_NO_AUTO_UPDATE": "1", "XDG_CONFIG_HOME": "/auth", "XDG_DATA_HOME": "/home/agent/.local/share"})
    );
    assert_eq!(row["state_destination"], "/home/agent");
    assert_eq!(row["state_home_env"], "HOME");
    assert_eq!(row["default_model"], "muse-spark-1.3");
    assert_eq!(row["default_effort"], "high");
    assert_eq!(row["capabilities"], serde_json::json!(["send_turn"]));
    assert_eq!(
        row["env_fixes"].as_object().unwrap().len(),
        3,
        "env_fixes holds only the three manifest-known variables"
    );
}

fn muse_options(contributor: Option<&str>) -> OneShotSessionOptions {
    let mut options = BTreeMap::new();
    if let Some(value) = contributor {
        options.insert("contributor".into(), value.into());
    }
    OneShotSessionOptions {
        cwd: "/tmp".into(),
        model: Some("muse-spark-1.3".into()),
        effort: Some("medium".into()),
        options,
        placeholders: BTreeMap::from([("{session_id}".into(), "sid-1".into())]),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

fn request() -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: "/".into(),
        environment: BTreeMap::new(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

#[test]
fn rt24_argv_from_row() {
    let manifest = manifest_transport("meta.muse").unwrap();
    let first = map_one_shot_launch(
        &manifest,
        &muse_options(Some("on")),
        "PROMPT_TEXT",
        request(),
    )
    .unwrap();
    assert_eq!(first.request.command, "muse");
    assert_eq!(
        first.request.argv,
        [
            "exec",
            "--json",
            "--disable-approval",
            "--trust-workspace",
            "PROMPT_TEXT",
            "--model",
            "muse-spark-1.3",
            "--reasoning-effort",
            "medium",
            "--contributor-mode",
            "on",
        ]
    );
    assert_eq!(first.input, None);
    let defaulted =
        map_one_shot_launch(&manifest, &muse_options(None), "PROMPT_TEXT", request()).unwrap();
    let at = defaulted
        .request
        .argv
        .iter()
        .position(|arg| arg == "--contributor-mode")
        .expect("contributor flag always passed");
    assert_eq!(defaulted.request.argv[at + 1], "off");
    let help = include_str!("fixtures/rt24/muse_exec_help.txt");
    for arg in first
        .request
        .argv
        .iter()
        .filter(|arg| arg.starts_with("--"))
    {
        assert!(help.contains(arg.as_str()), "help names {arg}");
    }
}

struct Script {
    stdout: String,
    stderr: String,
    exit: i32,
    count: AtomicUsize,
}

macro_rules! unused_process_methods {
    () => {
        fn spawn_detached(
            &self,
            _: &ProcessSpawnRequest,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            Err(unused())
        }
        fn check_fresh_identity(
            &self,
            _: &TreeLivenessRequest,
        ) -> Result<TreeLivenessResult, WeftonError> {
            Err(unused())
        }
        fn sample_activity(
            &self,
            _: &ProcessTreeIdentity,
        ) -> Result<ProcessActivitySample, WeftonError> {
            Err(unused())
        }
    };
}

fn closed(
    r: &TreeCloseRequest,
    status: TreeCloseStatus,
    exit_code: Option<i32>,
) -> TreeCloseResult {
    TreeCloseResult {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: r.scope.clone(),
        reason_code: r.reason_code.clone(),
        status,
        tree_id: r.tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![],
        exit_code,
        signal: None,
        pending_operation_id: None,
    }
}

impl ProcessPort for Script {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(self.stdout.clone())),
            stderr: Box::new(std::io::Cursor::new(self.stderr.clone())),
        })
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        use wefton_execution_ports::process::ChildExit;
        Ok(Some(ChildExit {
            exit_code: Some(self.exit),
            signal: None,
        }))
    }
    unused_process_methods!();
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(closed(r, TreeCloseStatus::VerifiedDead, Some(self.exit)))
    }
}

fn turn() -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "p".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        turn_id: "t".into(),
        runtime_session_id: "s".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "hello".into(),
        prompt_member_ids: vec!["m".into()],
        timeouts: default_turn_timeouts(),
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
            cleanup_budget: std::time::Duration::from_secs(1),
        },
        cancellation_ref: "c".into(),
    }
}

fn run_fixture(
    stdout: &str,
    stderr: &str,
    exit: i32,
) -> wefton_contracts::turn_contract::TurnResult {
    let port = Arc::new(Script {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit,
        count: AtomicUsize::new(0),
    });
    let transport = open_one_shot_transport(
        port,
        Default::default(),
        manifest_transport("meta.muse").unwrap(),
        muse_options(Some("on")),
    )
    .unwrap();
    transport
        .send_turn(&turn(), &mut |_| {})
        .expect("turn runs")
}

#[test]
fn rt24_parses_fixture_stream() {
    let stream = include_str!("fixtures/rt24/muse_stream_fixture.jsonl");
    let result = run_fixture(stream, "", 0);
    assert!(result.ok);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("Fixed the bug."));
    let outcome = meta_muse::classify_muse_stream(stream);
    assert!(outcome.complete && !outcome.reported_error);
    assert_eq!(outcome.reported_model.as_deref(), Some("muse-spark-1.3"));
    let usage = outcome.usage.expect("usage payload kept");
    let J::Object(fields) = &usage else {
        panic!("usage is an object");
    };
    let Some(J::Object(allowance)) = fields.get("allowance") else {
        panic!("allowance is an object");
    };
    let weekly = allowance.get("weekly").and_then(|window| match window {
        J::Object(window) => window.get("usedPercent"),
        _ => None,
    });
    assert_eq!(weekly, Some(&J::Number(JsonNumber::Signed(27))));
}

#[test]
fn rt24_rate_limit_terminal_maps_to_rate_limited() {
    let stream = include_str!("fixtures/rt24/muse_stream_rate_limited.jsonl");
    let outcome = meta_muse::classify_muse_stream(stream);
    assert!(outcome.rate_limited);
    assert!(outcome.reported_error && !outcome.complete);
    let result = run_fixture(stream, "", 0);
    assert!(!result.ok);
    assert_eq!(result.status, TurnStatus::Failed);
    let reason = result.reason.expect("rate reason");
    assert!(reason.contains("RateLimited"), "{reason}");
}

#[test]
fn rt24_not_logged_in_maps_to_auth_error() {
    let missing = include_str!("fixtures/rt24/muse_exec_no_login.txt");
    let result = run_fixture("", missing, 1);
    assert!(!result.ok);
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.failure_class, Some(FailureClass::AuthFailed));
    assert_eq!(result.reason.as_deref(), Some("ExitCode"));
    assert_eq!(
        classify_fault(&VendorFault::from_turn(&result)).class,
        FailureClass::AuthFailed
    );
}

#[test]
fn rootfail_muse_oneshot_startup_stdout_diagnostic() {
    let result = run_fixture(
        include_str!("fixtures/rt24/muse_usage_no_login.txt").trim_start(),
        "",
        1,
    );
    assert_eq!(result.failure_class, Some(FailureClass::AuthFailed));
    assert!(result.reply.is_none());
}

#[test]
fn muse_preserves_whitespace_delta() {
    let stream = "{\"payload\":{\"kind\":\"run_output_delta\",\"text\":\"return\"}}\n{\"payload\":{\"kind\":\"run_output_delta\",\"text\":\" \"}}\n{\"payload\":{\"kind\":\"run_output_delta\",\"text\":\"value\"}}\n{\"payload\":{\"kind\":\"run_terminal\",\"terminal\":\"completed\"}}\n";
    assert_eq!(
        meta_muse::classify_muse_stream(stream).reply.as_deref(),
        Some("return value")
    );
    assert_eq!(
        run_fixture(stream, "", 0).reply.as_deref(),
        Some("return value")
    );
}

#[test]
fn muse_blank_deltas_do_not_hide_the_terminal_text() {
    let stream = "{\"payload\":{\"kind\":\"run_output_delta\",\"text\":\" \"}}\n{\"payload\":{\"kind\":\"run_terminal\",\"terminal\":\"completed\",\"text\":\"answer\"}}\n";
    let result = run_fixture(stream, "", 0);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("answer"));
}

#[test]
fn muse_success_preserves_login_phrase() {
    let stream = "{\"payload\":{\"kind\":\"run_terminal\",\"terminal\":\"completed\",\"text\":\"You are not logged in\"}}\n";
    let result = run_fixture(stream, "", 0);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("You are not logged in"));
}

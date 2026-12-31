use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::{
    BackendProbeRequest, BackendProbeResult, BoundedExecRequest, NetworkApplyRequest,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation::egress::{
    ActivityRow, EgressEvent, check_egress_event, egress_blocked_message, egress_for_launch,
    egress_summary_of, ensure_egress, remove_egress_leftovers,
};
use wefton_isolation_rules::iso_policy::{EgressPolicy, SandboxKind, SandboxPolicy};

fn jstr(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn jint(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn jobj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn detail_str<'a>(err: &'a WeftonError, key: &str) -> Option<&'a str> {
    match err.details.get(key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn refused(action: &str, data: JsonValue) -> WeftonError {
    match check_egress_event(action, &data) {
        Ok(_) => panic!("the record was accepted"),
        Err(err) => {
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert_eq!(detail_str(&err, "reason"), Some("egress_event_invalid"));
            err
        }
    }
}

fn denied_json() -> JsonValue {
    jobj(vec![
        ("host", jstr("github.com")),
        ("port", jint(443)),
        ("reason", jstr("not_allowed")),
        ("count", jint(3)),
        ("firstAt", jstr("2026-10-24T10:00:00.000Z")),
        ("lastAt", jstr("2026-10-24T10:05:00.500Z")),
    ])
}

fn started_json() -> JsonValue {
    jobj(vec![
        ("network", jstr("wefton-egress-proj_1")),
        ("allowCount", jint(2)),
        ("ports", JsonValue::Array(vec![jint(443)])),
    ])
}

struct FakeEngine {
    calls: AtomicUsize,
}

impl FakeEngine {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn touch(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl IsolationBackend for FakeEngine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.touch();
        panic!("engine call")
    }

    fn network_apply(
        &self,
        _request: &NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }

    fn exec_bounded(
        &self,
        _request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        self.touch();
        panic!("engine call")
    }
}

fn sandbox_network(mode: NetworkMode) -> SandboxPolicy {
    SandboxPolicy {
        kind: SandboxKind::Container,
        runtime: "bubblewrap".into(),
        executable: "/usr/bin/bwrap".into(),
        image: "img".into(),
        network: mode.clone(),
        memory: None,
        cpus: None,
        pids_limit: None,
        roles: BTreeMap::new(),
        state_dirs: BTreeMap::new(),
        login_dirs: BTreeMap::new(),
        worktree_roots: Vec::new(),
        data_mounts: Vec::new(),
        userns: None,
        selinux_label: None,
        egress: if mode == NetworkMode::Allowlist {
            Some(EgressPolicy {
                allow: Vec::new(),
                per_runtime: BTreeMap::new(),
                ports: vec![443],
                proxy_port: 3128,
                dns: Vec::new(),
                max_labels: 4,
                log_only: false,
            })
        } else {
            None
        },
        project_setup: None,
        env_forward: Vec::new(),
        project_mcp: None,
    }
}

fn is_refused_with(err: &WeftonError, field: &str) {
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(detail_str(err, "reason"), Some("egress_event_invalid"));
    assert_eq!(detail_str(err, "field"), Some(field));
}

fn denied_with(key: &str, value: JsonValue) -> JsonValue {
    let mut map = match denied_json() {
        JsonValue::Object(map) => map,
        _ => panic!("denied data must be an object"),
    };
    map.insert(key.to_string(), value);
    JsonValue::Object(map)
}

fn plain_row(host: &str, count: u64) -> ActivityRow {
    ActivityRow {
        host: host.to_string(),
        port: Some(443),
        reason: "not_allowed".into(),
        count,
        first_at: None,
        last_at: None,
    }
}

#[test]
fn edge_integral_float_count_accepted() {
    assert!(matches!(
        check_egress_event(
            "egress.denied",
            &denied_with("count", JsonValue::Number(JsonNumber::Float(1.0)))
        ),
        Ok(EgressEvent::Denied { count: 1, .. })
    ));
    let err = refused(
        "egress.denied",
        denied_with("count", JsonValue::Number(JsonNumber::Float(1.5))),
    );
    is_refused_with(&err, "count");
}

#[test]
fn edge_non_ascii_action_refused() {
    assert!(check_egress_event("egress.proxy_started", &started_json()).is_ok());
    for action in [
        "egress.d\u{e9}nied",
        "\u{65e5}\u{672c}",
        "egress.proxy_started\u{a0}",
    ] {
        let err = refused(action, started_json());
        assert_eq!(detail_str(&err, "action"), Some(action));
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn edge_denied_impossible_timestamp_refused() {
    assert!(check_egress_event("egress.denied", &denied_json()).is_ok());
    let bad = [
        "2026-99-99T99:99:99Z",
        "2026-13-01T00:00:00Z",
        "2026-00-10T00:00:00Z",
        "2026-01-00T00:00:00Z",
        "2026-01-32T00:00:00Z",
        "2026-01-01T25:00:00Z",
        "2026-01-01T24:00:01Z",
        "2026-01-01T24:00:00.001Z",
        "2026-01-01T23:60:00Z",
        "2026-01-01T23:59:60Z",
    ];
    for value in bad {
        for field in ["firstAt", "lastAt"] {
            let err = refused("egress.denied", denied_with(field, jstr(value)));
            is_refused_with(&err, field);
            assert!(!err.message.contains(value));
        }
    }
}

#[test]
fn edge_denied_timestamp_edges_accepted() {
    for value in [
        "2026-02-31T00:00:00Z",
        "2026-01-01T24:00:00Z",
        "2026-01-01T24:00:00.000Z",
        "2026-12-31T23:59:59.999Z",
    ] {
        assert!(matches!(
            check_egress_event("egress.denied", &denied_with("firstAt", jstr(value))),
            Ok(EgressEvent::Denied { .. })
        ));
        assert!(matches!(
            check_egress_event("egress.denied", &denied_with("lastAt", jstr(value))),
            Ok(EgressEvent::Denied { .. })
        ));
    }
}

#[test]
fn edge_summary_fold_count_saturates() {
    let mut denied: Vec<ActivityRow> = (0..19)
        .map(|i| plain_row(&format!("h{i}.example"), 1))
        .collect();
    denied.push(plain_row("big.example", u64::MAX));
    denied.push(plain_row("one.example", 1));
    let summary = egress_summary_of(&[], &denied);
    assert_eq!(summary.denied.len(), 20);
    assert_eq!(summary.denied[..19], denied[..19]);
    let fold = summary.denied.last().expect("fold row");
    assert_eq!(fold.host, "other");
    assert_eq!(fold.count, u64::MAX);
}

#[test]
fn edge_summary_fold_count_exact_sum_at_max() {
    let mut denied: Vec<ActivityRow> = (0..19)
        .map(|i| plain_row(&format!("h{i}.example"), 1))
        .collect();
    denied.push(plain_row("big.example", u64::MAX - 1));
    denied.push(plain_row("one.example", 1));
    let fold = egress_summary_of(&[], &denied)
        .denied
        .pop()
        .expect("fold row");
    assert_eq!(fold.count, u64::MAX);
}

#[test]
fn edge_staged_ignores_slice_contents() {
    let engine = FakeEngine::new();
    let allowlist = sandbox_network(NetworkMode::Allowlist);
    let texts: Vec<String> = vec![
        String::new(),
        " ".into(),
        "caf\u{e9}".into(),
        "dup".into(),
        "dup".into(),
    ];
    let mut callback_calls = 0usize;
    let err = ensure_egress(&engine, &allowlist, "proj_1", &texts, &texts, &mut |_| {
        callback_calls += 1;
    })
    .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    let err = egress_for_launch(&engine, &allowlist, "proj_1", &texts, &texts, &mut |_| {
        callback_calls += 1;
    })
    .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let got = egress_for_launch(&engine, &sandbox, "proj_1", &texts, &texts, &mut |_| {
            callback_calls += 1;
        })
        .expect("no egress outside allowlist");
        assert!(got.is_none());
    }
    let err = remove_egress_leftovers(&engine, &texts).expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
    assert_eq!(callback_calls, 0);
}

fn staged_outcome(plugin_ids: &[String], hosts: &[String]) -> (usize, usize) {
    let engine = FakeEngine::new();
    let allowlist = sandbox_network(NetworkMode::Allowlist);
    let mut callback_calls = 0usize;
    let err = ensure_egress(
        &engine,
        &allowlist,
        "proj_1",
        plugin_ids,
        hosts,
        &mut |_| {
            callback_calls += 1;
        },
    )
    .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    let err = egress_for_launch(
        &engine,
        &allowlist,
        "proj_1",
        plugin_ids,
        hosts,
        &mut |_| {
            callback_calls += 1;
        },
    )
    .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let got = egress_for_launch(&engine, &sandbox, "proj_1", plugin_ids, hosts, &mut |_| {
            callback_calls += 1;
        })
        .expect("no egress outside allowlist");
        assert!(got.is_none());
    }
    let err = remove_egress_leftovers(&engine, plugin_ids).expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    (engine.call_count(), callback_calls)
}

#[test]
fn edge_staged_empty_slices_unsupported() {
    assert_eq!(staged_outcome(&[], &[]), (0, 0));
}

#[test]
fn edge_staged_slice_element_variants() {
    let variants: [Vec<String>; 4] = [
        vec![String::new()],
        vec![" ".into()],
        vec!["caf\u{e9}".into()],
        vec!["dup".into(), "dup".into()],
    ];
    for texts in &variants {
        assert_eq!(staged_outcome(texts, texts), (0, 0));
    }
}

#[test]
fn edge_launch_ignores_project_id_empty() {
    let engine = FakeEngine::new();
    let project_id = "";
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let got = egress_for_launch(&engine, &sandbox, project_id, &[], &[], &mut |_| {})
            .expect("no egress outside allowlist");
        assert!(got.is_none());
    }
    let allowlist = sandbox_network(NetworkMode::Allowlist);
    let err = egress_for_launch(&engine, &allowlist, project_id, &[], &[], &mut |_| {})
        .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_launch_ignores_project_id_whitespace() {
    let engine = FakeEngine::new();
    let project_id = " ";
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let got = egress_for_launch(&engine, &sandbox, project_id, &[], &[], &mut |_| {})
            .expect("no egress outside allowlist");
        assert!(got.is_none());
    }
    let allowlist = sandbox_network(NetworkMode::Allowlist);
    let err = egress_for_launch(&engine, &allowlist, project_id, &[], &[], &mut |_| {})
        .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_launch_ignores_project_id_negative_looking() {
    let engine = FakeEngine::new();
    let project_id = "-x";
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let got = egress_for_launch(&engine, &sandbox, project_id, &[], &[], &mut |_| {})
            .expect("no egress outside allowlist");
        assert!(got.is_none());
    }
    let allowlist = sandbox_network(NetworkMode::Allowlist);
    let err = egress_for_launch(&engine, &allowlist, project_id, &[], &[], &mut |_| {})
        .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_launch_ignores_project_id_non_ascii() {
    let engine = FakeEngine::new();
    let project_id = "caf\u{e9}";
    for mode in [NetworkMode::Full, NetworkMode::None] {
        let sandbox = sandbox_network(mode);
        let got = egress_for_launch(&engine, &sandbox, project_id, &[], &[], &mut |_| {})
            .expect("no egress outside allowlist");
        assert!(got.is_none());
    }
    let allowlist = sandbox_network(NetworkMode::Allowlist);
    let err = egress_for_launch(&engine, &allowlist, project_id, &[], &[], &mut |_| {})
        .expect_err("unsupported");
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(engine.call_count(), 0);
}

#[test]
fn edge_blocked_message_project_text_empty() {
    let row = plain_row("a.example", 1);
    let project_id = "";
    let message = egress_blocked_message(project_id, std::slice::from_ref(&row));
    assert!(
        message.contains("wefton sandbox egress allow a.example --project '' --actor human:<name>")
    );
}

#[test]
fn edge_blocked_message_project_text_whitespace() {
    let row = plain_row("a.example", 1);
    let project_id = " ";
    let message = egress_blocked_message(project_id, std::slice::from_ref(&row));
    assert!(
        message
            .contains("wefton sandbox egress allow a.example --project ' ' --actor human:<name>")
    );
}

#[test]
fn edge_blocked_message_project_text_non_ascii() {
    let row = plain_row("a.example", 1);
    let project_id = "caf\u{e9}";
    let message = egress_blocked_message(project_id, std::slice::from_ref(&row));
    assert!(
        message.contains(
            "wefton sandbox egress allow a.example --project 'café' --actor human:<name>"
        )
    );
}

#[test]
fn edge_blocked_message_empty_denied_placeholder() {
    let message = egress_blocked_message("p", &[]);
    assert!(message.starts_with("agent tried to reach  and was blocked."));
    assert!(message.ends_with("The agent cannot change it."));
}

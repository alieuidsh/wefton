use super::*;

fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        _ => panic!("refusal names its reason"),
    }
}

struct Recording {
    stdout: String,
    stderr: String,
    exit: i32,
    envs: std::sync::Mutex<Vec<BTreeMap<String, String>>>,
}

impl ProcessPort for Recording {
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.envs.lock().unwrap().push(request.environment.clone());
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

fn recording_transport(
    port: Arc<Recording>,
) -> wefton_transports::session_oneshot::OneShotTransport {
    open_one_shot_transport(port, Default::default(), event_manifest(), options()).unwrap()
}

fn login_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("fixture login dir");
    dir
}

fn ok_output() -> String {
    "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":12,\"output\":5},\"content\":[{\"type\":\"text\",\"text\":\"answer\"}]}}\n{\"type\":\"agent_settled\"}\n".into()
}

/// An unknown selected-account login refuses the one-shot open with a
/// stable reason instead of silently using the ambient login.
#[test]
fn sr_wf_failover_oneshot_unknown_account_login_refused() {
    let port = Arc::new(Recording {
        stdout: String::new(),
        stderr: String::new(),
        exit: 0,
        envs: std::sync::Mutex::new(Vec::new()),
    });
    let transport = recording_transport(port.clone());
    let missing = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-missing",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&missing);
    let mut open = open_request();
    open.account_login_ref = Some(missing.to_string_lossy().into_owned());
    let error = transport.open_runtime(&open).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        reason_of(&error),
        "runtime_account_login_unknown",
        "stable refusal reason"
    );
    assert!(
        port.envs.lock().unwrap().is_empty(),
        "refused before any spawn"
    );
}

/// A known selected-account login runs the one-shot turn with that login:
/// the per-turn spawn environment points at it.
#[test]
fn sr_wf_failover_oneshot_selected_account_login_used() {
    let dir = login_dir("oneshot");
    let port = Arc::new(Recording {
        stdout: ok_output(),
        stderr: String::new(),
        exit: 0,
        envs: std::sync::Mutex::new(Vec::new()),
    });
    let transport = recording_transport(port.clone());
    let mut open = open_request();
    open.account_login_ref = Some(dir.to_string_lossy().into_owned());
    let id = transport.open_runtime(&open).unwrap();
    let mut pending = turn();
    pending.runtime_session_id = id;
    let result = transport.send_turn(&pending, &mut |_| {}).unwrap();
    assert!(result.ok, "scripted turn must succeed: {result:?}");
    let envs = port.envs.lock().unwrap();
    assert_eq!(envs.len(), 1, "one spawn per turn");
    assert_eq!(
        envs[0].get("HOME"),
        Some(&dir.to_string_lossy().into_owned()),
        "turn runs with the selected login home"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Pi's live text (message_update/text_delta) surfaces as Text events
/// while the turn runs, so the silence watch sees a working turn.
#[test]
fn rt5_pi_live_text_delta_events() {
    let output = "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"hel\"}}\n{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"lo\"}}\n".to_string() + &ok_output();
    let (result, events, _) = run_script(&output, "", 0);
    assert!(result.ok);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            TurnEventKind::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "hello");
}

/// Pi tool start/end (toolCallId) map to the tool lifecycle events the
/// supervisor counts as work, and the unknown-activity marker is gone.
#[test]
fn rt5_pi_tool_lifecycle_events_replace_unknown_marker() {
    let output = "{\"type\":\"tool_execution_start\",\"toolCallId\":\"build-1\"}\n{\"type\":\"tool_execution_end\",\"toolCallId\":\"build-1\"}\n".to_string() + &ok_output();
    let (result, events, _) = run_script(&output, "", 0);
    assert!(result.ok);
    assert!(events.contains(&TurnEventKind::ToolStart {
        activity_id: "build-1".into()
    }));
    assert!(events.contains(&TurnEventKind::ToolEnd {
        activity_id: "build-1".into()
    }));
    let start = events
        .iter()
        .position(|event| {
            matches!(event, TurnEventKind::ToolStart { activity_id } if activity_id == "build-1")
        })
        .unwrap();
    let end = events
        .iter()
        .position(|event| {
            matches!(event, TurnEventKind::ToolEnd { activity_id } if activity_id == "build-1")
        })
        .unwrap();
    assert!(start < end, "start must precede end: {events:?}");
    assert!(
        !events.iter().any(|event| matches!(event,
            TurnEventKind::Progress { detail }
                if matches!(detail, J::Object(fields)
                    if matches!(fields.get("reason"), Some(J::String(reason))
                        if reason == "tool_activity_not_reported")))),
        "lifecycle seen, so no unknown marker: {events:?}"
    );
}

/// A tool that starts and never ends before the turn closes still
/// reported its start mid-stream, so the silence watch never mistakes the
/// quiet tool for a stalled turn while it runs.
#[test]
fn rt5_pi_unmatched_tool_start_still_counts_as_work() {
    let output = "{\"type\":\"tool_execution_start\",\"toolCallId\":\"slow-9\"}\n".to_string()
        + &ok_output();
    let (result, events, _) = run_script(&output, "", 0);
    assert!(result.ok);
    let start = events
        .iter()
        .position(|event| {
            matches!(event, TurnEventKind::ToolStart { activity_id } if activity_id == "slow-9")
        })
        .expect("the start must flow while the turn runs");
    // The start arrives before the turn-closing records, i.e. while the
    // process is still alive and the silence watch is listening.
    let closing = events
        .iter()
        .position(|event| {
            matches!(event, TurnEventKind::Progress { detail }
                if matches!(detail, J::Object(fields)
                    if matches!(fields.get("type"), Some(J::String(kind))
                        if kind == "agent_settled")))
        })
        .unwrap();
    assert!(start < closing, "start must precede the close: {events:?}");
}

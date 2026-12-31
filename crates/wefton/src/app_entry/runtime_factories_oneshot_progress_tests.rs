//! The Grok and Muse session factories built the way the product
//! builds them (production default, no manual override) must report progress
//! for a turn. The wire shapes are the runtimes' own recorded streams already
//! in the repo: the Grok `streaming-json` and the Muse `turn_json_stream`
//! fixtures, plus one real tool-running Muse turn recorded in this seat
//! (`muse_tool_turn_capture.jsonl`: header carries CLI version, date and the
//! exact command line) and one minimal two-tool Muse turn built from the
//! vendor format (`muse_two_tool_turn.jsonl`).
//!
//! Tool activity reporting: a count of 0 is never reported when
//! the vendor's one-shot output simply carries no tool events. Streams with
//! no tool lifecycle records close with an UNKNOWN progress marker
//! (`tool_activity: "unknown"`, reason `tool_activity_not_reported`, EN +
//! zh-TW text); streams that do carry tool records yield counted
//! `ToolStart`/`ToolEnd` events and no marker.
//!
//! Vendor evidence, per runtime (asserted below, not just claimed):
//! - Muse: the installed CLI emits `task.lifecycle.started` /
//!   `task.lifecycle.completed` records carrying the executing task in
//!   `payload.task_id` (see the capture header). The production one-shot path
//!   (`transports/src/session_oneshot_turn.rs`) maps exactly those two record
//!   types to `ToolStart`/`ToolEnd`; every other record type still surfaces
//!   as text or progress records. The older recorded Muse fixtures carry no
//!   `payload_type` at all, so those turns report tool activity as unknown.
//! - Grok: no grok CLI or login exists in this seat, and the vendor's
//!   published headless-streaming page
//!   (https://docs.grok.com/build/cli/headless-scripting) describes
//!   `streaming-json` only as newline-delimited JSON events emitted as they
//!   arrive, with no tool-record catalog. The repo's recorded Grok streams
//!   carry `text`/`text`/`end` (plus an `error` auth record when logged
//!   out), and the production driver parses exactly those shapes
//!   (the output form in `assets/runtimes/runtime_records.json`). Synthesising Grok tool
//!   events from undescribed wire would be faked evidence and is forbidden,
//!   so the Grok factory and its event mapping are unchanged. Grok turns
//!   therefore report tool activity as unknown until GROK-TOOL-EVIDENCE
//!   records a real tool-running turn.
//!
//! Cursor is not covered here: `cursor_factory.rs` is not part of the build
//! (no `mod` declaration includes it, and its
//! `super::super::native_runtime_router` import resolves from no legal
//! position), no production path registers a cursor factory
//! (`production_factories` builds Codex/Muse/Grok/Pi only), and the probe
//! skips `cursor.cursor` as a retired runtime. Its `cfg!` gate was still
//! fixed for consistency; see the row report for the evidence.
use super::*;
use std::sync::{Arc, Mutex};
use wefton_contracts::turn_contract::{TurnEventKind, TurnStatus, default_turn_timeouts};
use wefton_execution_ports::process::ChildHandle;

const GROK_STREAM: &str =
    include_str!("../../../transports/tests/it/fixtures/rt22/stream_success.jsonl");
const GROK_AUTH_ERROR: &str =
    include_str!("../../../transports/tests/it/fixtures/rt22/not_logged_in.jsonl");
const MUSE_STREAM: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_stream_fixture.jsonl");
const MUSE_RATE_LIMITED: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_stream_rate_limited.jsonl");
/// Real tool-running Muse turn recorded in this seat with the production
/// factory argv (`muse exec --json --disable-approval --trust-workspace`).
/// `#` header lines carry CLI version, date and the exact command line.
const MUSE_TOOL_TURN: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_tool_turn_capture.jsonl");
/// Minimal Muse `turn_json_stream` turn with exactly two tool calls, built
/// from the vendor format (not a live recording): two
/// `task.lifecycle.started` / `task.lifecycle.completed` pairs plus the
/// `run_output_delta` / `run_terminal` records a completed turn needs.
const MUSE_TWO_TOOL_TURN: &str =
    include_str!("../../../transports/tests/it/fixtures/rt24/muse_two_tool_turn.jsonl");

struct ScriptPort {
    stdout: Vec<u8>,
}

impl ProcessPort for ScriptPort {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Ok(ChildHandle {
            tree: owned_tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(self.stdout.clone())),
            stderr: Box::new(std::io::empty()),
        })
    }
    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Ok(Some(wefton_execution_ports::process::ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _: &ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

fn script_open(agent: &str, runtime_id: &str, mode: &str, stdout: &str) -> RuntimeOpenRequest {
    let mut request = open_request(agent, false);
    request.runtime_id = runtime_id.into();
    request.mode = mode.into();
    let mut spawn = spawn_request(Vec::new());
    spawn.runtime_id = runtime_id.into();
    spawn.mode = mode.into();
    spawn.work.runtime_id = runtime_id.into();
    spawn.work.mode = mode.into();
    let first = started();
    spawn.scope = first.tree.scope.clone();
    spawn.work.scope = spawn.scope.clone();
    spawn.work.owner_epoch = first.tree.owner_epoch;
    spawn.cancel_ref = request.cancellation_ref.clone();
    request.plugin_version = spawn.version.selected_version.clone();
    let child = ChildHandle {
        tree: first.tree.clone(),
        stdin: Box::new(std::io::sink()),
        stdout: Box::new(std::io::Cursor::new(stdout.as_bytes().to_vec())),
        stderr: Box::new(std::io::empty()),
    };
    let mut boot = started();
    boot.scope = spawn.scope.clone();
    boot.work = spawn.work.clone();
    boot.selected_version = spawn.version.clone();
    boot.tree = child.tree.clone();
    request.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
        Arc::new(Backend(Mutex::new(Some(child)))),
        spawn,
        boot,
        Arc::new(ScriptPort {
            stdout: stdout.as_bytes().to_vec(),
        }),
    ));
    request
}

fn script_turn(session: &str, agent: &str, turn: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project-fixture".into(),
        agent_id: agent.into(),
        message_id: "m".into(),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "hello".into(),
        prompt_member_ids: vec!["m".into()],
        timeouts: default_turn_timeouts(),
        deadline: deadline_5s(),
        cancellation_ref: "cancel".into(),
    }
}

fn progress_marker() -> TurnEventKind {
    TurnEventKind::Progress {
        detail: JsonValue::Object(
            [(
                "tool_activity".into(),
                JsonValue::String("unobservable".into()),
            )]
            .into(),
        ),
    }
}

/// The turn-end marker the production one-shot path emits when the vendor's
/// output carries no tool lifecycle events: tool activity is unknown, never
/// 0. Carries the stable reason code and the bilingual human
/// text.
fn unknown_tool_activity() -> TurnEventKind {
    TurnEventKind::Progress {
        detail: JsonValue::Object(
            [
                ("tool_activity".into(), JsonValue::String("unknown".into())),
                (
                    "reason".into(),
                    JsonValue::String("tool_activity_not_reported".into()),
                ),
                (
                    "message".into(),
                    JsonValue::String(
                        "tool activity: not reported by this runtime / 工具活動：此執行環境不回報"
                            .into(),
                    ),
                ),
            ]
            .into(),
        ),
    }
}

fn has_unknown_tool_activity(progress: &[TurnEventKind]) -> bool {
    progress.iter().any(|event| match event {
        TurnEventKind::Progress { detail } => matches!(
            detail,
            JsonValue::Object(map)
                if matches!(map.get("tool_activity"), Some(JsonValue::String(status)) if status == "unknown")
        ),
        _ => false,
    })
}

/// Asserts the turn reports tool activity as unknown: the closing progress
/// event is the UNKNOWN marker with the stable reason code and both
/// languages (EN + zh-TW), never a 0 count.
fn assert_tool_activity_unknown(observed: &Observed, runtime: &str) {
    assert_eq!(
        observed.progress.last(),
        Some(&unknown_tool_activity()),
        "{runtime} reports tool activity as unknown when its stream carries no tool lifecycle events: {observed:?}"
    );
    let TurnEventKind::Progress { detail } = unknown_tool_activity() else {
        unreachable!("unknown marker is a progress event");
    };
    let JsonValue::Object(map) = &detail else {
        unreachable!("unknown marker detail is an object");
    };
    let message = match map.get("message") {
        Some(JsonValue::String(message)) => message,
        _ => unreachable!("unknown marker carries a message"),
    };
    assert!(
        message.contains("tool activity: not reported by this runtime"),
        "EN text present: {message:?}"
    );
    assert!(
        message.contains("工具活動：此執行環境不回報"),
        "zh-TW text present (no English interpolated): {message:?}"
    );
}

#[derive(Debug)]
struct Observed {
    progress: Vec<TurnEventKind>,
    texts: Vec<String>,
    starts: Vec<String>,
    ends: Vec<String>,
}

fn send(transport: &Arc<dyn TransportPort>, session: &str) -> (TurnResult, Observed) {
    let request = script_turn(session, "agent-fixture", "turn-1");
    let mut observed = Observed {
        progress: Vec::new(),
        texts: Vec::new(),
        starts: Vec::new(),
        ends: Vec::new(),
    };
    let result = transport
        .send_turn(&request, &mut |event| match event.event {
            TurnEventKind::Progress { .. } => observed.progress.push(event.event),
            TurnEventKind::Text { text } => observed.texts.push(text),
            TurnEventKind::ToolStart { activity_id } => observed.starts.push(activity_id),
            TurnEventKind::ToolEnd { activity_id } => observed.ends.push(activity_id),
            _ => {}
        })
        .unwrap();
    (result, observed)
}

fn json_lines(stream: &str) -> Vec<serde_json::Value> {
    stream
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("fixture line is JSON"))
        .collect()
}

/// Records of a captured stream fixture whose `#` header lines carry
/// provenance (CLI version, date, command). The production capture path
/// ignores non-`{` lines, so the header never reaches the driver.
fn captured_lines(stream: &str) -> Vec<serde_json::Value> {
    stream
        .lines()
        .filter(|line| {
            let line = line.trim();
            !line.is_empty() && !line.starts_with('#')
        })
        .map(|line| serde_json::from_str(line).expect("capture line is JSON"))
        .collect()
}

fn capture_header(stream: &str) -> Vec<String> {
    stream
        .lines()
        .take_while(|line| line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// `payload.task_id` of every `task.lifecycle.started` record, in order.
fn muse_tool_starts(stream: &str) -> Vec<String> {
    captured_lines(stream)
        .iter()
        .filter(|record| {
            record
                .get("payload_type")
                .and_then(serde_json::Value::as_str)
                == Some("task.lifecycle.started")
        })
        .map(|record| {
            record
                .get("payload")
                .and_then(|payload| payload.get("task_id"))
                .and_then(serde_json::Value::as_str)
                .expect("started record carries payload.task_id")
                .to_string()
        })
        .collect()
}

/// `payload.task_id` of every `task.lifecycle.completed` record, in order.
fn muse_tool_ends(stream: &str) -> Vec<String> {
    captured_lines(stream)
        .iter()
        .filter(|record| {
            record
                .get("payload_type")
                .and_then(serde_json::Value::as_str)
                == Some("task.lifecycle.completed")
        })
        .map(|record| {
            record
                .get("payload")
                .and_then(|payload| payload.get("task_id"))
                .and_then(serde_json::Value::as_str)
                .expect("completed record carries payload.task_id")
                .to_string()
        })
        .collect()
}

/// The `type` of every record in a Grok `streaming-json` capture, in order.
/// Tool lifecycle for Grok is unverified until GROK-TOOL-EVIDENCE records a
/// real tool-running turn, so this helper reports shapes only and never
/// asserts the absence of tool signals.
fn grok_record_types(stream: &str) -> Vec<String> {
    json_lines(stream)
        .iter()
        .map(|record| {
            record
                .get("type")
                .and_then(serde_json::Value::as_str)
                .expect("streaming-json record has a type")
                .to_string()
        })
        .collect()
}

/// The `payload.kind` of every record in a Muse `turn_json_stream` capture,
/// in order. Same vendor-evidence role as `grok_record_types`.
fn muse_record_kinds(stream: &str) -> Vec<String> {
    json_lines(stream)
        .iter()
        .map(|record| {
            record
                .get("payload")
                .and_then(|payload| payload.get("kind"))
                .and_then(serde_json::Value::as_str)
                .expect("turn_json_stream record has a payload kind")
                .to_string()
        })
        .collect()
}

#[test]
fn production_grok_maker_reports_progress_without_build_features() {
    // Recorded shapes, asserted: the repo's Grok streams carry only
    // text/event records. Tool lifecycle for Grok is unverified until
    // GROK-TOOL-EVIDENCE: no grok CLI or login exists in this seat to record
    // a tool-running turn, and the vendor's headless-streaming page
    // (https://docs.grok.com/build/cli/headless-scripting) publishes no
    // tool-record catalog for `streaming-json`.
    assert_eq!(grok_record_types(GROK_STREAM), ["text", "text", "end"]);
    assert_eq!(grok_record_types(GROK_AUTH_ERROR), ["error"]);
    let parent: wefton_contracts::child_env::ChildEnvironment =
        [("PATH".to_string(), "/usr/bin".to_string())]
            .into_iter()
            .collect();
    let factory = super::super::grok_factory::GrokFactory::from_catalog(parent).unwrap();
    let open = script_open("agent-fixture", "xai.grok", "one-shot", GROK_STREAM);
    let transport = factory.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let (result, observed) = send(&transport, &session);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("Hello, world!"));
    assert_eq!(observed.progress.len(), 5, "{observed:?}");
    assert_eq!(observed.progress[0], progress_marker());
    assert_eq!(observed.texts, vec!["Hello, ", "world!"]);
    // The Grok `streaming-json` format carries no tool lifecycle records
    // (see the module docs), so the turn reports tool activity as unknown,
    // never 0.
    assert_tool_activity_unknown(&observed, "xai.grok");
}

#[test]
fn production_muse_maker_reports_progress_without_build_features() {
    let manifest = wefton_transports::session_oneshot::manifest_transport("meta.muse").unwrap();
    let factory = super::super::MuseFactory {
        parent: [("PATH".to_string(), "/usr/bin".to_string())]
            .into_iter()
            .collect(),
        manifest,
    };
    // Vendor evidence, asserted: every recorded Muse stream carries only
    // output/usage/terminal records, so no tool lifecycle signal reaches
    // the driver.
    assert_eq!(
        muse_record_kinds(MUSE_STREAM),
        [
            "run_output_delta",
            "run_output_delta",
            "run_usage",
            "run_terminal"
        ]
    );
    assert_eq!(
        muse_record_kinds(MUSE_RATE_LIMITED),
        ["run_output_delta", "run_terminal"]
    );
    let root = tempfile::tempdir().unwrap();
    let open = super::muse_open_request(root.path(), MUSE_STREAM);
    let transport = factory.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let (result, observed) = send(&transport, &session);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("Fixed the bug."));
    assert_eq!(observed.progress.len(), 6, "{observed:?}");
    assert_eq!(observed.progress[0], progress_marker());
    assert_eq!(observed.texts, vec!["Fixed the ", "bug."]);
    // This recorded stream carries no `task.lifecycle` records, so the turn
    // reports tool activity as unknown, never 0.
    assert_tool_activity_unknown(&observed, "meta.muse");
}

#[test]
fn production_muse_maker_reports_tool_lifecycle_for_real_tool_turn() {
    // Provenance, asserted: the capture header records the CLI version, the
    // date and the exact command line of the real recorded turn.
    let header = capture_header(MUSE_TOOL_TURN);
    assert!(!header.is_empty(), "capture carries a provenance header");
    let joined = header.join("\n");
    for marker in ["# CLI:", "# date:", "# command:"] {
        assert!(joined.contains(marker), "header holds {marker}");
    }
    // Vendor evidence, asserted from the real capture: the turn ran tools
    // (a `tool.result` naming `read_file`) and every started task completed.
    let starts = muse_tool_starts(MUSE_TOOL_TURN);
    let ends = muse_tool_ends(MUSE_TOOL_TURN);
    assert_eq!(starts.len(), 4, "{starts:?}");
    assert_eq!(ends, starts, "every started task completed, in order");
    let records = captured_lines(MUSE_TOOL_TURN);
    let tool_results: Vec<&serde_json::Value> = records
        .iter()
        .filter(|record| {
            record
                .get("payload_type")
                .and_then(serde_json::Value::as_str)
                == Some("tool.result")
        })
        .collect();
    assert_eq!(tool_results.len(), 1);
    assert_eq!(
        tool_results[0]
            .get("payload")
            .and_then(|payload| payload.get("correlation_facts"))
            .and_then(|facts| facts.get("tool_name"))
            .and_then(serde_json::Value::as_str),
        Some("read_file")
    );
    let manifest = wefton_transports::session_oneshot::manifest_transport("meta.muse").unwrap();
    let factory = super::super::MuseFactory {
        parent: [("PATH".to_string(), "/usr/bin".to_string())]
            .into_iter()
            .collect(),
        manifest,
    };
    let root = tempfile::tempdir().unwrap();
    let open = super::muse_open_request(root.path(), MUSE_TOOL_TURN);
    let transport = factory.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let (result, observed) = send(&transport, &session);
    assert_eq!(result.status, TurnStatus::Completed);
    // The recorded prompt asked for the package name in the first 10 lines
    // of Cargo.toml; there is none, so the model replied "none".
    assert_eq!(result.reply.as_deref(), Some("none"));
    assert!(!observed.progress.is_empty(), "{observed:?}");
    assert_eq!(observed.starts, starts, "{observed:?}");
    assert_eq!(observed.ends, ends, "{observed:?}");
    assert!(
        !has_unknown_tool_activity(&observed.progress),
        "tool lifecycle was reported, so no unknown marker: {observed:?}"
    );
}

#[test]
fn production_muse_maker_counts_two_tool_calls() {
    // Fixture shapes, asserted: exactly two tool start/end pairs in the
    // vendor's `task.lifecycle` format, plus the output and terminal
    // records of a completed turn.
    let starts = muse_tool_starts(MUSE_TWO_TOOL_TURN);
    let ends = muse_tool_ends(MUSE_TWO_TOOL_TURN);
    assert_eq!(starts, ["tool-1", "tool-2"]);
    assert_eq!(ends, starts, "every started task completed, in order");
    let manifest = wefton_transports::session_oneshot::manifest_transport("meta.muse").unwrap();
    let factory = super::super::MuseFactory {
        parent: [("PATH".to_string(), "/usr/bin".to_string())]
            .into_iter()
            .collect(),
        manifest,
    };
    let root = tempfile::tempdir().unwrap();
    let open = super::muse_open_request(root.path(), MUSE_TWO_TOOL_TURN);
    let transport = factory.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let (result, observed) = send(&transport, &session);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("two tools ran"));
    assert_eq!(observed.progress[0], progress_marker());
    assert_eq!(observed.texts, vec!["two tools ran"]);
    assert_eq!(observed.starts, ["tool-1", "tool-2"], "{observed:?}");
    assert_eq!(observed.ends, ["tool-1", "tool-2"], "{observed:?}");
    assert!(
        !has_unknown_tool_activity(&observed.progress),
        "tool lifecycle was reported, so no unknown marker: {observed:?}"
    );
}

/// A stand-in Muse ends its tools in every form the vendor has, and one goes
/// into the background: each is read as what it is.
#[test]
fn production_muse_maker_reads_every_way_a_tool_is_over() {
    let forms = [
        "completed",
        "failed",
        "cancelled",
        "rejected",
        "timed_out",
        "interrupted",
        "abandoned",
    ];
    let task = |step: &str, id: &str, event: serde_json::Value| {
        serde_json::json!({
            "payload_type": format!("task.lifecycle.{step}"),
            "payload": {"task_id": id, "run_stream": {"id": "run"}, "event": event},
        })
        .to_string()
    };
    let mut lines = Vec::new();
    for id in forms.iter().copied().chain(["behind"]) {
        lines.push(task(
            "proposed",
            id,
            serde_json::json!({"task_kind": "tool.bash"}),
        ));
        lines.push(task(
            "scheduled",
            id,
            serde_json::json!({"idempotency_key": format!("tool:call_{id}")}),
        ));
        lines.push(task("started", id, serde_json::json!({})));
        if id != "behind" {
            lines.push(task(id, id, serde_json::json!({})));
        }
    }
    lines.push(
        serde_json::json!({"payload_type": "tool.result", "payload": {
            "call_id": "call_behind", "correlation_facts": {"outcome": "success"}}})
        .to_string(),
    );
    lines.push(
        serde_json::json!({"payload": {"kind": "run_output_delta", "text": "done"}}).to_string(),
    );
    lines.push(
        serde_json::json!({"payload": {"kind": "run_terminal", "terminal": "completed"}})
            .to_string(),
    );
    let stream = lines.join("\n") + "\n";
    let manifest = wefton_transports::session_oneshot::manifest_transport("meta.muse").unwrap();
    let factory = super::super::MuseFactory {
        parent: [("PATH".to_string(), "/usr/bin".to_string())]
            .into_iter()
            .collect(),
        manifest,
    };
    let root = tempfile::tempdir().unwrap();
    let open = super::muse_open_request(root.path(), &stream);
    let transport = factory.maker().make(&open).unwrap();
    let session = transport.open_runtime(&open).unwrap();
    let (result, observed) = send(&transport, &session);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(observed.starts.len(), forms.len() + 1, "{observed:?}");
    assert_eq!(observed.ends, forms, "{observed:?}");
    let background = observed.progress.iter().filter(|event| {
        matches!(event, TurnEventKind::Progress { detail: JsonValue::Object(fields) }
            if fields.get("kind") == Some(&JsonValue::String("tool_background".into()))
                && fields.get("activity_id") == Some(&JsonValue::String("behind".into())))
    });
    assert!(background.count() >= 1, "{observed:?}");
}

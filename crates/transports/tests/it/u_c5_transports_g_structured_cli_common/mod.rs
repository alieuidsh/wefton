pub use std::io::Read;
pub use std::path::PathBuf;
pub use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, SystemTime};

pub use serde_json::json;
pub use wefton_contracts::activity_event::ProcessActivitySample;
pub use wefton_contracts::child_env::ChildEnvironment;
pub use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
pub use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
pub use wefton_contracts::turn_contract::{CancellationRequest, CancellationState, TurnStatus};
pub use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest,
};
pub use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
pub use wefton_transports::captured_child::{
    CaptureObserver, CaptureOutcome, CaptureResult, TransportEventMark,
};
pub use wefton_transports::structured_cli::{
    EventMap, JsonMap, ParseMode, ReplyPatternProblem, StructuredCliRequest, StructuredCliResult,
    StructuredFailureReason, classify_structured, normalize_json_map, reply_pattern_max_length,
    reply_pattern_problem, run_structured_cli, utf8_env_defaults,
};

pub const FIELD_RULE: &str = "must be a top-level key of letters, digits and underscores";

pub fn unused() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "the fake process port does not run children".to_string(),
        details: Default::default(),
    }
}

pub struct CountingPort {
    spawns: AtomicUsize,
}

impl Default for CountingPort {
    fn default() -> Self {
        Self::new()
    }
}

impl CountingPort {
    pub fn new() -> Self {
        Self {
            spawns: AtomicUsize::new(0),
        }
    }

    pub fn spawn_count(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }
}

impl ProcessPort for CountingPort {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Err(unused())
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused())
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(unused())
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused())
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused())
    }

    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(unused())
    }
}

pub struct Live;

impl CancellationState for Live {
    fn is_cancelled(&self) -> bool {
        false
    }

    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

pub struct Quiet;

impl CaptureObserver for Quiet {
    fn on_activity(&mut self) {}

    fn on_stderr(&mut self, _tail: &str) -> bool {
        false
    }

    fn on_event(&mut self, _event: &JsonValue) {}

    fn on_transport_event(&mut self, _mark: &TransportEventMark) {}

    fn is_final_result(&mut self, _stdout: &str) -> bool {
        false
    }

    fn on_result(&mut self) -> bool {
        false
    }
}

pub fn jv(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
        serde_json::Value::Number(number) => JsonValue::Number(match number.as_i64() {
            Some(signed) => JsonNumber::Signed(signed),
            None => JsonNumber::Unsigned(number.as_u64().unwrap_or(0)),
        }),
        serde_json::Value::String(text) => JsonValue::String(text),
        serde_json::Value::Array(items) => JsonValue::Array(items.into_iter().map(jv).collect()),
        serde_json::Value::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(key, item)| (key, jv(item))).collect())
        }
    }
}

pub fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

pub fn text_of<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match field(value, key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

pub fn jl(records: &[serde_json::Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}

pub fn capture(outcome: CaptureOutcome, exit_code: Option<i32>, stdout: &str) -> CaptureResult {
    CaptureResult {
        outcome,
        exit_code,
        os_error_code: None,
        stdout: stdout.to_string(),
        stderr_tail: String::new(),
        duration_ms: 5,
        result_grace_expired: false,
        cleanup: wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead,
    }
}

pub fn exited(stdout: &str) -> CaptureResult {
    capture(CaptureOutcome::Exited, Some(0), stdout)
}

pub fn classify(capture: &CaptureResult, parse: ParseMode) -> StructuredCliResult {
    classify_structured(capture, parse, None, None, None)
}

pub fn classify_events(capture: &CaptureResult, map: &EventMap) -> StructuredCliResult {
    classify_structured(capture, ParseMode::Events, None, None, Some(map))
}

pub fn classify_json(capture: &CaptureResult, map: &JsonMap) -> StructuredCliResult {
    classify_structured(capture, ParseMode::Json, Some(map), None, None)
}

pub fn classify_text(capture: &CaptureResult, pattern: Option<&str>) -> StructuredCliResult {
    classify_structured(capture, ParseMode::Text, None, pattern, None)
}

pub fn json_map(reply_field: &str) -> JsonMap {
    JsonMap {
        reply_field: reply_field.to_string(),
        status_field: None,
        ok_values: None,
        usage_field: None,
        session_field: None,
    }
}

pub fn event_map() -> EventMap {
    EventMap {
        event_type_field: None,
        result_event: None,
        text_event: None,
        error_event: None,
        fallback_type_field: None,
        content_field: None,
        content_candidates: Vec::new(),
        session_fields: Vec::new(),
        result_text_field: None,
        error_message_field: None,
        ignore_parent_tool_call_id: false,
        append_text_deltas: false,
    }
}

pub fn copilot_map() -> EventMap {
    EventMap {
        event_type_field: Some("type".to_string()),
        fallback_type_field: Some("event".to_string()),
        result_event: Some("result".to_string()),
        text_event: Some("assistant.message".to_string()),
        content_field: Some("content".to_string()),
        session_fields: vec!["sessionId".to_string(), "session_id".to_string()],
        ignore_parent_tool_call_id: true,
        ..event_map()
    }
}

pub fn progress_result() -> String {
    jl(&[
        json!({"type": "progress", "text": "working"}),
        json!({"type": "result", "text": "done"}),
    ])
}

pub fn answer(status: &str, response: &str) -> String {
    let record = json!({
        "conversation_id": "565168c3-82cb-427e-9ed9-34da9e8a2abc",
        "status": status,
        "usage": {"input_tokens": 10, "output_tokens": 2, "total_tokens": 12},
        "response": response,
    });
    format!("{record}\n")
}

pub fn status_map(ok_values: Option<Vec<&str>>) -> JsonMap {
    JsonMap {
        status_field: Some("status".to_string()),
        ok_values: ok_values.map(|values| values.into_iter().map(str::to_string).collect()),
        ..json_map("response")
    }
}

pub fn pi_records(assistant: Option<serde_json::Value>, settled: bool) -> Vec<serde_json::Value> {
    let mut records = vec![
        json!({"type": "system", "subtype": "init"}),
        json!({"type": "message_end", "message": {"role": "user",
            "content": [{"type": "text", "text": "ping"}]}}),
    ];
    records.extend(assistant);
    records.push(json!({"type": "turn_end"}));
    records.push(json!({"type": "agent_end"}));
    if settled {
        records.push(json!({"type": "agent_settled", "aborted": false}));
    }
    records
}

pub fn pi_assistant(text: &str) -> serde_json::Value {
    json!({"type": "message_end", "message": {"role": "assistant", "model": "model-a",
        "content": [{"type": "text", "text": text}], "stopReason": "stop"}})
}

pub fn request(parse: ParseMode) -> StructuredCliRequest {
    StructuredCliRequest {
        command: "cli".to_string(),
        argv: Vec::new(),
        cwd: PathBuf::from("."),
        env: ChildEnvironment::new(),
        exact_env: false,
        input: None,
        timeout_ms: 1000,
        max_output_bytes: None,
        parse,
        event_map: None,
        json_map: None,
        reply_pattern: None,
        result_grace_ms: 0,
    }
}

pub fn refused(port: &CountingPort, request: &StructuredCliRequest) -> WeftonError {
    match run_structured_cli(port, &ChildEnvironment::new(), request, &Live, &mut Quiet) {
        Err(error) => error,
        Ok(_) => panic!("the run was expected to be refused"),
    }
}

pub fn failure_of(
    result: &StructuredCliResult,
) -> (TurnStatus, Option<StructuredFailureReason>, Option<String>) {
    (
        result.status.clone(),
        result.reason.clone(),
        result.reply.clone(),
    )
}

pub fn tree_identity() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 0,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}

pub fn spawn_error(code: &str) -> WeftonError {
    let mut error = unused();
    error
        .details
        .insert("code".to_string(), JsonValue::String(code.to_string()));
    error
}

pub struct RecordingPort {
    code: &'static str,
    requests: Mutex<Vec<ProcessSpawnRequest>>,
}

impl RecordingPort {
    pub fn new(code: &'static str) -> Self {
        Self {
            code,
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn seen(&self) -> Vec<ProcessSpawnRequest> {
        self.requests
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default()
    }
}

impl ProcessPort for RecordingPort {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Err(unused())
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused())
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        if let Ok(mut list) = self.requests.lock() {
            list.push(request.clone());
        }
        Err(spawn_error(self.code))
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused())
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused())
    }

    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(unused())
    }
}

pub fn run_with(
    port: &RecordingPort,
    parent: &ChildEnvironment,
    request: &StructuredCliRequest,
) -> StructuredCliResult {
    match run_structured_cli(port, parent, request, &Live, &mut Quiet) {
        Ok(result) => result,
        Err(_) => panic!("the run was expected to settle with a result"),
    }
}

pub fn env_of(pairs: &[(&str, &str)]) -> ChildEnvironment {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

pub struct StayOpenPort {
    pub fixture: Vec<u8>,
    pub closed: Arc<AtomicBool>,
    pub closes: Arc<AtomicUsize>,
}

struct HeldOpen {
    pending: Vec<u8>,
    closed: Arc<AtomicBool>,
}

impl Read for HeldOpen {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if !self.pending.is_empty() {
            let count = self.pending.len().min(buffer.len());
            buffer[..count].copy_from_slice(&self.pending[..count]);
            self.pending.drain(..count);
            return Ok(count);
        }
        while !self.closed.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(0)
    }
}

impl ProcessPort for StayOpenPort {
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
        Err(unused())
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(HeldOpen {
                pending: self.fixture.clone(),
                closed: Arc::clone(&self.closed),
            }),
            stderr: Box::new(std::io::empty()),
        })
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused())
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused())
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

pub struct Cancelled;

impl CancellationState for Cancelled {
    fn is_cancelled(&self) -> bool {
        true
    }

    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

pub fn spawned_once(port: &RecordingPort) -> ProcessSpawnRequest {
    let mut seen = port.seen();
    assert_eq!(seen.len(), 1);
    seen.remove(0)
}

pub fn pi_run(records: &[serde_json::Value], exit_code: i32) -> StructuredCliResult {
    let run = capture(CaptureOutcome::Exited, Some(exit_code), &jl(records));
    classify(&run, ParseMode::Events)
}

pub fn refusal(map: serde_json::Value) -> WeftonError {
    match normalize_json_map(&jv(map)) {
        Err(error) => error,
        Ok(_) => panic!("the json map was expected to be refused"),
    }
}

pub fn refusal_of(map: serde_json::Value) -> (ErrorCode, String) {
    let error = refusal(map);
    (error.code, error.message)
}

pub fn grouped(width: usize) -> String {
    format!("({})", "a".repeat(width))
}

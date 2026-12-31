#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRoot {
    _path: String,
}

pub fn read_root(
    root: &str,
) -> Result<crate::acp_permission::ReadRoot, wefton_foundation::core_error::WeftonError> {
    match normalised_root(root) {
        Some(path) => Ok(crate::acp_permission::ReadRoot { _path: path }),
        None => Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "read_root must be an absolute container path".to_string(),
            details: [(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("invalid_read_root".to_string()),
            )]
            .into_iter()
            .collect(),
        }),
    }
}

pub fn read_root_text(root: &crate::acp_permission::ReadRoot) -> &str {
    root._path.as_str()
}

const READ_KINDS: [&str; 2] = ["read", "search"];
const READ_TITLES: [&str; 2] = ["external_directory", "read"];
const READ_VERBS: [&str; 3] = ["read", "search", "read_file"];
const DENIED_KINDS: [&str; 5] = ["edit", "execute", "fetch", "delete", "move"];
const DENIED_WORDS: [&str; 16] = [
    "write", "edit", "create", "delete", "remove", "move", "rm", "bash", "exec", "execute",
    "shell", "patch", "fetch", "command", "run", "git",
];
const PATH_KEYS: [&str; 5] = ["filepath", "parentDir", "path", "paths", "patterns"];
const SEARCH_PATTERN_KEYS: [&str; 1] = ["pattern"];
const PATH_TITLE_INPUT_KEYS: [&str; 2] = ["filepath", "parentDir"];

fn as_object(
    value: &wefton_foundation::core_error::JsonValue,
) -> Option<&std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>> {
    match value {
        wefton_foundation::core_error::JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn field_text<'a>(
    map: &'a std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
) -> &'a str {
    match map.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(text)) => text.as_str(),
        _ => "",
    }
}

fn posix_normalize(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        } else if segment == ".." {
            stack.pop();
        } else {
            stack.push(segment);
        }
    }
    if stack.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", stack.join("/"))
    }
}

fn normalised_root(root: &str) -> Option<String> {
    if !root.starts_with('/') {
        return None;
    }
    let normal = posix_normalize(root);
    let stripped = normal.trim_end_matches('/');
    if stripped.len() > 1 && !stripped.contains('*') {
        Some(stripped.to_string())
    } else {
        None
    }
}

fn normalised_candidate(candidate: &str) -> Option<String> {
    let slashed = candidate.replace('\\', "/");
    let trimmed = slashed
        .strip_suffix("/**")
        .or_else(|| slashed.strip_suffix("/*"))
        .unwrap_or(&slashed);
    if !trimmed.starts_with('/') || trimmed.contains('*') {
        return None;
    }
    Some(posix_normalize(trimmed))
}

fn under_root(path: &str, roots: &[String]) -> bool {
    roots
        .iter()
        .any(|root| path == root || path.starts_with(&format!("{root}/")))
}

fn leading_token(name: &str) -> Option<String> {
    let trimmed = name.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let first = trimmed.split_whitespace().next()?;
    let before_paren = first.split('(').next().unwrap_or(first);
    let cleaned = before_paren.trim_end_matches([':', ',', ';', '!', '?', '.']);
    (!cleaned.is_empty()).then(|| cleaned.to_lowercase())
}

fn has_denied_verb(name: &str) -> bool {
    let Some(token) = leading_token(name) else {
        return false;
    };
    // Bare filenames (e.g. "command.rs", "edit.rs") are not tool verbs.
    if token.contains('.') {
        return false;
    }
    token
        .split(['_', '-'])
        .any(|part| DENIED_WORDS.contains(&part))
}

fn title_has_read_verb(title: &str) -> bool {
    let Some(first) = title.split_whitespace().next() else {
        return false;
    };
    let before_paren = first.split('(').next().unwrap_or(first);
    let verb = before_paren.trim_end_matches(':').to_lowercase();
    READ_VERBS.contains(&verb.as_str())
}

fn is_read_like(
    kind: &str,
    title: &str,
    permission: &str,
    raw_input: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> (bool, bool) {
    let denied_word = [title, permission].iter().any(|name| has_denied_verb(name));
    let path_titled = kind == "other"
        && title.starts_with('/')
        && raw_input
            .keys()
            .all(|key| PATH_TITLE_INPUT_KEYS.contains(&key.as_str()));
    let names = [title.to_lowercase(), permission.to_lowercase()];
    let read_shape = READ_KINDS.contains(&kind)
        || names
            .iter()
            .any(|name| READ_TITLES.contains(&name.as_str()))
        || (kind.is_empty() && title_has_read_verb(title))
        || path_titled;
    (read_shape && !denied_word, path_titled)
}

pub fn read_permission_allowed(
    params: &wefton_foundation::core_error::JsonValue,
    read_roots: &[crate::acp_permission::ReadRoot],
) -> bool {
    if read_roots.is_empty() {
        return false;
    }
    let empty: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> =
        std::collections::BTreeMap::new();
    let tool_call = as_object(params)
        .and_then(|top| top.get("toolCall"))
        .and_then(as_object)
        .unwrap_or(&empty);
    let raw_input = tool_call
        .get("rawInput")
        .and_then(as_object)
        .unwrap_or(&empty);
    let kind = field_text(tool_call, "kind");
    let title = field_text(tool_call, "title");
    let permission = field_text(raw_input, "permission");
    if DENIED_KINDS.contains(&kind) {
        return false;
    }
    let (read_like, path_titled) = is_read_like(kind, title, permission, raw_input);
    if !read_like {
        return false;
    }
    for (key, value) in raw_input.iter() {
        if PATH_KEYS.contains(&key.as_str()) || key.as_str() == "permission" {
            continue;
        }
        // View keys (offset, limit, view_range, start_line, end_line, ...):
        // numbers and true/false only choose what is shown.
        let shown_only = matches!(
            value,
            wefton_foundation::core_error::JsonValue::Bool(_)
                | wefton_foundation::core_error::JsonValue::Number(_)
        );
        let search_pattern = kind == "search"
            && SEARCH_PATTERN_KEYS.contains(&key.as_str())
            && matches!(value, wefton_foundation::core_error::JsonValue::String(_));
        if !(shown_only || search_pattern) {
            return false;
        }
    }
    if path_titled
        && !["filepath", "parentDir"].iter().any(|key| {
            matches!(
                raw_input.get(*key),
                Some(wefton_foundation::core_error::JsonValue::String(value))
                if !value.is_empty()
            )
        })
    {
        return false;
    }
    let mut candidates: Vec<String> = Vec::new();
    if path_titled {
        candidates.push(title.to_string());
    }
    if let Some(locations) = tool_call.get("locations") {
        let items = match locations {
            wefton_foundation::core_error::JsonValue::Array(items) => items,
            _ => return false,
        };
        for location in items {
            match as_object(location).and_then(|entry| entry.get("path")) {
                Some(wefton_foundation::core_error::JsonValue::String(path)) => {
                    candidates.push(path.clone());
                }
                _ => return false,
            }
        }
    }
    for key in PATH_KEYS {
        match raw_input.get(key) {
            None => {}
            Some(wefton_foundation::core_error::JsonValue::String(value)) => {
                candidates.push(value.clone());
            }
            Some(wefton_foundation::core_error::JsonValue::Array(items)) => {
                let mut paths: Vec<String> = Vec::new();
                for item in items {
                    match item {
                        wefton_foundation::core_error::JsonValue::String(value) => {
                            paths.push(value.clone());
                        }
                        _ => return false,
                    }
                }
                candidates.append(&mut paths);
            }
            Some(_) => return false,
        }
    }
    if candidates.is_empty() {
        return false;
    }
    let roots: Vec<String> = read_roots
        .iter()
        .map(|root| read_root_text(root).to_string())
        .collect();
    candidates.iter().all(|candidate| {
        if candidate.contains('%') || candidate.contains('\0') {
            return false;
        }
        match normalised_candidate(candidate) {
            Some(path) => under_root(&path, &roots),
            None => false,
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionMode {
    Gated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionGate {
    pub allow_all_permissions: bool,
    pub write: bool,
    pub permission_mode: Option<crate::acp_permission::PermissionMode>,
}

pub fn gated_allow(gate: &crate::acp_permission::PermissionGate) -> bool {
    gate.allow_all_permissions
        || (gate.write
            && gate.permission_mode == Some(crate::acp_permission::PermissionMode::Gated))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionAnswer {
    Selected { option_id: String },
    Cancelled,
}

pub fn permission_answer(
    params: &wefton_foundation::core_error::JsonValue,
    allowed: bool,
    read_roots: &[crate::acp_permission::ReadRoot],
) -> crate::acp_permission::PermissionAnswer {
    select_option(
        params,
        allowed || read_permission_allowed(params, read_roots),
    )
}

fn select_option(
    params: &wefton_foundation::core_error::JsonValue,
    allow: bool,
) -> PermissionAnswer {
    let options: &[wefton_foundation::core_error::JsonValue] = as_object(params)
        .and_then(|top| top.get("options"))
        .and_then(|options| match options {
            wefton_foundation::core_error::JsonValue::Array(items) => Some(items.as_slice()),
            _ => None,
        })
        .unwrap_or(&[]);
    let wanted: [&str; 2] = if allow {
        ["allow_once", "allow_always"]
    } else {
        ["reject_once", "reject_always"]
    };
    for kind in wanted {
        let selected = options.iter().find_map(|option| {
            let entry = as_object(option)?;
            if field_text(entry, "kind") != kind {
                return None;
            }
            match entry.get("optionId") {
                Some(wefton_foundation::core_error::JsonValue::String(id)) if !id.is_empty() => {
                    Some(id.clone())
                }
                _ => None,
            }
        });
        if let Some(option_id) = selected {
            return crate::acp_permission::PermissionAnswer::Selected { option_id };
        }
    }
    crate::acp_permission::PermissionAnswer::Cancelled
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectionReason {
    DeniedKind,
    OutsideReadRoots,
    WriteDisabled,
    UnparseableRequest,
    NoMatchingOption,
    UnknownSession,
}

/// Classify protocol failures before policy denials. A known request
/// with no suitable allow option must also produce an audit record.
pub fn permission_decision(
    params: &wefton_foundation::core_error::JsonValue,
    session_known: bool,
    allowed: bool,
    roots: &[ReadRoot],
) -> (PermissionAnswer, Option<RejectionReason>) {
    let cancel = |reason| (PermissionAnswer::Cancelled, Some(reason));
    if !session_known {
        return cancel(RejectionReason::UnknownSession);
    }
    let Some(top) =
        as_object(params).filter(|top| top.get("toolCall").and_then(as_object).is_some())
    else {
        return cancel(RejectionReason::UnparseableRequest);
    };
    let allow = allowed || read_permission_allowed(params, roots);
    let answer = select_option(params, allow);
    if answer == PermissionAnswer::Cancelled
        && (allow
            || !matches!(top.get("options"), Some(wefton_foundation::core_error::JsonValue::Array(items)) if !items.is_empty()))
    {
        return cancel(RejectionReason::NoMatchingOption);
    }
    (answer, None)
}

/// Inside a verified Linux bubblewrap launch the sandbox is the wall.
/// Every permission request is answered with allow_once; allow_always
/// is never chosen. Protocol failures still cancel.
pub fn sandbox_permission_decision(
    params: &wefton_foundation::core_error::JsonValue,
    session_known: bool,
) -> (PermissionAnswer, Option<RejectionReason>) {
    let cancel = |reason| (PermissionAnswer::Cancelled, Some(reason));
    if !session_known {
        return cancel(RejectionReason::UnknownSession);
    }
    if as_object(params)
        .filter(|top| top.get("toolCall").and_then(as_object).is_some())
        .is_none()
    {
        return cancel(RejectionReason::UnparseableRequest);
    }
    let answer = select_allow_once(params);
    if answer == PermissionAnswer::Cancelled {
        return cancel(RejectionReason::NoMatchingOption);
    }
    (answer, None)
}

fn select_allow_once(params: &wefton_foundation::core_error::JsonValue) -> PermissionAnswer {
    let options: &[wefton_foundation::core_error::JsonValue] = as_object(params)
        .and_then(|top| top.get("options"))
        .and_then(|options| match options {
            wefton_foundation::core_error::JsonValue::Array(items) => Some(items.as_slice()),
            _ => None,
        })
        .unwrap_or(&[]);
    let selected = options.iter().find_map(|option| {
        let entry = as_object(option)?;
        if field_text(entry, "kind") != "allow_once" {
            return None;
        }
        match entry.get("optionId") {
            Some(wefton_foundation::core_error::JsonValue::String(id)) if !id.is_empty() => {
                Some(id.clone())
            }
            _ => None,
        }
    });
    match selected {
        Some(option_id) => PermissionAnswer::Selected { option_id },
        None => PermissionAnswer::Cancelled,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRejection {
    pub runtime_id: String,
    pub kind: String,
    pub title: String,
    pub raw_input_keys: Vec<String>,
    pub reason: crate::acp_permission::RejectionReason,
}

pub fn report_title_chars() -> usize {
    120
}

pub fn permission_rejection(
    params: &wefton_foundation::core_error::JsonValue,
    allowed: bool,
    read_roots: &[crate::acp_permission::ReadRoot],
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Option<crate::acp_permission::PermissionRejection> {
    if allowed || read_permission_allowed(params, read_roots) {
        return None;
    }
    let empty: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> =
        std::collections::BTreeMap::new();
    let tool_call = as_object(params)
        .and_then(|top| top.get("toolCall"))
        .and_then(as_object)
        .unwrap_or(&empty);
    let raw_input = tool_call
        .get("rawInput")
        .and_then(as_object)
        .unwrap_or(&empty);
    let kind = field_text(tool_call, "kind");
    let title = field_text(tool_call, "title");
    let permission = field_text(raw_input, "permission");
    let (read_like, _) = is_read_like(kind, title, permission, raw_input);
    let reason = if DENIED_KINDS.contains(&kind) {
        crate::acp_permission::RejectionReason::DeniedKind
    } else if read_like {
        crate::acp_permission::RejectionReason::OutsideReadRoots
    } else {
        crate::acp_permission::RejectionReason::WriteDisabled
    };
    let reported = if reason == crate::acp_permission::RejectionReason::DeniedKind {
        title.split_whitespace().next().unwrap_or("")
    } else {
        title
    };
    let mut raw_input_keys: Vec<String> = raw_input
        .keys()
        .map(|key| wefton_foundation::redact::scrub_secrets(key, held))
        .collect();
    raw_input_keys.sort_by_key(|key| key.encode_utf16().collect::<Vec<_>>());
    // Vendor data, sanitized at the boundary: one line, control
    // characters out, at most 120 characters. It renders quoted and
    // never at the beginning of a line, so no line of it can be read
    // as a directive.
    use wefton_contracts::directive_lines::vendor_data_line;
    Some(crate::acp_permission::PermissionRejection {
        runtime_id: String::new(),
        kind: vendor_data_line(
            &wefton_foundation::redact::scrub_secrets(kind, held),
            report_title_chars(),
        ),
        title: vendor_data_line(
            &wefton_foundation::runtime_diag::bounded_diagnostic_head(
                reported,
                Some(report_title_chars()),
                held,
            ),
            report_title_chars(),
        ),
        raw_input_keys,
        reason,
    })
}

/// Refusals as fields of the turn's result: one sanitized
/// kind/title each. The leader text is rendered from these where it
/// is shown (see `turn_contract::refusals_notice_sentence`).
pub fn turn_refusals(
    refusals: &[crate::acp_permission::PermissionRejection],
) -> Vec<wefton_contracts::turn_contract::TurnRefusal> {
    refusals
        .iter()
        .map(|rejection| wefton_contracts::turn_contract::TurnRefusal {
            kind: rejection.kind.clone(),
            title: rejection.title.clone(),
            reason: format!("{:?}", rejection.reason),
        })
        .collect()
}

pub type RejectionObserver = Box<dyn Fn(crate::acp_permission::PermissionRejection) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecision {
    pub answer: crate::acp_permission::PermissionAnswer,
    pub rejection: Option<crate::acp_permission::PermissionRejection>,
}

pub fn approval_decision_bound_ms() -> u64 {
    300000
}

pub fn answer_permission(
    _policy: &dyn wefton_feature_ports::policy::PolicyService,
    _params: &wefton_foundation::core_error::JsonValue,
    _gate: &crate::acp_permission::PermissionGate,
    _read_roots: &[crate::acp_permission::ReadRoot],
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _deadline: &wefton_contracts::turn_contract::TurnDeadline,
) -> Result<crate::acp_permission::PermissionDecision, wefton_foundation::core_error::WeftonError> {
    Err(not_in_first_release("acp_approval_not_in_first_release"))
}

fn not_in_first_release(reason: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: [(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]
        .into_iter()
        .collect(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod permwords_stdio_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use wefton_contracts::platform_tree_records::TreeCloseMode;
    use wefton_contracts::proto_vocab::ContextPolicy;
    use wefton_contracts::turn_contract::{
        CloseRequest, TurnDeadline, TurnRequest, default_turn_timeouts,
    };
    use wefton_execution_ports::process::ProcessPort;
    use wefton_execution_ports::transport::{
        LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
    };
    use wefton_feature_ports::policy::{
        ApprovalDecision, GuardDecision, PolicyPreset, PolicyService,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_foundation::redact::held_value_registry;
    use wefton_process::tree_supervision::native_tree_supervisor;

    struct NoopPolicy;
    impl PolicyService for NoopPolicy {
        fn approval(&self, _: &str) -> Result<ApprovalDecision, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "unused".into(),
                details: BTreeMap::new(),
            })
        }
        fn guard(&self, _: &str) -> Result<GuardDecision, WeftonError> {
            self.approval("").map(|_| unreachable!())
        }
        fn presets(&self) -> Result<Vec<PolicyPreset>, WeftonError> {
            Ok(Vec::new())
        }
        fn call_policy(&self, _: &str) -> Result<PolicyPreset, WeftonError> {
            self.approval("").map(|_| unreachable!())
        }
        fn request_approval(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: &str,
            _: u64,
        ) -> Result<JsonValue, WeftonError> {
            self.approval("").map(|_| unreachable!())
        }
        fn list_approvals(&self, _: &str) -> Result<Vec<JsonValue>, WeftonError> {
            Ok(Vec::new())
        }
        fn decide_approval(&self, _: &str, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
            self.approval("").map(|_| unreachable!())
        }
        fn effective_project_limits(&self, _: &str) -> Result<JsonValue, WeftonError> {
            self.approval("").map(|_| unreachable!())
        }
    }

    fn bound() -> TurnDeadline {
        TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(10),
            cleanup_budget: Duration::from_secs(3),
        }
    }

    #[test]
    fn real_stdio_reader_permission_decisions_and_refusals() {
        let script = r#"
import json, sys
cases = json.loads(sys.argv[1])
session = "s-permwords"
pending = {}
answers = []
prompt_id = None
def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)
for line in sys.stdin:
    msg = json.loads(line)
    if "method" not in msg and "id" in msg:
        cid = msg["id"]
        if cid in pending:
            outcome = msg.get("result", {}).get("outcome", {})
            answers.append([pending.pop(cid), outcome.get("optionId", outcome.get("outcome"))])
            if not pending and prompt_id is not None:
                send(method="session/update", params={
                    "sessionId": session,
                    "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": json.dumps(answers)}},
                })
                send(id=prompt_id, result={"stopReason": "end_turn"})
                prompt_id = None
        continue
    m = msg["method"]
    if m == "initialize":
        send(id=msg["id"], result={"protocolVersion": 1, "agentCapabilities": {"loadSession": False}})
    elif m == "session/new":
        send(id=msg["id"], result={"sessionId": session})
    elif m == "session/prompt":
        prompt_id = msg["id"]
        for name, tc in cases:
            cid = f"perm-{name}"
            pending[cid] = name
            send(id=cid, method="session/request_permission", params={
                "sessionId": session,
                "toolCall": tc,
                "options": [
                    {"optionId": "allow_once", "kind": "allow_once"},
                    {"optionId": "reject_once", "kind": "reject_once"},
                ],
            })
"#;
        let cases = serde_json::json!([
            ["format_rs", {"kind": "read", "title": "Read format.rs", "rawInput": {"path": "/work/format.rs"}}],
            ["command_rs", {"kind": "read", "title": "Read command.rs", "rawInput": {"path": "/work/command.rs"}}],
            ["credit_md", {"kind": "read", "title": "Read credit.md", "rawInput": {"path": "/work/credit.md"}}],
            ["edit_rs", {"kind": "read", "title": "Read edit.rs", "rawInput": {"path": "/work/edit.rs"}}],
            ["no_kind_read", {"title": "Read format.rs", "rawInput": {"path": "/work/format.rs"}}],
            ["no_kind_empty", {"title": "", "rawInput": {"path": "/work/format.rs"}}],
            ["no_kind_zh", {"title": "讀取 format.rs", "rawInput": {"path": "/work/format.rs"}}],
            ["contradict_rm", {"kind": "read", "title": "rm -rf /work/a", "rawInput": {"path": "/work/a"}}],
            ["edit_kind", {"kind": "edit", "title": "Edit", "rawInput": {"path": "/work/a.rs"}}],
            ["offset_read", {"kind": "read", "title": "Read a", "rawInput": {"path": "/work/a", "offset": 10, "limit": 40}}],
            ["line_range_read", {"kind": "read", "title": "Read lines 10-40 of a", "rawInput": {"path": "/work/a", "start_line": 10, "end_line": 40, "preview": true}}],
            ["search_pattern", {"kind": "search", "title": "external_directory", "rawInput": {"path": "/work/src", "pattern": "*.rs"}}],
            ["unknown_text", {"kind": "read", "title": "Read a", "rawInput": {"path": "/work/a", "command": "x"}}],
            ["unknown_object", {"kind": "read", "title": "Read a", "rawInput": {"path": "/work/a", "options": {"a": 1}}}],
            ["git_commit", {"kind": "read", "title": "git commit", "rawInput": {"path": "/work/a"}}],
            ["pattern_not_search", {"kind": "read", "title": "Read a", "rawInput": {"path": "/work/a", "pattern": "x"}}],
            ["offset_text", {"kind": "read", "title": "Read a", "rawInput": {"path": "/work/a", "offset": "10"}}],
        ]);
        let rejections: Arc<Mutex<Vec<PermissionRejection>>> = Arc::default();
        let seen = rejections.clone();
        let config = crate::acp_driver::AcpSessionConfig {
            command: "/usr/bin/python3".into(),
            argv: vec!["-u".into(), "-c".into(), script.into(), cases.to_string()],
            cwd: std::env::temp_dir(),
            env_from: BTreeMap::new(),
            env_literals: BTreeMap::new(),
            model: None,
            model_via: crate::acp_driver::ModelVia::SetModel,
            write: false,
            permission_mode: Some(PermissionMode::Gated),
            resume_session_id: None,
            steer_via: None,
            steer_acceptance_ms: crate::acp_driver::steer_acceptance_window_ms(),
            read_roots: vec!["/work".into()],
            allow_all_permissions: false,
            mcp_servers: Vec::new(),
            usage_sources: Vec::new(),
            resume_supported: None,
        };
        let process = Arc::new(native_tree_supervisor(false))
            .with_launch_cancellation(
                "permwords-cancel",
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .unwrap();
        let transport = crate::acp_driver::open_acp_transport(
            process,
            BTreeMap::new(),
            Arc::new(NoopPolicy),
            Arc::new(held_value_registry()),
            config,
            Box::new(move |r| seen.lock().unwrap().push(r)),
        )
        .unwrap();
        let open = RuntimeOpenRequest {
            account_login_ref: None,
            retained_backend: None,
            prepared_windows_muse: None,
            scope: LaunchScope {
                project_id: "p".into(),
                agent_id: "a".into(),
                session_id: "s".into(),
                mode: RuntimeWriteAccess::Read,
            },
            runtime_id: "xai.grok".into(),
            mode: "acp".into(),
            plugin_version: "1".into(),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Read,
            cwd: std::env::temp_dir(),
            deadline: bound(),
            cancellation_ref: "permwords-cancel".into(),
            session_id: None,
            compact: false,
        };
        let sid = transport.open_runtime(&open).unwrap();
        let req = TurnRequest {
            project_id: "p".into(),
            agent_id: "a".into(),
            message_id: "m".into(),
            turn_id: "t".into(),
            runtime_session_id: sid.clone(),
            context_policy: ContextPolicy::Fresh,
            effort: None,
            text: "go".into(),
            prompt_member_ids: vec!["m".into()],
            timeouts: default_turn_timeouts(),
            deadline: bound(),
            cancellation_ref: "permwords-cancel".into(),
        };
        let turn_res = transport.send_turn(&req, &mut |_| {});
        let _ = transport.drain(&CloseRequest {
            runtime_session_id: sid,
            mode: TreeCloseMode::Cancel,
            deadline: bound(),
        });
        let chunks = turn_res.unwrap().reply.unwrap_or_default();
        let answers: Vec<(String, String)> = serde_json::from_str(&chunks).unwrap();
        let by_name: BTreeMap<_, _> = answers.into_iter().collect();
        let expected = [
            ("format_rs", "allow_once"),
            ("command_rs", "allow_once"),
            ("credit_md", "allow_once"),
            ("edit_rs", "allow_once"),
            ("no_kind_read", "allow_once"),
            ("no_kind_empty", "reject_once"),
            ("no_kind_zh", "reject_once"),
            ("contradict_rm", "reject_once"),
            ("edit_kind", "reject_once"),
            ("offset_read", "allow_once"),
            ("line_range_read", "allow_once"),
            ("search_pattern", "allow_once"),
            ("unknown_text", "reject_once"),
            ("unknown_object", "reject_once"),
            ("git_commit", "reject_once"),
            ("pattern_not_search", "reject_once"),
            ("offset_text", "reject_once"),
        ];
        for (name, want) in expected {
            assert_eq!(
                by_name.get(name).map(String::as_str),
                Some(want),
                "case {name}: got {by_name:?}"
            );
        }
        let recs = rejections.lock().unwrap();
        let titles: Vec<_> = recs
            .iter()
            .map(|r| (r.reason.clone(), r.kind.as_str(), r.title.as_str()))
            .collect();
        assert_eq!(recs.len(), 9, "unexpected rejections: {titles:?}");
        assert!(
            titles.iter().any(
                |(reason, kind, title)| *reason == RejectionReason::WriteDisabled
                    && *kind == "read"
                    && *title == "git commit"
            ),
            "{titles:?}"
        );
        for key in ["command", "options", "pattern", "offset"] {
            assert!(
                recs.iter()
                    .any(|r| r.raw_input_keys.iter().any(|k| k == key)),
                "{key} named in {titles:?}",
            );
        }
        assert!(
            titles.iter().any(
                |(reason, kind, title)| *reason == RejectionReason::WriteDisabled
                    && kind.is_empty()
                    && title.is_empty()
            ),
            "{titles:?}"
        );
        assert!(
            titles.iter().any(
                |(reason, kind, title)| *reason == RejectionReason::WriteDisabled
                    && kind.is_empty()
                    && *title == "讀取 format.rs"
            ),
            "{titles:?}"
        );
        assert!(
            titles.iter().any(
                |(reason, kind, title)| *reason == RejectionReason::WriteDisabled
                    && *kind == "read"
                    && *title == "rm -rf /work/a"
            ),
            "{titles:?}"
        );
        assert!(
            titles.iter().any(
                |(reason, kind, title)| *reason == RejectionReason::DeniedKind
                    && *kind == "edit"
                    && *title == "Edit"
            ),
            "{titles:?}"
        );
    }
}

use wefton_contracts::proto_vocab::{MessagePriority, MessageType};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::core_path_key::path_key;

pub fn same_path(a: &str, b: &str, platform: &str) -> bool {
    worktree_key(a, platform) == worktree_key(b, platform)
}

pub fn worktree_key(path: &str, platform: &str) -> wefton_foundation::core_path_key::PathKey {
    path_key(&resolve(path, platform), platform)
}

pub fn message_fingerprint(message: &wefton_contracts::proto_envelope::Envelope) -> String {
    let mut fields = std::collections::BTreeMap::new();
    let text = |s: &str| JsonValue::String(s.to_string());
    fields.insert("from".to_string(), text(&message.from));
    fields.insert("to".to_string(), text(&message.to));
    fields.insert("type".to_string(), text(type_wire(&message.message_type)));
    fields.insert("body".to_string(), JsonValue::Object(message.body.clone()));
    fields.insert(
        "priority".to_string(),
        text(priority_wire(&message.priority)),
    );
    let required = JsonValue::Bool(message.response_required);
    fields.insert("responseRequired".to_string(), required);
    let task = message.task_id.as_deref().map_or(JsonValue::Null, text);
    fields.insert("taskId".to_string(), task);
    let mut out = String::new();
    canonical_json(&mut out, &JsonValue::Object(fields));
    out
}

fn resolve(path: &str, platform: &str) -> String {
    let win = platform == "win32";
    let sep = if win { '\\' } else { '/' };
    let is_sep = |c: char| c == '/' || (win && c == '\\');
    let mut rest = path;
    let mut root = String::new();
    let lead = path.chars().take_while(|c| is_sep(*c)).count();
    let bytes = path.as_bytes();
    if win && lead == 2 {
        let parts: Vec<&str> = path[2..].splitn(3, is_sep).collect();
        if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
            root = format!("\\\\{}\\{}\\", parts[0], parts[1]);
            rest = parts.get(2).copied().unwrap_or("");
        }
    } else if win && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        root = format!("{}\\", &path[..2]);
        rest = &path[2..];
    }
    if root.is_empty() && lead > 0 {
        root.push(sep);
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split(is_sep) {
        match segment {
            "" | "." => {}
            ".." if segments.last().is_some_and(|s| *s != "..") => {
                segments.pop();
            }
            ".." if !root.is_empty() => {}
            s => segments.push(s),
        }
    }
    let joined = segments.join(&sep.to_string());
    if root.is_empty() && joined.is_empty() {
        return ".".to_string();
    }
    root + &joined
}

fn type_wire(t: &MessageType) -> &'static str {
    match t {
        MessageType::Info => "INFO",
        MessageType::Question => "QUESTION",
        MessageType::Answer => "ANSWER",
        MessageType::TaskAssign => "TASK_ASSIGN",
        MessageType::TaskResult => "TASK_RESULT",
        MessageType::ReviewRequest => "REVIEW_REQUEST",
        MessageType::ReviewResult => "REVIEW_RESULT",
        MessageType::Blocker => "BLOCKER",
        MessageType::ApprovalRequest => "APPROVAL_REQUEST",
        MessageType::Cancel => "CANCEL",
        MessageType::Heartbeat => "HEARTBEAT",
        MessageType::Handoff => "HANDOFF",
    }
}

fn priority_wire(p: &MessagePriority) -> &'static str {
    match p {
        MessagePriority::Low => "low",
        MessagePriority::Normal => "normal",
        MessagePriority::High => "high",
        MessagePriority::Urgent => "urgent",
    }
}

fn canonical_json(out: &mut String, value: &JsonValue) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Number(JsonNumber::Signed(n)) => out.push_str(&js_number(*n as f64)),
        JsonValue::Number(JsonNumber::Unsigned(n)) => out.push_str(&js_number(*n as f64)),
        JsonValue::Number(JsonNumber::Float(f)) => out.push_str(&js_number(*f)),
        JsonValue::String(s) => crate::artifact_fp::json_string(out, s),
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                out.push_str(if i == 0 { "" } else { "," });
                canonical_json(out, item);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                out.push_str(if i == 0 { "" } else { "," });
                crate::artifact_fp::json_string(out, key);
                out.push(':');
                canonical_json(out, &map[*key]);
            }
            out.push('}');
        }
    }
}

fn js_number(f: f64) -> String {
    if !f.is_finite() {
        return "null".to_string();
    }
    if f == 0.0 {
        return "0".to_string();
    }
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let k = digits.len() as i32;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let tail = if k > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        format!(
            "{}{tail}e{}{}",
            &digits[..1],
            if n > 0 { "+" } else { "-" },
            (n - 1).abs()
        )
    };
    if f < 0.0 { format!("-{body}") } else { body }
}

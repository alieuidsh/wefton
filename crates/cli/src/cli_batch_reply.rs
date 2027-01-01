//! Substitution works on one whole argument and one scalar JSON field.
//! Neither the value nor the command that produced it is parsed as shell text.
use super::*;
use serde_json::Value;
use std::io::Write;
use wefton_feature_ports::commands::catalog;

fn reference(arg: &str) -> Option<(usize, &str)> {
    let (n, field) = arg.strip_prefix('@')?.split_once('.')?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((n.parse().unwrap_or(0), field))
}

fn route(cmd: &[String]) -> Option<&'static catalog::RouteSpec> {
    catalog::group(&cmd[0])?.routes.iter().find(|spec| {
        spec.route
            .split_whitespace()
            .enumerate()
            .all(|(i, word)| cmd.get(i).is_some_and(|arg| arg == word))
    })
}

pub(super) fn check_references(
    op: &BatchOperation,
    request: &BatchRequest,
) -> Result<(), WeftonError> {
    for (i, arg) in op.cmd.iter().enumerate() {
        let Some((line, field)) = reference(arg) else {
            continue;
        };
        let invalid = || {
            refusal(
                "batch_bad_reference",
                format!(
                    "batch line {} needs a scalar field of an earlier command, e.g. @1.taskId, nothing was run / 批次第 {} 行必須引用較早指令的單一欄位，未執行任何操作",
                    op.line, op.line
                ),
            )
        };
        let source = request
            .ops
            .iter()
            .take_while(|p| p.line < op.line)
            .find(|p| p.line == line)
            .ok_or_else(invalid)?;
        if i == 0
            || field.is_empty()
            || field.len() > 128
            || !field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || matches!(
                op.cmd[i - 1].as_str(),
                "--actor" | "--from" | "--data-dir" | "--operation" | "--request-id"
            )
            || (i == 1 && op.cmd[0] == "setup")
        {
            return Err(invalid());
        }
        // Fixed shapes can be checked now. Other commands vary with state,
        // platform and options, so check the actual reply before dispatch.
        let known = match (
            source.cmd[0].as_str(),
            source.cmd.get(1).map(String::as_str),
        ) {
            ("task", Some("create")) => matches!(
                field,
                "taskId" | "created" | "briefSha256" | "tier" | "review"
            ),
            ("version" | "-v" | "--version", _) => {
                matches!(field, "version" | "note" | "listSequence")
            }
            _ => true,
        };
        if !known
            || source
                .cmd
                .iter()
                .any(|a| matches!(a.as_str(), "--example" | "-h" | "--help"))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}

fn is_id(key: &str, value: &Value) -> bool {
    (key == "id" || key.ends_with("Id") || key.ends_with("_id"))
        && key.len() <= 64
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && value.as_str().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        })
}

#[derive(Default)]
pub(super) struct Reply {
    pub output: Value,
    pub message: Option<String>,
    pub next: Option<String>,
}

impl Reply {
    // Only carry the identifiers and scalar dependencies across a crash.
    // No transcripts, file listings or task bodies in the journal.
    pub fn saved(&self, line: usize, request: &BatchRequest) -> Value {
        let mut saved = json!({});
        if let Some(fields) = self.output.as_object() {
            for (key, value) in fields.iter().filter(|(k, v)| is_id(k, v)).take(8) {
                saved[key] = value.clone();
            }
            for arg in request.ops.iter().flat_map(|op| &op.cmd) {
                if let Some((n, key)) = reference(arg)
                    && n == line
                    && let Some(value) = fields.get(key)
                    && scalar(value).is_some_and(|s| s.len() <= MAX_ARG_BYTES)
                {
                    saved[key] = value.clone();
                }
            }
        }
        saved
    }

    pub fn hint(&mut self, op: &BatchOperation) {
        if self.next.is_none() {
            let path = route(&op.cmd).map_or("batch", |spec| spec.route);
            let words: Vec<&str> = path.split(' ').chain(["--help"]).collect();
            self.next =
                Some(wefton_foundation::next_command::PrintedCommand::wefton(&words).to_string());
        }
    }

    pub fn summary(&self, row: &BatchOperationResult) -> String {
        let mut status = match row.exit {
            None => "skipped".to_owned(),
            Some(0) if row.expected == 0 => "ok".to_owned(),
            Some(n) if !failed(row) => format!("ok (expected exit={n})"),
            Some(n) => {
                let why = row.reason.as_deref().unwrap_or("unexpected_exit");
                let detail = self.message.as_deref().unwrap_or_default();
                let next = self.next.as_deref().unwrap_or("wefton batch --help");
                format!("error exit={n} {why} {detail} → {next}")
            }
        };
        if row.replayed {
            status.push_str(" (replayed)");
        }
        if let Some(fields) = self.output.as_object() {
            for (key, value) in fields.iter().filter(|(k, v)| is_id(k, v)).take(8) {
                status.push_str(&format!(" {key}={}", value.as_str().unwrap_or_default()));
            }
        }
        format!("{} {}", row.line, status.replace(['\r', '\n'], " "))
    }
}

pub(super) fn resolve(
    op: &BatchOperation,
    rows: &[BatchOperationResult],
    replies: &[Reply],
    want_json: bool,
) -> Result<BatchOperation, String> {
    let mut command = op.clone();
    for arg in &mut command.cmd {
        if let Some((line, field)) = reference(arg) {
            let value = rows
                .iter()
                .position(|row| row.line == line && row.exit == Some(0))
                .and_then(|i| replies[i].output.get(field))
                .and_then(scalar)
                .filter(|s| s.len() <= MAX_ARG_BYTES && !s.contains('\0') && !s.starts_with('-'));
            *arg = value.ok_or_else(|| format!("missing or unsafe value for @{line}.{field}"))?;
        }
    }
    // Use the command's own JSON mode where offered. Some routes use
    // --json to read a payload from stdin and must never be switched here.
    let cmd = &mut command.cmd;
    if want_json
        && !cmd
            .iter()
            .any(|s| matches!(s.as_str(), "--json" | "--human" | "--"))
        && (matches!(cmd[0].as_str(), "version" | "--version" | "-v")
            || route(cmd).is_some_and(|spec| {
                !matches!(spec.route, "task precheck" | "review integrate")
                    && spec.flags.iter().any(|flag| flag.name == "json")
            }))
    {
        cmd.push("--json".to_owned());
    }
    Ok(command)
}

#[derive(Default)]
pub(super) struct Capture(Vec<u8>);

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let room = (MAX_BYTES + 1).saturating_sub(self.0.len());
        self.0.extend_from_slice(&bytes[..room.min(bytes.len())]);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Capture {
    pub fn read(self, registry: &dyn CommandRegistry) -> Value {
        if self.0.len() > MAX_BYTES {
            return json!("[reply exceeds 256 KiB]");
        }
        let text = registry
            .sanitized_output(String::from_utf8_lossy(&self.0).trim_end())
            .text;
        if text.is_empty() {
            return Value::Null;
        }
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }
}

pub(super) fn short(registry: &dyn CommandRegistry, s: &str) -> String {
    registry
        .sanitized_output(s)
        .text
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(240)
        .collect()
}

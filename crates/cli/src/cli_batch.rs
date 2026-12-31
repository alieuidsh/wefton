//! Command and JSON Lines batches. Validate the entire input before entering any handler.
use crate::cli_output::{ExitCode, exit_code};
use serde::Deserialize;
use serde_json::json;
use std::{cell::Cell, path::Path};
use wefton_feature_ports::commands::{
    BatchCode, BatchExpectation, BatchOperation, BatchOperationResult, BatchRequest,
    CommandRegistry, GlobalContext,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::FilesystemBoundary;

#[path = "cli_batch_input.rs"]
mod input;
#[path = "cli_batch_reply.rs"]
mod reply;

const MAX_BYTES: usize = 256 * 1024;
const MAX_OPS: usize = 100;
const MAX_ARGS: usize = 64;
const MAX_ARG_BYTES: usize = 8192;

fn refusal(reason: &str, message: impl Into<String>) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn malformed(n: usize) -> WeftonError {
    refusal(
        "batch_line_malformed",
        format!(
            "batch line {n} needs one command or JSON operation (no shell operators or expansions), nothing was run / 批次檔第 {n} 行需要單一指令或 JSON 操作，未執行任何操作"
        ),
    )
}

fn too_large(limit: &str) -> WeftonError {
    refusal(
        "batch_too_large",
        format!("batch exceeds {limit}, nothing was run / 批次檔超過限制 {limit}，未執行任何操作"),
    )
}

fn file_error() -> WeftonError {
    refusal(
        "batch_file_not_regular",
        "batch file must be a readable regular file / 批次檔必須是可讀取的一般檔案",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    cmd: Vec<String>,
    #[serde(default, deserialize_with = "expect_exit")]
    expect: i32,
}

// Struct deserialization also accepts positional arrays. Require exactly
// one named exit field here, including when a key is repeated.
fn expect_exit<'de, D: serde::Deserializer<'de>>(input: D) -> Result<i32, D::Error> {
    struct Expect;
    impl<'de> serde::de::Visitor<'de> for Expect {
        type Value = i32;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an exit expectation")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut fields: M) -> Result<i32, M::Error> {
            use serde::de::Error;
            let Some((key, exit)) = fields.next_entry::<String, i32>()? else {
                return Err(M::Error::missing_field("exit"));
            };
            if key != "exit" || fields.next_key::<String>()?.is_some() {
                return Err(M::Error::custom("expected only exit"));
            }
            Ok(exit)
        }
    }
    input.deserialize_map(Expect)
}

pub fn parse_batch_file(
    file: &Path,
    best_effort: bool,
    files: &dyn FilesystemBoundary,
) -> Result<BatchRequest, WeftonError> {
    let bytes = files
        .read_bounded(file, MAX_BYTES + 1)
        .map_err(|_| file_error())?;
    parse_input(&bytes, best_effort)
}

/// Read a bounded command list, also used by the sandbox browser.
pub fn parse_batch_stdin(best_effort: bool) -> Result<BatchRequest, WeftonError> {
    parse_input(&input::stdin()?, best_effort)
}

type Prefix = (Vec<BatchOperation>, Option<usize>);

/// Validate just the desktop steps to run, returning the first deferred line.
pub fn desktop_steps(limit: usize) -> Result<Prefix, WeftonError> {
    parse_ops(&input::stdin()?, limit)
}

fn parse_ops(bytes: &[u8], limit: usize) -> Result<Prefix, WeftonError> {
    if bytes.len() > MAX_BYTES {
        return Err(too_large("256 KiB"));
    }
    let encoding = |offset| {
        let n = bytes[..offset].iter().filter(|&&b| b == b'\n').count() + 1;
        refusal(
            "batch_file_encoding",
            format!(
                "batch file must be UTF-8 without a byte-order mark (line {n}) / 批次檔必須是不含位元組順序標記的 UTF-8（第 {n} 行）"
            ),
        )
    };
    let text = std::str::from_utf8(bytes).map_err(|e| encoding(e.valid_up_to()))?;
    if text.starts_with('\u{feff}') || text.contains('\0') {
        return Err(encoding(text.find('\0').unwrap_or(0)));
    }
    let mut ops = Vec::new();
    for (index, row) in text.split('\n').enumerate() {
        if row.trim().is_empty() || row.trim_start().starts_with('#') {
            continue;
        }
        let line = index + 1;
        if ops.len() == limit {
            return Ok((ops, Some(line)));
        }
        if ops.len() == MAX_OPS {
            return Err(too_large("100 operations / 100 個操作"));
        }
        let op: Operation = if row.trim_start().starts_with('{') {
            serde_json::from_str(row).map_err(|_| malformed(line))?
        } else if row.trim_start().starts_with('[') {
            return Err(malformed(line));
        } else {
            Operation {
                cmd: input::words(row, line)?,
                expect: 0,
            }
        };
        let operation = BatchOperation {
            line,
            cmd: op.cmd,
            expect: BatchExpectation { exit: op.expect },
        };
        check_bounds(&operation)?;
        ops.push(operation);
    }
    if ops.is_empty() {
        return Err(empty());
    }
    Ok((ops, None))
}

fn parse_input(bytes: &[u8], best_effort: bool) -> Result<BatchRequest, WeftonError> {
    let (ops, _) = parse_ops(bytes, usize::MAX)?;
    Ok(BatchRequest {
        ops,
        best_effort,
        sha256: wefton_foundation::sha256_hex(bytes),
    })
}

fn empty() -> WeftonError {
    refusal(
        "batch_file_empty",
        "batch file has no operations / 批次檔沒有任何操作",
    )
}

fn check_bounds(op: &BatchOperation) -> Result<(), WeftonError> {
    if op.cmd.len() > MAX_ARGS {
        return Err(too_large("64 arguments / 64 個引數"));
    }
    if op.cmd.iter().any(|v| v.len() > MAX_ARG_BYTES) {
        return Err(too_large("8 KiB per argument / 每個引數 8 KiB"));
    }
    if op.cmd.first().is_none_or(|v| v.trim().is_empty())
        || op.cmd.iter().any(|v| v.contains('\0'))
        || !(0..=2).contains(&op.expect.exit)
    {
        return Err(malformed(op.line));
    }
    Ok(())
}

fn nested(n: usize) -> WeftonError {
    refusal(
        "batch_nested",
        format!(
            "batch line {n} runs a batch inside a batch, nothing was run / 批次檔第 {n} 行在批次中再執行批次，未執行任何操作"
        ),
    )
}

fn option<'a>(cmd: &'a [String], name: &'a str) -> impl Iterator<Item = &'a str> {
    cmd.iter().enumerate().filter_map(move |(i, arg)| {
        if arg == name {
            Some(cmd.get(i + 1).map_or("", String::as_str))
        } else {
            arg.strip_prefix(name)?.strip_prefix('=')
        }
    })
}

fn validate(
    request: &BatchRequest,
    registry: &dyn CommandRegistry,
    context: &GlobalContext,
) -> Result<(), WeftonError> {
    if request.ops.is_empty() {
        return Err(empty());
    }
    if request.ops.len() > MAX_OPS {
        return Err(too_large("100 operations / 100 個操作"));
    }
    let specs = registry.commands();
    let binding = crate::caller::binding();
    let mut saw_browser = false;
    for op in &request.ops {
        check_bounds(op)?;
        let n = op.line;
        let cmd = &op.cmd;
        let word = match cmd[0].as_str() {
            "-v" | "--version" => "version",
            word => word,
        };
        let sub = cmd.get(1).map_or("", String::as_str);
        if word == "batch" || (word == "browser" && sub == "batch") {
            return Err(nested(n));
        }
        if word == "browser" {
            // A standalone action takes a new snapshot and renumbers the
            // page. Only the browser batch keeps the same nodes throughout.
            if saw_browser && sub == "act" {
                return Err(refusal(
                    "batch_browser_reference",
                    format!(
                        "batch line {n}: use wefton browser batch - to keep page references, nothing was run / 批次第 {n} 行：請用 wefton browser batch - 保留網頁參照，未執行任何操作"
                    ),
                ));
            }
            saw_browser = true;
        }
        reply::check_references(op, request)?;
        // A normal Linux setup includes sign-in. Fetch and standalone
        // operations have separate paths before that flow.
        let setup_sign_in = word == "setup"
            && (cmd.iter().any(|s| s.starts_with("--login-"))
                || option(cmd, "--operation").any(|name| {
                    matches!(
                        name,
                        "login-terminal"
                            | "login-prepare"
                            | "login-start"
                            | "login-answer"
                            | "api-paste"
                    )
                })
                || (context.platform == "linux"
                    && sub != "fetch"
                    && option(cmd, "--operation").next().is_none()));
        if matches!(
            (word, sub),
            ("mcp" | "uninstall" | "update" | "sign-in" | "signin", _)
                | ("runner", "run" | "watchdog")
                | ("session", "run")
                | ("login", "codex")
        ) || setup_sign_in
        {
            return Err(refusal(
                "batch_command_not_batchable",
                format!(
                    "batch line {n}: {word} cannot run inside a batch, nothing was run / 批次檔第 {n} 行：{word} 不能在批次中執行，未執行任何操作"
                ),
            ));
        }
        let spec = specs
            .iter()
            .find(|s| s.group.split_whitespace().next() == Some(word));
        let mut unknown = word;
        let known = spec.is_some_and(|s| {
            if !sub.is_empty() {
                unknown = sub;
            }
            if let Some(group) = wefton_feature_ports::commands::catalog::group(word) {
                // Nested verbs such as project memory add must be resolved
                // before any earlier operation can have a side effect.
                return group.routes.iter().any(|route| {
                    route
                        .route
                        .split_whitespace()
                        .enumerate()
                        .skip(1)
                        .all(|(i, expected)| {
                            let actual = cmd.get(i).map_or("", String::as_str);
                            if i > 1 && !actual.is_empty() {
                                unknown = actual;
                            }
                            actual == expected
                        })
                });
            }
            s.subcommands.is_empty() || s.subcommands.iter().any(|x| x == sub)
        });
        if !known {
            let display = registry.sanitized_output(&format!("{unknown:?}")).text;
            return Err(refusal(
                "batch_unknown_command",
                format!(
                    "batch line {n} names unknown command {display}, nothing was run / 批次檔第 {n} 行指定了未知指令 {display}，未執行任何操作"
                ),
            ));
        }
        if option(cmd, "--data-dir")
            .any(|path| path.is_empty() || Path::new(path) != context.data_dir)
            || option(cmd, "--actor")
                .any(|actor| context.actor.as_ref().is_some_and(|caller| caller != actor))
            || crate::caller::admit(cmd, &binding).is_err()
        {
            return Err(refusal(
                "batch_op_context_mismatch",
                format!(
                    "batch line {n} changes the data directory or actor, nothing was run / 批次檔第 {n} 行指定了其他資料目錄或身分，未執行任何操作"
                ),
            ));
        }
    }
    Ok(())
}

thread_local! {static IN_BATCH: Cell<bool> = const {Cell::new(false)};}

pub fn in_batch() -> bool {
    IN_BATCH.with(Cell::get)
}
struct Depth;
impl Depth {
    fn enter() -> Result<Self, WeftonError> {
        if IN_BATCH.replace(true) {
            return Err(nested(1));
        }
        Ok(Self)
    }
}
impl Drop for Depth {
    fn drop(&mut self) {
        IN_BATCH.set(false);
    }
}

fn invoke(
    op: &BatchOperation,
    registry: &dyn CommandRegistry,
    context: &GlobalContext,
    reply: &mut reply::Reply,
) -> (i32, Option<BatchCode>, Option<String>) {
    let mut stdout = reply::Capture::default();
    let mut stderr = reply::Capture::default();
    let result =
        crate::cli_dispatch::dispatch(&op.cmd, registry, context, &mut stdout, &mut stderr);
    reply.output = stdout.read(registry);
    let diagnostic = stderr.read(registry);
    reply.message = diagnostic
        .as_str()
        .or_else(|| diagnostic["message"].as_str())
        .or_else(|| reply.output["message"].as_str())
        .map(|s| reply::short(registry, s));
    match result {
        Ok(ExitCode::UsageError) => (2, None, Some("usage_error".into())),
        Ok(ExitCode::NotBuilt) => (1, None, Some("not_built".into())),
        Ok(ExitCode::RefusedTerminal) => (1, None, Some("refused_terminal".into())),
        Ok(exit) => (exit_code(exit), None, None),
        Err(e) => {
            reply.message = Some(reply::short(registry, &e.message));
            if let Some(JsonValue::String(next)) = e.details.get("next") {
                reply.next = Some(reply::short(registry, next));
            }
            let reason = match e.details.get("reason") {
                Some(JsonValue::String(r))
                    if r.len() <= 128
                        && r.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) =>
                {
                    Some(registry.sanitized_output(r).text)
                }
                _ => None,
            };
            if reason.as_deref() == Some("leader_lease_expired") {
                wefton_foundation::eprintln_clean!("{}", e.message);
            }
            (1, Some(BatchCode::Service(e.code)), reason)
        }
    }
}

pub fn execute_batch(
    request: &BatchRequest,
    registry: &dyn CommandRegistry,
) -> Result<Vec<BatchOperationResult>, WeftonError> {
    let _depth = Depth::enter()?;
    let context = registry.global_context();
    validate(request, registry, &context)?;
    execute(request, registry, &context, None, false).map(|(rows, _)| rows)
}

fn execute(
    request: &BatchRequest,
    registry: &dyn CommandRegistry,
    context: &GlobalContext,
    mut journal: Option<&mut journal::Journal<'_>>,
    json: bool,
) -> Result<(Vec<BatchOperationResult>, Vec<reply::Reply>), WeftonError> {
    let mut results = Vec::new();
    let mut replies = Vec::new();
    let mut stop = false;
    for (index, op) in request.ops.iter().enumerate() {
        let mut row = BatchOperationResult {
            op: index,
            line: op.line,
            exit: None,
            expected: op.expect.exit,
            code: Some(BatchCode::Skipped),
            reason: None,
            replayed: false,
        };
        let mut reply = reply::Reply::default();
        if !stop {
            if let Some(journal) = journal.as_deref_mut() {
                journal.start(&mut row, &mut reply)?;
            }
            if !row.replayed {
                // A task can be created just before the output pipe closes.
                // Keep its ID for replay even when it ends a text batch.
                let structured = json
                    || index + 1 < request.ops.len()
                    || matches!(op.cmd.as_slice(), [group, verb, ..] if group == "task" && verb == "create");
                let (exit, code, reason) = match reply::resolve(op, &results, &replies, structured)
                {
                    Ok(command) => invoke(&command, registry, context, &mut reply),
                    Err(message) => {
                        reply.message = Some(message);
                        (1, None, Some("batch_reference_unavailable".into()))
                    }
                };
                row.exit = Some(exit);
                row.code = code;
                row.reason = reason;
            }
            if failed(&row) {
                reply.hint(op);
                stop = !request.best_effort;
            }
        }
        if let Some(journal) = journal.as_deref_mut() {
            journal.finish(&row, &op.cmd, &reply, request)?;
        }
        results.push(row);
        replies.push(reply);
    }
    Ok((results, replies))
}

pub fn batch_result_json(
    results: &[BatchOperationResult],
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<String, WeftonError> {
    if results.is_empty() {
        return Err(empty());
    }
    Ok(
        serde_json::Value::Array(results.iter().map(|r| result_json(r, held)).collect())
            .to_string(),
    )
}

fn result_json(
    r: &BatchOperationResult,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> serde_json::Value {
    json!({
        "op":r.op,"line":r.line,"exit":r.exit,"expected":r.expected,"skipped":r.exit.is_none(),
        "reason":r.reason.as_ref().map(|s|wefton_foundation::redact::scrub_secrets(s,held)), "replayed":r.replayed,
    })
}

fn failed(row: &BatchOperationResult) -> bool {
    // An expectation applies only to a command that actually ran.
    row.reason.as_deref() == Some("batch_reference_unavailable")
        || row.exit.is_some_and(|exit| exit != row.expected)
}

pub fn batch_exit(results: &[BatchOperationResult]) -> Result<ExitCode, WeftonError> {
    if results.is_empty() {
        return Err(empty());
    }
    Ok(if results.iter().any(failed) {
        ExitCode::RuntimeFailure
    } else {
        ExitCode::Success
    })
}

#[path = "cli_batch_journal.rs"]
mod journal;

/// Host implementations are supplied by the executable, like the other installed handlers.
#[derive(Clone, Copy, Debug)]
pub struct BatchPorts {
    pub boundary: fn(&Path) -> Result<Box<dyn FilesystemBoundary>, WeftonError>,
    pub audit: fn(&Path) -> Box<dyn wefton_state_ports::audit::AuditPort>,
}

fn usage() -> WeftonError {
    refusal(
        "batch_usage",
        "use batch - or batch --file <path> [--best-effort] [--request-id <id>] [--json] [--data-dir <dir>] / 請指定批次檔及有效的選項",
    )
}

fn check_id(id: &str) -> Result<(), WeftonError> {
    // Portable single file stem, including Windows device-name exclusions.
    let stem = id.split('.').next().unwrap_or("").to_ascii_uppercase();
    if id.len() > 128
        || stem.is_empty()
        || id.ends_with('.')
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
    {
        return Err(refusal(
            "batch_request_id_invalid",
            "invalid batch request id, use a portable file name / 批次請求編號無效，請使用跨平台檔名",
        ));
    }
    Ok(())
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    registry: &dyn CommandRegistry,
    ports: Option<BatchPorts>,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let _depth = Depth::enter()?;
    let (mut file, mut id, mut best, mut json) = (None, None, false, false);
    let mut stdin = false;
    let mut args = argv[1..].iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .filter(|s| !s.starts_with("--") && !s.is_empty())
                .ok_or_else(usage)
        };
        match arg.as_str() {
            "-" if !stdin && file.is_none() => stdin = true,
            "--file" if !stdin && file.is_none() => file = Some(Path::new(value()?)),
            "--request-id" if id.is_none() => id = Some(value()?.clone()),
            "--data-dir" => {
                value()?;
            }
            "--best-effort" if !best => best = true,
            "--json" if !json => json = true,
            s if s.starts_with("--data-dir=") => {}
            _ => return Err(usage()),
        }
    }
    if !stdin && file.is_none() {
        return Err(usage());
    }
    let id = match id {
        Some(id) => {
            check_id(&id)?;
            id
        }
        None => wefton_foundation::core_ids::opaque_id_text(&wefton_foundation::core_ids::new_id(
            "batch",
        )?)
        .to_owned(),
    };
    let ports = ports.ok_or_else(|| {
        refusal(
            "batch_host_ports_unavailable",
            "batch host services are unavailable / 批次主機服務無法使用",
        )
    })?;
    let request = if let Some(file) = file {
        let path = std::path::absolute(file).map_err(|_| file_error())?;
        let boundary =
            (ports.boundary)(path.parent().ok_or_else(file_error)?).map_err(|_| file_error())?;
        parse_batch_file(
            Path::new(path.file_name().ok_or_else(file_error)?),
            best,
            boundary.as_ref(),
        )?
    } else {
        parse_batch_stdin(best)?
    };
    validate(&request, registry, context)?;
    let mut journal = journal::Journal::begin(context, &id, &request, ports)?;
    let (results, replies) = execute(&request, registry, context, Some(&mut journal), json)?;
    let exit = batch_exit(&results)?;
    journal.end(&results, exit_code(exit.clone()))?;
    let output_error = |_| {
        refusal(
            "batch_output_io",
            "cannot write batch results / 無法寫入批次結果",
        )
    };
    if json {
        let rows = results
            .iter()
            .zip(&replies)
            .map(|(row, reply)| {
                let mut item = result_json(row, &wefton_foundation::redact::held_value_registry());
                item["output"] = reply.output.clone();
                item["message"] = json!(reply.message);
                item["next"] = json!(reply.next);
                item
            })
            .collect::<Vec<_>>();
        writeln!(
            out,
            "{}",
            json!({"id": id, "exit": exit_code(exit.clone()), "results": rows})
        )
        .map_err(output_error)?;
    } else {
        writeln!(out, "Batch / 批次 {id}").map_err(output_error)?;
        for (row, reply) in results.iter().zip(&replies) {
            writeln!(out, "{}", reply.summary(row)).map_err(output_error)?;
        }
        if let Some(last) = replies.last()
            && !last.output.is_null()
        {
            match &last.output {
                serde_json::Value::String(text) => writeln!(out, "{text}"),
                value => writeln!(out, "{value}"),
            }
            .map_err(output_error)?;
        }
    }
    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_host_ports_has_its_own_reason() {
        let context = GlobalContext {
            data_dir: Default::default(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let registry = crate::command_registry::command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        let args = ["batch", "--file", "ops", "--request-id", "test"].map(str::to_owned);
        let error = run(&args, &context, &registry, None, &mut Vec::new()).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("batch_host_ports_unavailable".into())
        );
    }
}

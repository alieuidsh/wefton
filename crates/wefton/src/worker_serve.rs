//! What the host runs for one admitted worker-channel request: the scope is the
//! one the channel server recorded when it opened the turn, never words a
//! caller supplied. The server runs this itself after its callback proved the
//! helper is the process it spawned; the helper only relays the bytes. Every
//! route runs here, including the ones whose caller identity the server
//! passes explicitly (`review integrate`); nothing about who the caller is
//! is ever read from this process's spawn environment.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};
use wefton_feature_ports::commands::GlobalContext;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::request_gate::Gate;

use crate::channel_permission::{self, Span};

/// The scope the channel server recorded for the turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerScope {
    pub root: String,
    pub project: String,
    pub agent: String,
    pub role: String,
    pub task: String,
    /// The key of the running turn, for what it decides.
    pub turn: String,
}

/// One audit line for a channel request the host does not serve. The
/// identity on the line is the seat the server recorded (agent, role,
/// project) — never what the caller claimed; the claim itself lands in
/// `data.claim` for forensics. Best-effort: a refusal stands whether
/// or not the line lands, and only a real data dir gets the line.
pub(crate) fn audit_channel_refusal(scope: &WorkerScope, command: &str, reason: &str, claim: &str) {
    audit_channel(scope, "channel.refused", command, reason, claim);
}

/// The same line for any `action` of the channel.
pub(crate) fn audit_channel(
    scope: &WorkerScope,
    action: &str,
    command: &str,
    reason: &str,
    claim: &str,
) {
    use wefton_foundation::core_error::JsonValue;
    let root = Path::new(&scope.root);
    if !root
        .join(wefton_foundation::data_folder::DATA_STORE_FILE)
        .is_file()
    {
        return;
    }
    // Best-effort like every write behind a gate: past the request's
    // end the refusal leaves nothing behind, not even this line, so
    // a caller told nothing changed stays right.
    if !wefton_foundation::request_gate::may_write() {
        return;
    }
    let claim: String = claim.chars().take(200).collect();
    let held = wefton_foundation::redact::held_value_registry();
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", scope.agent),
        action,
        &JsonValue::String(scope.project.clone()),
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("role", JsonValue::String(scope.role.clone())),
                ("command", JsonValue::String(command.to_owned())),
                ("reason", JsonValue::String(reason.to_owned())),
                ("claim", JsonValue::String(claim)),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        ),
        &held,
    );
    let Ok(event) = event else {
        return;
    };
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(2),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    use wefton_state_ports::audit::AuditPort as _;
    let _ = log.append(&event, &mut |_| {});
}

/// The identity words a channel request carries: every `--actor`,
/// `--from` and `--project` value, in order. The host pins the caller
/// from the seat instead; this only names the claim on the audit line.
pub(crate) fn claimed_identity(args: &[String]) -> String {
    let mut claims = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let word = args[index].as_str();
        if let Some(value) = word
            .strip_prefix("--actor=")
            .or_else(|| word.strip_prefix("--from="))
            .or_else(|| word.strip_prefix("--project="))
        {
            claims.push(value.to_owned());
            index += 1;
        } else if matches!(word, "--actor" | "--from" | "--project") {
            if let Some(value) = args.get(index + 1) {
                claims.push(value.clone());
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    claims.join(",")
}

/// The reason a handler refused with, for the audit line.
fn refusal_reason(error: &wefton_foundation::core_error::WeftonError) -> &str {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.as_str(),
        _ => "handler_refused",
    }
}

/// Starts every answer about a request's time: late, or still running.
pub const LATE_PREFIX: &[u8] = b"request_time: ";

/// What still runs in this process: since when, and the command that shows
/// its result.
static RUNNING: Mutex<BTreeMap<[String; 4], (SystemTime, String)>> = Mutex::new(BTreeMap::new());

/// Takes a running entry out when its work ends, however it ends.
struct Running([String; 4]);

impl Drop for Running {
    fn drop(&mut self) {
        running().remove(&self.0);
    }
}

fn running() -> MutexGuard<'static, BTreeMap<[String; 4], (SystemTime, String)>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves like [`serve_admitted_request_with_stdin`], but answers by `end`.
/// The work runs on its own thread. A short command ([`Span`]) is behind a
/// [`Gate`] and writes nothing after `end`; a long one runs to its normal end
/// and starts no second time while it runs.
pub fn serve_until(
    end: Instant,
    scope: &WorkerScope,
    args: &[String],
    stdin: Option<Vec<u8>>,
) -> (bool, Vec<u8>) {
    let command = channel_permission::command_of(args);
    let long = command.and_then(channel_permission::span_of) == Some(Span::Long);
    let mut words = args.to_vec();
    // A precheck's result is found again by its key, so it always has one.
    if command == Some("task precheck")
        && !words.iter().any(|word| word == "--key")
        && !recorded(stdin.as_deref(), "key").is_some_and(|key| !key.is_empty())
        && let Ok(id) = wefton_foundation::core_ids::new_id("precheck")
    {
        let key = wefton_foundation::core_ids::opaque_id_text(&id).to_owned();
        words.extend(["--key".to_owned(), key]);
    }
    let look = look_command(command, scope, &words);
    // Replay checks the original payload digest. Never copy the body into
    // the reply, which another caller can also get while the check runs.
    let json_precheck = command == Some("task precheck")
        && stdin
            .as_deref()
            .is_some_and(|body| !body.trim_ascii().is_empty());
    let look = if json_precheck {
        format!("`{look}` (send the same JSON on stdin / 請從標準輸入傳入相同的 JSON)")
    } else {
        format!("`{look}`")
    };
    let mut entry = None;
    // Asking for the status is how a caller looks, so it is never held back.
    let looking = command == Some("review integrate")
        && recorded(stdin.as_deref(), "op").as_deref() == Some("status");
    if long && !looking {
        let target = match command {
            Some("review integrate") => String::new(),
            Some("task precheck") if json_precheck => {
                recorded(stdin.as_deref(), "task").unwrap_or_default()
            }
            _ => words.get(2).cloned().unwrap_or_default(),
        };
        let key = [
            scope.root.clone(),
            scope.project.clone(),
            command.unwrap_or_default().to_owned(),
            target,
        ];
        let mut held = running();
        if let Some((since, look)) = held.get(&key) {
            return (false, running_answer(*since, look));
        }
        held.insert(key.clone(), (SystemTime::now(), look.clone()));
        entry = Some(Running(key));
    }
    let gate = (!long).then(|| Gate::until(end));
    let (worker, scope) = (gate.clone(), scope.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("worker-request-serve".into())
        .spawn(move || {
            let entry = entry;
            let serve = || serve_admitted_request_with_stdin(&scope, &words, stdin.as_deref());
            let answer = match &worker {
                Some(gate) => gate.run(serve),
                None => serve(),
            };
            drop(entry);
            let _ = tx.send(answer);
        });
    wait_for_answer(started.map(|_| rx), end, gate, command, &look)
}

fn wait_for_answer(
    started: std::io::Result<std::sync::mpsc::Receiver<(bool, Vec<u8>)>>,
    end: Instant,
    gate: Option<Gate>,
    command: Option<&str>,
    look: &str,
) -> (bool, Vec<u8>) {
    use std::sync::mpsc::RecvTimeoutError;
    let Ok(rx) = started else {
        return (
            false,
            time_answer(
                "the request could not be started, nothing was changed / 無法開始處理此請求，未變更任何資料",
            ),
        );
    };
    match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        Ok(answer) if !gate.as_ref().is_some_and(Gate::closed) => return answer,
        // The only sender died without answering. A write may already
        // have landed, but the worker is no longer serving the request.
        Err(RecvTimeoutError::Disconnected) => {
            let text = if gate.is_some_and(|gate| !gate.close()) {
                "the request ended without an answer, nothing was changed / 請求結束但未回覆，未變更任何資料"
            } else {
                "the request ended without an answer, check the result before retrying / 請求結束但未回覆，請先確認結果再重試"
            };
            return (false, time_answer(text));
        }
        Ok(_) | Err(RecvTimeoutError::Timeout) => {}
    }
    let text = match gate.map(|gate| gate.close()) {
        Some(false) => "out of time, nothing was changed / 超過時限，未變更任何資料".to_owned(),
        Some(true) => format!(
            "out of time, the result is not known; look with {look} / 超過時限，結果不明；請用 {look} 查看"
        ),
        None if command == Some("task precheck") => format!(
            "not known yet: the work goes on; run {look} again to see its result; it changes nothing on the task / 結果尚未可知：工作仍在進行；請再執行 {look} 取得結果；它不會變更任務的任何內容"
        ),
        None => format!(
            "not known yet: the work goes on; look with {look}; do not start it again / 結果尚未可知：工作仍在進行；請用 {look} 查看；不要重新啟動"
        ),
    };
    (false, time_answer(&text))
}

fn time_answer(text: &str) -> Vec<u8> {
    [LATE_PREFIX, text.as_bytes(), b"\n"].concat()
}

fn running_answer(since: SystemTime, look: &str) -> Vec<u8> {
    let day = since
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() % 86_400);
    let since = format!("{:02}:{:02}:{:02} UTC", day / 3600, day / 60 % 60, day % 60);
    time_answer(&format!(
        "already running since {since}, ask again in a minute: {look} / 自 {since} 起執行中，請一分鐘後再查：{look}"
    ))
}

/// A text field of the recorded input, when it is a JSON object.
fn recorded(stdin: Option<&[u8]>, field: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(stdin?).ok()?;
    value[field].as_str().map(str::to_owned)
}

/// The complete command that shows what became of this request.
fn look_command(command: Option<&str>, scope: &WorkerScope, words: &[String]) -> String {
    match command {
        Some("review integrate") => format!(
            "echo '{{\"v\":1,\"op\":\"status\"}}' | {right}",
            right =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "integrate",])
                    .flag("project", &scope.project)
                    .arg("--json"),
        ),
        Some("task report") => {
            // The id is positional, so flags may come first: parse like the
            // handler does instead of reading a fixed word.
            let task = crate::n01_commands::shared::Flags::parse_declared(
                words.get(2..).unwrap_or_default(),
                wefton_feature_ports::commands::flags::TASK_REPORT,
            )
            .ok()
            .and_then(|flags| flags.words.into_iter().next())
            .unwrap_or_default();
            wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                .arg(&task)
                .to_string()
        }
        Some("project memory add") => "wefton project memory list".to_owned(),
        _ => {
            let mut echo = wefton_foundation::next_command::PrintedCommand::wefton(&[]);
            for word in words {
                echo = echo.arg(word);
            }
            echo.to_string()
        }
    }
}

/// The routes that carry the caller's input or run its checks are served on
/// Linux only.
fn served_on(linux: bool, command: &str, has_input: bool) -> bool {
    linux || !(has_input || matches!(command, "review integrate" | "task precheck"))
}

/// An answer whose secrets are masked; none when that fails.
fn masked(ok: bool, bytes: &[u8]) -> (bool, Vec<u8>) {
    let mut out = Vec::new();
    let written = wefton_foundation::redact::RedactingWriter::new(&mut out)
        .write_all(bytes)
        .is_ok();
    (ok && written, out)
}

/// Runs `args` for `scope`: the same permission question and the same
/// handlers the host helper ran before it became a relay. Returns whether
/// the request ran and the bytes for the helper's stdout (a refusal answer
/// is bytes with `false`, like the helper's old exit code).
pub fn serve_admitted_request(scope: &WorkerScope, args: &[String]) -> (bool, Vec<u8>) {
    serve_admitted_request_with_stdin(scope, args, None)
}

/// The same with the recorded guest frame's input for the routes that
/// carry the caller's input (`review integrate`, `task precheck`). `None`
/// behaves as empty input, so the server never reads its own stdin for a
/// guest request.
pub fn serve_admitted_request_with_stdin(
    scope: &WorkerScope,
    args: &[String],
    stdin: Option<&[u8]>,
) -> (bool, Vec<u8>) {
    // Everything served here runs for the recorded agent, never for a
    // person: the person check reads this mark.
    let _channel = wefton_cli::person::ChannelGuard::enter();
    // Secrets inside the caller's free text are masked before any command
    // reads the words, so neither the store nor an answer keeps them.
    let scrubbed = wefton_foundation::redact::scrub_args(args);
    let args = scrubbed.as_slice();
    let mut out = Vec::new();
    let done = |ok: bool, out: Vec<u8>| {
        if !ok && out.is_empty() {
            (
                false,
                crate::worker_cli_wire::request_refusal(args).into_bytes(),
            )
        } else {
            (ok, out)
        }
    };
    if args.first().map(String::as_str) == Some("task")
        && !crate::worker_cli_wire::valid_request_with_optional_positional(args)
    {
        audit_channel_refusal(
            scope,
            channel_permission::command_of(args).unwrap_or("unknown"),
            "malformed_request",
            &claimed_identity(args),
        );
        return done(false, out);
    }
    // Retrieval names its command inside its body, and a refusal is an
    // answer with the reason, so the caller can report it.
    if args.first().map(String::as_str) == Some("retrieval") {
        let body = args.get(1).map(String::as_str).unwrap_or("");
        let value = match crate::agent_facade::parse_retrieval(body) {
            Err(envelope) => {
                audit_channel_refusal(scope, "retrieval", "retrieval_invalid", "");
                envelope
            }
            Ok(request) => {
                match channel_permission::permit(&scope.role, request.verb(), &scope.agent, args) {
                    Some(permit) => crate::agent_facade::host_retrieval_body(
                        Path::new(&scope.root),
                        &scope.project,
                        &scope.agent,
                        &scope.role,
                        &scope.task,
                        &request,
                        &permit,
                    ),
                    None => {
                        audit_channel_refusal(scope, request.verb(), "role_not_permitted", "");
                        crate::agent_facade::refused_retrieval(&scope.role, request.verb())
                    }
                }
            }
        };
        let Ok(bytes) = serde_json::to_vec(&value) else {
            return done(false, out);
        };
        return masked(true, &bytes);
    }
    let command = channel_permission::command_of(args).unwrap_or("unknown");
    let Ok(permit) = channel_permission::permit(&scope.role, command, &scope.agent, args).ok_or(())
    else {
        // A foreign `--actor`/`--from` claim, or a command this role
        // holds no row for: refused by the host, with an audit line on
        // the seat.
        let seat = format!("agent:{}", scope.agent);
        let (reason, claim) = match wefton_cli::caller::foreign_claim(args, &seat) {
            Some(claimed) => ("foreign_actor_claim", claimed.to_owned()),
            None => ("role_not_permitted", claimed_identity(args)),
        };
        audit_channel_refusal(scope, command, reason, &claim);
        return done(false, out);
    };
    if permit.command() == "agent-role" {
        let Ok(bytes) = serde_json::to_vec(&serde_json::json!({"role": scope.role})) else {
            return done(false, out);
        };
        return masked(true, &bytes);
    }
    if !served_on(cfg!(target_os = "linux"), permit.command(), stdin.is_some()) {
        audit_channel_refusal(scope, permit.command(), "platform_refused", "");
        return done(false, out);
    }
    if let Some((ok, answer)) = crate::turn_commands::serve(&permit, scope, args, stdin) {
        return masked(ok, answer.as_bytes());
    }
    let is_task = args.first().map(String::as_str) == Some("task");
    let is_integrate = permit.command() == "review integrate";
    #[cfg(target_os = "linux")]
    let is_precheck = permit.command() == "task precheck";
    let context = GlobalContext {
        data_dir: scope.root.clone().into(),
        data_source: "worker-cli".into(),
        actor: Some(format!("agent:{}", scope.agent)),
        project: Some(scope.project.clone()),
        json_output: is_task || is_integrate,
        platform: std::env::consts::OS.into(),
    };
    // Read-only library routes: the host handlers pin the scope to this
    // session's project plus global.
    if matches!(permit.command(), "docs-query" | "library-status") {
        let value = if permit.command() == "docs-query" {
            crate::docs_query_client::host_docs_query(
                args,
                Path::new(&scope.root),
                &scope.project,
                &permit,
            )
        } else {
            crate::docs_query_client::host_library_status(
                Path::new(&scope.root),
                &scope.project,
                &permit,
            )
        };
        let Ok(value) = value else {
            audit_channel_refusal(scope, permit.command(), "handler_refused", "");
            return done(false, out);
        };
        let Ok(bytes) = serde_json::to_vec(&value) else {
            return done(false, out);
        };
        return masked(true, &bytes);
    }
    // `review integrate` runs here for the recorded agent: who the caller
    // is comes from the scope the server recorded for the turn, never from
    // this process's spawn environment.
    if is_integrate {
        #[cfg(target_os = "linux")]
        {
            let payload = stdin.unwrap_or(b"");
            let mut writer = wefton_foundation::redact::RedactingWriter::new(&mut out);
            let ran = crate::n01_commands::dispatch_integrator_with_binding(
                args,
                &context,
                Some(payload),
                &mut writer,
                &scope.agent,
            );
            drop(writer);
            return match ran {
                Ok(outcome) => done(wefton_cli::cli_output::exit_code(outcome) == 0, out),
                Err(error) => {
                    audit_channel_refusal(
                        scope,
                        "review integrate",
                        refusal_reason(&error),
                        &claimed_identity(args),
                    );
                    let reason = match error.details.get("reason") {
                        Some(JsonValue::String(reason)) => reason.as_str(),
                        _ => "integrate_refused",
                    };
                    let _ = writeln!(
                        wefton_foundation::redact::RedactingWriter::new(&mut out),
                        "{}",
                        serde_json::json!({
                            "v": 1,
                            "ok": false,
                            "reason": reason,
                            "message": error.message,
                        })
                    );
                    done(false, out)
                }
            };
        }
        #[cfg(not(target_os = "linux"))]
        {
            return done(false, out);
        }
    }
    let mut writer = wefton_foundation::redact::RedactingWriter::new(&mut out);
    let ran = match args.first().map(String::as_str) {
        Some("task") => {
            #[cfg(any(target_os = "linux", windows))]
            {
                // A precheck without recorded input runs with empty input.
                let input = {
                    #[cfg(target_os = "linux")]
                    {
                        stdin.or(if is_precheck {
                            Some(b"".as_slice())
                        } else {
                            None
                        })
                    }
                    #[cfg(windows)]
                    {
                        None
                    }
                };
                crate::task_close::dispatch_worker_in_turn(
                    args,
                    &context,
                    scope,
                    input,
                    &mut writer,
                )
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            {
                drop(writer);
                return done(false, out);
            }
        }
        Some("project" | "context") => crate::project_memory_command::dispatch_worker(
            args,
            &context,
            &scope.project,
            &scope.agent,
            &mut writer,
            &permit,
        ),
        _ => {
            drop(writer);
            return done(false, out);
        }
    };
    drop(writer);
    // A precheck that ran keeps its own exit: failing checks are a refusal
    // with the reasoned answer, as when the helper ran them.
    #[cfg(target_os = "linux")]
    if is_precheck {
        if let Err(error) = &ran {
            audit_channel_refusal(
                scope,
                "task precheck",
                refusal_reason(error),
                &claimed_identity(args),
            );
            let _ = writeln!(
                wefton_foundation::redact::RedactingWriter::new(&mut out),
                "{}",
                precheck_error_frame(error)
            );
        }
        let ok = matches!(ran, Ok(wefton_cli::cli_output::ExitCode::Success));
        return done(ok, out);
    }
    if let Err(error) = &ran {
        audit_channel_refusal(
            scope,
            command,
            refusal_reason(error),
            &claimed_identity(args),
        );
    }
    done(ran.is_ok(), out)
}

#[cfg(target_os = "linux")]
fn precheck_error_frame(error: &wefton_foundation::core_error::WeftonError) -> String {
    let safe = |name: &str| match error.details.get(name) {
        Some(JsonValue::String(value))
            if !value.is_empty()
                && value.len() <= 80
                && value.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'
                        || byte == b'-'
                }) =>
        {
            Some(value.as_str())
        }
        _ => None,
    };
    serde_json::json!({
        "v": 1,
        "ok": false,
        "reason": safe("reason").unwrap_or("precheck_unavailable"),
        "failingStep": safe("failingStep"),
        "message": "Precheck could not complete; inspect the reason and retry when corrected / 前置檢查未完成；請檢查原因並在修正後重試"
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(role: &str) -> WorkerScope {
        WorkerScope {
            root: "/tmp".into(),
            project: "proj-a".into(),
            agent: "agent1".into(),
            role: role.into(),
            task: String::new(),
            turn: String::new(),
        }
    }

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn every_long_request_is_recognized_before_the_time_gate() {
        // A verb carried only inside a retrieval body defaults to short.
        // Before making one long, teach the deadline path to recognize it.
        for row in channel_permission::TABLE {
            if row.span == Span::Long {
                let args: Vec<_> = row.command.split_whitespace().map(str::to_owned).collect();
                assert_eq!(channel_permission::command_of(&args), Some(row.command));
            }
        }
    }

    #[test]
    fn failed_start_cannot_be_mistaken_for_running_work() {
        let (ok, bytes) = wait_for_answer(
            Err(std::io::Error::other("spawn failed")),
            Instant::now(),
            None,
            Some("task report"),
            "look",
        );
        assert!(!ok);
        assert!(
            bytes.starts_with(
                b"request_time: the request could not be started, nothing was changed"
            )
        );
    }

    #[test]
    fn lost_reply_never_claims_progress_or_rules_out_a_possible_write() {
        let end = Instant::now() + std::time::Duration::from_secs(2);
        let passed = Gate::until(end);
        assert!(passed.run(wefton_foundation::request_gate::may_write));
        for (gate, unchanged) in [
            (None, false),
            (Some(passed), false),
            (Some(Gate::until(end)), true),
        ] {
            let (tx, rx) = std::sync::mpsc::channel();
            drop(tx);
            let (ok, bytes) = wait_for_answer(Ok(rx), end, gate, Some("task report"), "look");
            let answer = String::from_utf8(bytes).unwrap();
            assert!(!ok);
            assert!(
                answer.starts_with("request_time: the request ended without an answer"),
                "{answer}"
            );
            assert_eq!(answer.contains("nothing was changed"), unchanged);
            assert_eq!(answer.contains("check the result"), !unchanged);
        }
    }

    #[test]
    fn agent_role_answers_without_a_store() {
        let (ran, bytes) = serve_admitted_request(&scope("reviewer"), &words(&["agent-role"]));
        assert!(ran);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"role": "reviewer"})
        );
        let (ran, _) = serve_admitted_request(&scope(""), &words(&["agent-role"]));
        assert!(!ran);
    }

    #[test]
    fn precheck_and_caller_input_are_served_on_linux_only() {
        for command in ["task precheck", "review integrate"] {
            assert!(served_on(true, command, true));
            assert!(!served_on(false, command, false), "{command}");
        }
        assert!(!served_on(false, "task report", true));
        assert!(served_on(false, "task report", false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn precheck_error_preserves_safe_reason() {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let error = WeftonError {
            code: ErrorCode::Conflict,
            message: "private diagnostic".into(),
            details: [("reason".into(), JsonValue::String("worktree_dirty".into()))].into(),
        };
        let value: serde_json::Value = serde_json::from_str(&precheck_error_frame(&error)).unwrap();
        assert_eq!(value["reason"], "worktree_dirty");
        assert!(!value.to_string().contains("private diagnostic"));
        let unsafe_error = WeftonError {
            code: ErrorCode::IoError,
            message: "secret".into(),
            details: [("reason".into(), JsonValue::String("secret/path".into()))].into(),
        };
        let value: serde_json::Value =
            serde_json::from_str(&precheck_error_frame(&unsafe_error)).unwrap();
        assert_eq!(value["reason"], "precheck_unavailable");
        assert!(!value.to_string().contains("secret"));
    }

    #[test]
    fn look_command_finds_the_reported_task_behind_flags() {
        let scope = scope("leader");
        let plain = look_command(
            Some("task report"),
            &scope,
            &words(&["task", "report", "task_1"]),
        );
        assert_eq!(plain, "wefton task show task_1");
        let flagged = look_command(
            Some("task report"),
            &scope,
            &words(&["task", "report", "--summary", "Completed", "task_1"]),
        );
        assert_eq!(flagged, "wefton task show task_1");
    }
}

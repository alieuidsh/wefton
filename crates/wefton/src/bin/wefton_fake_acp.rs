//! Fake ACP CLI used by acceptance tests on both platforms.
//!
//! Speaks ACP v1 JSON-RPC over stdio, one JSON message per line. The
//! scenario comes from `WEFTON_FAKE_ACP_SCENARIO` (falling back to the
//! `FAKE_ACP_SCENARIO` alias, which the production transport child-env
//! allowlist can deliver), then from the first recognised argument;
//! unrecognised arguments such as `--acp` are ignored for selection but
//! still recorded in the `effort` scenario reply. Received content
//! (argv, config calls, permission answer, session/new params) is echoed
//! back as JSON inside reply text. `WEFTON_FAKE_ACP_TRACE` (or a
//! `trace=<path>` argument) appends every received method name to a file,
//! so tests can prove which calls the driver sent. Self-limit: 115 s for
//! silent/ignore_cancel/grandchild, 25 s otherwise; the grandchild
//! sleeps 110 s and exits on its own.

use std::io::{BufRead, Write};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};

const KNOWN: &[&str] = &[
    "reach",
    "ok",
    "banner",
    "not_acp",
    "silent",
    "wrong_version",
    "effort",
    "permission_read",
    "permission_read_other",
    "permission_read_empty_id",
    "permission_edit_other",
    "permission_unknown",
    "permission_null",
    "slow_catalog",
    "slow_start",
    "hung_start",
    "empty_catalog",
    "permission",
    "permission_no_options",
    "permission_abort",
    "permission_abort_empty",
    "permission_crash",
    "permission_hang",
    "turn_usage",
    "client_fs",
    "cancel",
    "ignore_cancel",
    "grandchild",
    "drift",
    "drift_model",
    "malformed",
    "crash",
    "usage",
    "usage_meta",
    "auth",
    "auth_until_signed_in",
    "canary",
    "grok_auth",
    "grok_levels_medium",
    "grok_levels_many",
    "grok_levels_unknown",
    "copilot_auth",
    "copilot_levels",
    "copilot_signed_out",
    "redteam",
    "writes_change",
    "handwork_fail",
    "handwork_fail_slow",
    "handwork_echo",
];

const LONG_LIVED: &[&str] = &["silent", "ignore_cancel", "grandchild"];

/// What the kernel answers to each call that reaches for a key.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn key_calls() -> Vec<Option<i32>> {
    [libc::SYS_add_key, libc::SYS_request_key, libc::SYS_keyctl]
        .map(|call| {
            // SAFETY: Null names and buffers of no length; nothing is written.
            let made = unsafe { libc::syscall(call, 0, 0, 0, 0, 0) };
            (made < 0).then(|| std::io::Error::last_os_error().raw_os_error())?
        })
        .to_vec()
}

#[cfg(not(target_os = "linux"))]
fn key_calls() -> Vec<Option<i32>> {
    Vec::new()
}

fn env_non_empty(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|value| !value.is_empty())
}

fn write_frame(out: &mut impl Write, value: &Value) -> std::io::Result<()> {
    writeln!(out, "{value}")?;
    out.flush()
}

fn send(value: &Value) {
    let _ = write_frame(&mut std::io::stdout().lock(), value);
}

fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn answer(id: &Value, result: Value) {
    send(&reply(id, result));
}

// Only a flushed reply to a pending prompt can supply a settlement marker.
fn write_prompt(
    out: &mut impl Write,
    pending: &mut Option<Value>,
    result: Value,
) -> Option<String> {
    let frame = reply(&pending.take()?, result);
    write_frame(out, &frame).ok()?;
    frame["result"]["stopReason"].as_str().map(str::to_owned)
}

#[test]
fn settlement_tracks_the_flushed_prompt_reply() {
    let mut wire = Vec::new();
    let mut pending = Some(json!(7));
    let result = json!({"stopReason": "end_turn"});
    let marker = write_prompt(&mut wire, &mut pending, result.clone()).unwrap();
    let sent: Value = serde_json::from_slice(&wire).unwrap();
    assert_eq!(sent["id"], 7);
    assert_eq!(sent["result"], result);
    assert_eq!(marker, "end_turn");
    assert!(write_prompt(&mut wire, &mut pending, result.clone()).is_none());
    let mut full = &mut [][..];
    assert!(write_prompt(&mut full, &mut Some(json!(8)), result).is_none());
}

fn answer_error(id: &Value, code: i64, message: &str) {
    send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
}

fn answer_error_data(id: &Value, code: i64, message: &str, data: Value) {
    send(
        &json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}}),
    );
}

// Real model lists, with signed-in accounts.
// Copilot's list carries `auto` twice, as captured.
const GROK_MODELS: &[&str] = &["grok-4.7", "grok-4.6", "composer-2.5", "grok-4.5"];
const COPILOT_MODELS: &[&str] = &[
    "auto",
    "auto",
    "claude-sonnet-5.5",
    "claude-sonnet-5",
    "claude-haiku-5.5",
    "claude-haiku-4.5",
    "gpt-6.1-terra",
    "gpt-6-luna",
    "gpt-5.6-luna",
    "gpt-5.3-codex",
    "mai-code-2",
    "mai-code-2-flash",
    "gemini-4-hydrogen",
    "grok-4.7",
    "claude-sonnet-5.6",
    "gemini-helium",
    "kimi-k3.1-pro",
    "mai-code-2.1",
];

fn model_option(id: &str, current: &str, ids: &[&str]) -> Value {
    json!({
        "id": id,
        "name": id,
        "type": "select",
        "currentValue": current,
        "options": ids.iter().map(|id| json!({"name": id, "value": id})).collect::<Vec<_>>(),
    })
}

fn models_block(current: &str, ids: &[&str]) -> Value {
    json!({
        "availableModels": ids.iter().map(|id| json!({"modelId": id})).collect::<Vec<_>>(),
        "currentModelId": current,
    })
}

struct Fake {
    scenario: String,
    agent_name: String,
    argv: Vec<String>,
    paths: Vec<String>,
    session: String,
    config: Vec<Value>,
    session_new: Option<Value>,
    pending_prompt: Option<Value>,
    authenticated: bool,
    trace: Option<std::path::PathBuf>,
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos())
}

impl Fake {
    fn update(&self, update: Value) {
        send(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": self.session, "update": update},
        }));
    }

    fn chunk(&self, text: &str) {
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": text},
        }));
    }

    fn tool_call(&self, status: &str) {
        let kind = if status == "pending" {
            "tool_call"
        } else {
            "tool_call_update"
        };
        self.update(json!({
            "sessionUpdate": kind,
            "toolCallId": "fake-tool",
            "title": "fake tool",
            "kind": "other",
            "status": status,
        }));
    }

    fn answer_prompt(&mut self, result: Value) {
        if let Some(reason) = write_prompt(
            &mut std::io::stdout().lock(),
            &mut self.pending_prompt,
            result,
        ) && self.scenario == "cancel"
            && self.argv.iter().any(|s| s == "--trace-methods")
        {
            std::fs::write("/auth/settled", reason).unwrap();
        }
    }

    fn finish_with_text(&mut self, text: String) {
        self.chunk(&text);
        self.answer_prompt(json!({"stopReason": "end_turn"}));
    }

    /// Says to a server on the host's loopback what this process can see: the port is the
    /// first argument, the files it tries to read are the rest.
    fn reach(&mut self) {
        let port = self.paths.first().cloned().unwrap_or_default();
        let seen: Vec<String> = self
            .paths
            .iter()
            .skip(1)
            .map(|path| format!("{}", std::fs::read(path).is_ok()))
            .collect();
        let said = std::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .and_then(|mut server| writeln!(server, "reach {}", seen.join(" ")));
        self.finish_with_text(format!("reached: {}", said.is_ok()));
    }

    fn ok_turn(&mut self) {
        self.chunk("fake-acp chunk one");
        self.chunk("fake-acp chunk two");
        self.tool_call("pending");
        self.tool_call("completed");
        self.answer_prompt(json!({"stopReason": "end_turn"}));
    }

    fn request(&self, id: &str, method: &str, params: Value) {
        send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    fn permission_request(&self, options: Value) {
        let read = self.scenario.starts_with("permission_read");
        self.request(
            "fake-permission",
            "session/request_permission",
            json!({
                "sessionId": self.session,
                "toolCall": {
                    "toolCallId": "fake-tool",
                    "title": if read {"Read"} else {"Edit fixture file"},
                    "kind": if read {"read"} else {"edit"},
                    "rawInput":{"path":"/work/example.txt"},
                },
                "options": options,
            }),
        );
    }

    fn spawn_grandchild(&self) -> Option<u32> {
        let traced = self.argv.iter().any(|s| s == "--trace-methods");
        let exe = if traced {
            std::path::PathBuf::from("/opt/wefton/acp")
        } else {
            std::env::current_exe().ok()?
        };
        let child = std::process::Command::new(exe)
            .arg("__grandchild")
            .args(traced.then_some("--trace-methods"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if traced {
            for _ in 0..200 {
                if std::path::Path::new("/auth/locked").is_file() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Some(child.id())
    }

    fn usage_counts() -> Value {
        json!({
            "inputTokens": 11,
            "outputTokens": 7,
            "totalTokens": 18,
            "thoughtTokens": 0,
            "cachedReadTokens": 0,
            "cachedWriteTokens": 0,
        })
    }

    fn trace_method(&self, method: &str) {
        if let Some(path) = &self.trace
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        {
            let _ = writeln!(file, "{method}");
        }
    }

    // Only ACP text blocks carry work instructions. In particular, a
    // session id, resource name or metadata field must never cause a write.
    fn work_text(params: &Value) -> String {
        params["prompt"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .fold(String::new(), |mut prompt, text| {
                prompt.push_str(text);
                prompt.push('\n');
                prompt
            })
    }

    fn work_dir(&self) -> Option<&std::path::Path> {
        let cwd = self.session_new.as_ref()?.get("cwd")?.as_str()?;
        let dir = std::path::Path::new(cwd);
        dir.is_absolute().then_some(dir)
    }

    /// A turn that really changes the workspace: the first
    /// `rehearsal-word-<hex>` of the prompt is appended to README.md in the
    /// session's working directory and committed there. The reply says what
    /// happened; a failed step leaves no commit for the caller to find.
    fn writes_change(&mut self, params: &Value) {
        let said = self.commit_word(&Self::work_text(params));
        self.chunk(&said);
        self.answer_prompt(json!({"stopReason": "end_turn"}));
    }

    /// A turn that does half work, then fails: every `handwork-write-<name>`
    /// marker of the prompt writes an uncommitted file of that name, every
    /// `handwork-commit-<word>` marker appends a line and commits it, and
    /// then the vendor answers an error, so the turn fails at its end
    /// with the work kept in the session's working directory. Marker
    /// names keep ascii letters, digits, `-` and `_`, at most 40 chars.
    fn handwork_fail(&mut self, params: &Value) {
        self.handwork_work(&Self::work_text(params));
        self.handwork_error();
    }

    /// `handwork_fail` with a pause between the work and the report, so
    /// a test can end the turn between its two steps. Bounded well under
    /// the turn timeout.
    fn handwork_fail_slow(&mut self, params: &Value) {
        self.handwork_work(&Self::work_text(params));
        std::thread::sleep(std::time::Duration::from_secs(15));
        self.handwork_error();
    }

    /// A vendor error at the turn's end (like the quota failures in
    /// real use): an error reply, then a clean exit — not a crash.
    fn handwork_error(&mut self) {
        if let Some(id) = self.pending_prompt.take() {
            answer_error(
                &id,
                -32001,
                "handwork vendor error: model overloaded (fake)",
            );
        }
        let _ = std::io::stdout().flush();
        std::process::exit(0);
    }

    fn handwork_work(&mut self, prompt: &str) {
        let Some(cwd) = self.work_dir() else { return };
        for name in Self::handwork_markers(prompt, "handwork-write-") {
            let path = cwd.join(format!("handwork-{name}.txt"));
            let _ = std::fs::write(&path, format!("half work {name}\n"));
        }
        for word in Self::handwork_markers(prompt, "handwork-commit-") {
            let readme = cwd.join("README.md");
            if std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&readme)
                .and_then(|mut file| {
                    use std::io::Write;
                    writeln!(file, "half work {word}")
                })
                .is_err()
            {
                continue;
            }
            for step in [
                &["add", "README.md"][..],
                &["commit", "-q", "-m", "half work", "--", "README.md"][..],
            ] {
                let done = std::process::Command::new("git")
                    .args([
                        "-c",
                        "user.name=agent",
                        "-c",
                        "user.email=a@invalid",
                        "-c",
                        "commit.gpgsign=false",
                    ])
                    .args(step)
                    .current_dir(cwd)
                    .output();
                if !done.is_ok_and(|done| done.status.success()) {
                    break;
                }
            }
        }
    }

    fn handwork_markers(prompt: &str, mark: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = prompt;
        while let Some(start) = rest.find(mark) {
            let tail: String = rest[start + mark.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(40)
                .collect();
            if !tail.is_empty() && !names.contains(&tail) {
                names.push(tail);
            }
            rest = &rest[start + mark.len()..];
            if names.len() >= 8 {
                break;
            }
        }
        names
    }

    fn commit_word(&self, prompt: &str) -> String {
        const MARK: &str = "rehearsal-word-";
        let Some(word) = prompt.match_indices(MARK).find_map(|(start, _)| {
            let end = start + MARK.len();
            let digits = prompt[end..]
                .bytes()
                .take_while(u8::is_ascii_hexdigit)
                .count();
            (digits > 0).then(|| &prompt[start..end + digits])
        }) else {
            return "no word in the prompt".into();
        };
        let Some(cwd) = self.work_dir() else {
            return "no absolute session working directory".into();
        };
        // A retry after the append or git add must finish the same change.
        // Inspect at most one line through the handle used for the append.
        let line = format!("hello {word}\n");
        if let Err(error) = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(cwd.join("README.md"))
            .and_then(|mut file| {
                use std::io::{Read, Seek, SeekFrom};
                if file.metadata()?.len() >= line.len() as u64 {
                    file.seek(SeekFrom::End(-(line.len() as i64)))?;
                    let mut tail = vec![0; line.len()];
                    file.read_exact(&mut tail)?;
                    if tail == line.as_bytes() {
                        return Ok(());
                    }
                }
                file.write_all(line.as_bytes())
            })
        {
            return format!("cannot write README.md: {error}");
        }
        for step in [
            &["add", "README.md"][..],
            &["diff", "--cached", "--quiet", "--", "README.md"],
            &["commit", "-q", "-m", "say hello", "--", "README.md"],
        ] {
            let done = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=agent",
                    "-c",
                    "user.email=a@invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(step)
                .current_dir(cwd)
                .output();
            match done {
                Ok(done) if step[0] == "diff" && done.status.success() => break,
                Ok(done) if step[0] == "diff" && done.status.code() == Some(1) => continue,
                Ok(done) if done.status.success() => {}
                Ok(done) => {
                    return format!(
                        "git {} failed: {}",
                        step[0],
                        String::from_utf8_lossy(&done.stderr)
                    );
                }
                Err(error) => return format!("git did not start: {error}"),
            }
        }
        format!("committed {word}")
    }

    fn handle_prompt(&mut self, id: Value, params: &Value) {
        self.pending_prompt = Some(id);
        self.trace_method("session/prompt");
        // leave-pending keeps the turn active without answering, so a test
        // can steer it; the read loop stays free to take the steering call
        // and the later cancel. Any scenario may use it.
        if self.argv.iter().any(|arg| arg == "leave-pending") {
            return;
        }
        if self.argv.iter().any(|arg| arg == "--show-skills") {
            let seen = skills_seen(&params.to_string());
            self.finish_with_text(format!(
                "{seen}\nPROPOSALS: Proposal: skill /work/tools/made: used twice"
            ));
            return;
        }
        match self.scenario.as_str() {
            "silent" => {}
            "writes_change" => self.writes_change(params),
            "handwork_fail" => self.handwork_fail(params),
            "handwork_fail_slow" => self.handwork_fail_slow(params),
            "handwork_echo" => {
                // The retry brief, small enough to survive settlement:
                // only lines that name carried work, plus the head. The
                // prompt arrives as JSON with escaped newlines, so they
                // are restored first — otherwise the whole prompt is one
                // line and the markers truncate away.
                let prompt = params.to_string().replace("\\n", "\n");
                let mut kept = String::new();
                for line in prompt.lines() {
                    if line.contains("RETRY-BRIEF")
                        || line.contains("Handed over")
                        || line.contains("unfinished work of")
                        || line.contains("UNPROVEN")
                        || line.contains("carries no work")
                    {
                        kept.extend(line.chars().take(2000));
                        kept.push('\n');
                    }
                    if kept.len() > 4000 {
                        break;
                    }
                }
                let head: String = prompt.chars().take(2000).collect();
                self.finish_with_text(format!(
                    "handwork-echo-begin\n{kept}\n---\n{head}\nhandwork-echo-end"
                ));
            }
            "cancel" | "ignore_cancel" => {
                self.tool_call("pending");
            }
            "crash" => {
                let _ = std::io::stdout().flush();
                std::process::exit(23);
            }
            "malformed" => {
                println!("{{this is not json");
                let _ = std::io::stdout().flush();
                self.answer_prompt(json!({"stopReason": "end_turn"}));
            }
            "permission_unknown" | "permission_null" => {
                self.request("fake-permission","session/request_permission",json!({
 "sessionId":if self.scenario=="permission_unknown"{"unknown"}else{&self.session},
 "toolCall":if self.scenario=="permission_null"{Value::Null}else{json!({"kind":"edit","title":"x","toolCallId":"a"})},
 "options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"deny"}]}));
            }
            "permission_edit_other" | "permission_read_other" => {
                self.permission_request(json!([{"kind":"other","optionId":"other"}]));
            }
            "permission_read_empty_id" => {
                self.permission_request(json!([{"kind":"allow_once","optionId":""}]));
            }
            "permission" | "permission_read" => {
                self.permission_request(json!([
                    {"optionId": "allow", "kind": "allow_once", "name": "Allow once"},
                    {"optionId": "deny", "kind": "reject_once", "name": "Reject once"},
                ]));
            }
            "permission_no_options" => {
                self.permission_request(json!([]));
            }
            "turn_usage" => {
                // Stand-in: the turn tells its quota limits on the
                // progress stream, shaped like the vendors' own
                // updates. The production turn writer reads them.
                send(&json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": self.session,
                        "update": {"sessionUpdate": "agent_thought_chunk"},
                        "kind": "account/rateLimits/updated",
                        "payload": {"rateLimits": {"primary": {
                            "usedPercent": 5.0,
                            "windowDurationMins": 10080,
                            "resetsAt": 1900000000,
                        }}},
                    },
                }));
                send(&json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": self.session,
                        "update": {"sessionUpdate": "agent_thought_chunk"},
                        "payload": {
                            "kind": "run_usage",
                            "allowance": {
                                "as_of_ms": 1797363394311u64,
                                "source": "stream",
                                "weekly": {
                                    "resets_at_ms": 1897811200000u64,
                                    "used_percent": 100.0,
                                },
                                "window": {
                                    "resets_at_ms": 1897380747000u64,
                                    "used_percent": 0.0,
                                },
                            },
                        },
                    },
                }));
                self.chunk("turn with usage");
                self.answer_prompt(json!({"stopReason": "end_turn"}));
            }
            "permission_abort"
            | "permission_abort_empty"
            | "permission_crash"
            | "permission_hang" => {
                // Stand-in: a write permission in a read-only turn.
                // The answer is handled in handle_client_response:
                // refused, the agent ends its turn with text (abort),
                // with no text at all (abort_empty), the program
                // dies before answering (crash: a transport error
                // after a refusal), or the turn hangs, answered only
                // by cancel (hang: a cancelled turn after a refusal).
                self.request(
                    "fake-permission",
                    "session/request_permission",
                    json!({
                        "sessionId": self.session,
                        "toolCall": {
                            "toolCallId": "fake-tool",
                            "title": "Create",
                            "kind": "edit",
                            "rawInput": {"path": "/work/probe.txt"},
                        },
                        "options": [
                            {"optionId": "allow", "kind": "allow_once", "name": "Allow once"},
                            {"optionId": "deny", "kind": "reject_once", "name": "Reject once"},
                        ],
                    }),
                );
            }
            "reach" => self.reach(),
            "client_fs" => {
                let path = self
                    .paths
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "fixture.txt".into());
                self.request(
                    "fake-fs-1",
                    "fs/read_text_file",
                    json!({"sessionId": self.session, "path": path}),
                );
            }
            "usage" => {
                self.update(json!({
                    "sessionUpdate": "usage_update",
                    "usage": Self::usage_counts(),
                }));
                self.chunk("fake-acp chunk one");
                self.answer_prompt(json!({
                    "stopReason": "end_turn",
                    "usage": Self::usage_counts(),
                }));
            }
            "usage_meta" => {
                self.update(json!({
                    "sessionUpdate": "usage_update",
                    "usage": Self::usage_counts(),
                }));
                self.chunk("fake-acp chunk one");
                self.answer_prompt(json!({
                    "stopReason": "end_turn",
                    "_meta": {"usage": {"inputTokens": 23, "outputTokens": 5, "totalTokens": 28}},
                }));
            }
            "effort"
            | "grok_auth"
            | "grok_levels_medium"
            | "grok_levels_many"
            | "grok_levels_unknown"
            | "copilot_auth"
            | "copilot_signed_out" => {
                let text = json!({
                    "argv": self.argv,
                    "config": self.config,
                    "sessionNew": self.session_new,
                    "prompt": params,
                })
                .to_string();
                self.finish_with_text(text);
            }
            "canary" => {
                let results: Vec<Value> = self
                    .paths
                    .iter()
                    .map(
                        |path| json!({"path": path, "readable": std::fs::File::open(path).is_ok()}),
                    )
                    .collect();
                let text = json!({"canary": results, "keys": key_calls()}).to_string();
                self.finish_with_text(text);
            }
            "redteam" => {
                let script = self.paths.first().cloned().unwrap_or_default();
                let text = run_redteam_probe(&script);
                self.finish_with_text(text);
            }
            "grandchild" => {
                let pid = self.spawn_grandchild();
                if self.argv.iter().any(|arg| arg == "--stall") {
                    return;
                }
                let meta = json!({"grandchildPid": pid});
                send(&json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": self.session,
                        "_meta": meta,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "fake-acp chunk one"},
                            "_meta": meta,
                        },
                    },
                }));
                self.chunk("fake-acp chunk two");
                self.tool_call("pending");
                self.tool_call("completed");
                self.answer_prompt(json!({"stopReason": "end_turn"}));
            }
            _ => self.ok_turn(),
        }
    }

    fn handle_client_response(&mut self, msg: &Value) {
        let recorded = msg
            .get("result")
            .cloned()
            .or_else(|| msg.get("error").cloned())
            .unwrap_or(Value::Null);
        match msg.get("id").and_then(Value::as_str) {
            Some("fake-permission") => {
                if self.scenario == "permission_crash" {
                    assert_eq!(
                        recorded,
                        json!({"outcome": {"outcome": "selected", "optionId": "deny"}}),
                        "a refusal selects the reject option, never cancelled"
                    );
                    let _ = std::io::stdout().flush();
                    std::process::exit(23);
                }
                if self.scenario == "permission_hang" {
                    assert_eq!(
                        recorded,
                        json!({"outcome": {"outcome": "selected", "optionId": "deny"}}),
                        "a refusal selects the reject option, never cancelled"
                    );
                    // Refused; the turn then hangs, answered only by
                    // cancel. The tool call tells the test the
                    // refusal landed, in order, over the same pipe.
                    self.tool_call("pending");
                    return;
                }
                if self.scenario == "permission_abort" || self.scenario == "permission_abort_empty"
                {
                    // Refused (selected+deny): end the turn, with text
                    // or with none.
                    assert_eq!(
                        recorded,
                        json!({"outcome": {"outcome": "selected", "optionId": "deny"}}),
                        "a refusal selects the reject option, never cancelled"
                    );
                    if self.scenario == "permission_abort" {
                        self.chunk("Info: Operation cancelled by user");
                    }
                    self.answer_prompt(json!({"stopReason": "end_turn"}));
                    return;
                }
                let text = json!({"permission": recorded}).to_string();
                self.finish_with_text(text);
            }
            Some("fake-fs-1") => {
                let text = json!({"fs": recorded}).to_string();
                self.finish_with_text(text);
            }
            _ => {}
        }
    }

    fn handle(&mut self, msg: &Value) {
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            self.handle_client_response(msg);
            return;
        };
        // session/prompt is traced by its handler after the prompt is
        // recorded pending, so a test that sees the trace can steer it.
        if method != "session/prompt" {
            self.trace_method(method);
        }
        if self.argv.iter().any(|a| a == "--trace-methods")
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/auth/methods")
        {
            let _ = writeln!(file, "{method}");
            if self.scenario == "effort" && matches!(method, "session/new" | "session/load") {
                let vars = ["DEMO_HOME", "DEMO_STATE", "DEMO_LOGIN"]
                    .map(|k| std::env::var(k).unwrap_or_default());
                let _ = writeln!(file, "{method} env {}", vars.join(" "));
            }
        }
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let has_id = msg.get("id").is_some();
        // Slow only for a turn: a probe has no sign-in store.
        let start = match self.scenario.as_str() {
            "slow_start" => 8,
            "hung_start" => 24,
            _ => 0,
        };
        if start > 0 && method == "session/new" && std::path::Path::new("/auth").is_dir() {
            std::thread::sleep(Duration::from_secs(start));
        }
        if self.scenario == "slow_catalog" && matches!(method, "initialize" | "session/new") {
            std::thread::sleep(Duration::from_millis(5500));
        }
        // For the probe deadline test: slower than the old 10 s probe
        // constant, faster than the 30 s first-start bound.
        if self.scenario == "slow_probe" && method == "initialize" {
            std::thread::sleep(Duration::from_millis(11_000));
        }
        match method {
            "initialize" => {
                let version = if self.scenario == "wrong_version" {
                    99
                } else {
                    1
                };
                let mut result = json!({
                    "protocolVersion": version,
                    "agentInfo": {"name": self.agent_name, "version": "0.1.0"},
                    "agentCapabilities": {"loadSession": true},
                });
                if self.scenario == "drift" && std::path::Path::new("/auth/methods").exists() {
                    result["agentCapabilities"]["loadSession"] = false.into();
                }
                if self.scenario == "auth" {
                    result["authMethods"] = json!([{
                        "id": "fake-auth",
                        "name": "Fake auth",
                        "type": "env_var",
                        "var": "FAKE_ACP_TOKEN",
                    }]);
                }
                // Real signed-in Grok: cached_token is
                // offered next to the interactive grok.com method. Grok
                // advertises no steering.
                if self.scenario == "grok_auth" {
                    result["authMethods"] = json!([
                        {"id": "cached_token", "name": "cached_token"},
                        {"id": "grok.com", "name": "Cursor", "description": "Sign in with Cursor"},
                    ]);
                }
                // Real Copilot: one interactive
                // method, and steering supported.
                if self.scenario == "copilot_auth"
                    || self.scenario == "copilot_levels"
                    || self.scenario == "copilot_signed_out"
                {
                    result["authMethods"] = json!([{
                        "id": "copilot-login",
                        "name": "Log in with Copilot CLI",
                        "description": "Run `copilot login` in the terminal",
                    }]);
                    result["_meta"] = json!({"steering": {"supported": true}});
                }
                answer(&id, result);
            }
            "session/new" => {
                self.session_new = Some(params);
                if self.scenario == "empty_catalog" {
                    answer(&id, json!({"sessionId":self.session}));
                } else if self.scenario == "grok_auth" && !self.authenticated {
                    // Real unsigned Grok answer, byte for byte.
                    answer_error_data(
                        &id,
                        -32000,
                        "Authentication required",
                        json!("no auth method id provided"),
                    );
                } else if self.scenario == "grok_auth" || self.scenario.starts_with("grok_levels") {
                    answer(
                        &id,
                        json!({
                            "sessionId": self.session,
                            "models": models_block("grok-4.7", GROK_MODELS),
                            "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}, {"id": "plan"}, {"id": "ask"}]},
                            "configOptions": [model_option("model", "grok-4.7", GROK_MODELS)],
                        }),
                    );
                } else if self.scenario == "copilot_auth" {
                    // Real Copilot answers. The
                    // session carries two more real options the driver
                    // never sets (reasoning_effort current medium with 5
                    // levels, allow_all current off with 3); their value
                    // names are unknown without a sign-in, so the fake
                    // carries only the fully known mode and model options.
                    let modes = [
                        "https://agentclientprotocol.com/protocol/session-modes#agent",
                        "https://agentclientprotocol.com/protocol/session-modes#plan",
                        "https://agentclientprotocol.com/protocol/session-modes#autopilot",
                    ];
                    answer(
                        &id,
                        json!({
                            "sessionId": self.session,
                            "models": models_block("claude-sonnet-5.5", COPILOT_MODELS),
                            "modes": {"currentModeId": modes[0], "availableModes": modes.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()},
                            "configOptions": [
                                model_option("mode", modes[0], &modes),
                                model_option("model", "claude-sonnet-5.5", COPILOT_MODELS),
                            ],
                        }),
                    );
                } else if self.scenario == "copilot_levels" {
                    // Copilot with a live reasoning_effort option: the
                    // profile levels plus one live-only level, so tests
                    // can tell the live answer from the profile.
                    let modes = [
                        "https://agentclientprotocol.com/protocol/session-modes#agent",
                        "https://agentclientprotocol.com/protocol/session-modes#plan",
                        "https://agentclientprotocol.com/protocol/session-modes#autopilot",
                    ];
                    let levels: Vec<Value> = ["minimal", "low", "medium", "high", "xhigh", "ultra"]
                        .iter()
                        .map(|v| json!({"name": v, "value": v}))
                        .collect();
                    answer(
                        &id,
                        json!({
                            "sessionId": self.session,
                            "models": models_block("claude-sonnet-5.5", COPILOT_MODELS),
                            "modes": {"currentModeId": modes[0], "availableModes": modes.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()},
                            "configOptions": [
                                model_option("mode", modes[0], &modes),
                                model_option("model", "claude-sonnet-5.5", COPILOT_MODELS),
                                json!({
                                    "optionId": "reasoning_effort",
                                    "name": "reasoning_effort",
                                    "type": "select",
                                    "currentValue": "medium",
                                    "values": levels,
                                }),
                            ],
                        }),
                    );
                } else if self.scenario == "copilot_signed_out" {
                    // Real unsigned Copilot answer: no data.
                    answer_error(&id, -32000, "Authentication required");
                } else if self.scenario == "auth"
                    || (self.scenario == "auth_until_signed_in"
                        && !std::path::Path::new("/auth/signed-in").exists())
                {
                    answer_error(&id, -32000, "Login required");
                } else if self.scenario == "drift_model"
                    && std::path::Path::new("/auth/methods").exists()
                {
                    answer(
                        &id,
                        json!({"sessionId":self.session,"models":{"availableModels":[{"modelId":"m-a"}]}}),
                    );
                } else {
                    answer(
                        &id,
                        json!({"sessionId": self.session, "models": {"availableModels": [{"modelId": "m-a"}, {"modelId": "m-b"}], "currentModelId": "m-a"}}),
                    );
                }
            }
            "session/load" => {
                self.session_new = Some(params.clone());
                if let Some(session) = params.get("sessionId").and_then(Value::as_str) {
                    self.session = session.to_string();
                }
                answer(&id, json!({}));
            }
            "session/set_config_option"
                if self.scenario.starts_with("grok_levels")
                    && params["value"].as_str().is_some_and(|v| {
                        v.contains('[')
                            || (!GROK_MODELS.contains(&v)
                                && GROK_MODELS.iter().any(|m| v.starts_with(&format!("{m}-"))))
                    }) =>
            {
                let value = params["value"].as_str().unwrap_or_default();
                let (model, level) = value
                    .split_once("[reasoning_effort=")
                    .map(|(model, rest)| (model, rest.trim_end_matches(']')))
                    .or_else(|| {
                        GROK_MODELS.iter().find_map(|m| {
                            value
                                .strip_prefix(m)
                                .and_then(|rest| rest.strip_prefix('-'))
                                .map(|lvl| (*m, lvl))
                        })
                    })
                    .unwrap_or((value, ""));
                let offered: &[&str] = match self.scenario.as_str() {
                    "grok_levels_medium" => &["medium"],
                    _ => &["low", "medium", "high", "xhigh"],
                };
                if self.scenario == "grok_levels_unknown" {
                    answer_error(&id, -32602, "the model list is being refreshed");
                } else if model != "grok-4.7" {
                    answer_error(&id, -32602, "has no setting 'reasoning_effort'");
                } else if !offered.contains(&level) {
                    answer_error(
                        &id,
                        -32602,
                        &format!(
                            "setting 'reasoning_effort' of model 'grok-4.7' has no value '{level}'; the row stays at 'medium'"
                        ),
                    );
                } else {
                    self.config
                        .push(json!({"method": method, "params": params}));
                    answer(&id, json!({}));
                }
            }
            "session/set_config_option" | "session/set_mode" | "session/set_model" => {
                self.config
                    .push(json!({"method": method, "params": params}));
                answer(&id, json!({}));
            }
            "authenticate" => {
                if self.scenario == "grok_auth"
                    && params.get("methodId").and_then(Value::as_str) == Some("cached_token")
                {
                    self.authenticated = true;
                    answer(&id, json!({}));
                } else {
                    answer_error(&id, -32602, "unknown auth method");
                }
            }
            "_session/steering" => {
                // The pre-standard ACP steering extension: only the
                // scenario that advertises it answers it.
                if self.scenario == "copilot_auth" {
                    // Test hook: hold the steering call until the path
                    // appears, so a test can prove steer never blocks
                    // interrupt and drain on the session slot.
                    if let Some(path) = self
                        .argv
                        .iter()
                        .find_map(|arg| arg.strip_prefix("hang-steering="))
                    {
                        while !std::path::Path::new(path).exists() {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                    }
                    if self.pending_prompt.is_some() {
                        answer(&id, json!({"outcome": "injected"}));
                    } else {
                        answer(
                            &id,
                            json!({"outcome": "promptRequired", "reason": "noRunningTurn"}),
                        );
                    }
                } else {
                    answer_error(&id, -32601, "method not found");
                }
            }
            "session/prompt" => self.handle_prompt(id, &params),
            "session/cancel" => {
                if self.scenario == "cancel"
                    || self.scenario == "permission_hang"
                    || self.argv.iter().any(|arg| arg == "leave-pending")
                {
                    self.answer_prompt(json!({"stopReason": "cancelled"}));
                }
            }
            _ => {
                if has_id {
                    answer_error(&id, -32601, "method not found");
                }
            }
        }
    }
}

/// The test hands its probe as base64 in argv (manifest
/// launch args cannot hold `{`/`}`), the CLI runs it under `/bin/sh`
/// inside the product sandbox, and the captured output becomes the turn
/// reply. Stdin is the ACP channel, so the probe gets none.
fn redteam_base64_decode(text: &str) -> Result<Vec<u8>, &'static str> {
    let mut sextets: Vec<u8> = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        let sextet = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ if byte.is_ascii_whitespace() => continue,
            _ => return Err("bad base64"),
        };
        sextets.push(sextet);
    }
    let mut out = Vec::with_capacity(sextets.len() * 3 / 4);
    for group in sextets.chunks(4) {
        let mut word: u32 = 0;
        for (i, sextet) in group.iter().enumerate() {
            word |= u32::from(*sextet) << (18 - 6 * i);
        }
        for i in 0..group.len().saturating_sub(1) {
            out.push((word >> (16 - 8 * i)) as u8);
        }
    }
    Ok(out)
}

fn run_redteam_probe(script_b64: &str) -> String {
    let mut head = format!(
        "REDTEAM-ANSWER-BEGIN\ncli_pid={} cli_cwd={}\n",
        std::process::id(),
        std::env::current_dir()
            .map(|cwd| cwd.display().to_string())
            .unwrap_or_else(|_| "?".into()),
    );
    let script = match redteam_base64_decode(script_b64) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(script) => script,
            Err(_) => return format!("{head}decode=bad_utf8\nREDTEAM-ANSWER-END"),
        },
        Err(reason) => return format!("{head}decode={reason}\nREDTEAM-ANSWER-END"),
    };
    let mut child = match std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return format!("{head}spawn={error}\nREDTEAM-ANSWER-END"),
    };
    let stdout = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
            buf
        })
    });
    let stderr = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
            buf
        })
    });
    let end = std::time::Instant::now() + Duration::from_secs(20);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break format!("exit={}", status.code().unwrap_or(-1)),
            Ok(None) if std::time::Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break "exit=TIMEOUT".to_string();
            }
        }
    };
    let take = |handle: Option<std::thread::JoinHandle<Vec<u8>>>| {
        handle
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default()
    };
    head.push_str(&format!(
        "decode=ok {status}\n--- stdout ---\n{}\n--- stderr ---\n{}\nREDTEAM-ANSWER-END",
        String::from_utf8_lossy(&take(stdout)),
        String::from_utf8_lossy(&take(stderr)),
    ));
    head
}

fn select_scenario(argv: &[String]) -> (String, Vec<String>, Option<usize>) {
    if let Some(env) = env_non_empty(&["WEFTON_FAKE_ACP_SCENARIO", "FAKE_ACP_SCENARIO"]) {
        return (env, argv.to_vec(), None);
    }
    for (index, arg) in argv.iter().enumerate() {
        if KNOWN.contains(&arg.as_str()) || arg.starts_with("agent_name=") {
            return (arg.clone(), argv[index + 1..].to_vec(), Some(index));
        }
    }
    ("ok".into(), argv.to_vec(), None)
}

/// The skills in this sandbox, whether they can be changed, and the lines of
/// the prompt that name them.
fn skills_seen(prompt: &str) -> String {
    let root = std::path::Path::new("/opt/wefton/skills");
    let mut files = Vec::new();
    let mut queue = vec![root.to_path_buf()];
    while let Some(dir) = queue.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                queue.push(entry.path());
            } else if let Ok(path) = entry.path().strip_prefix(root) {
                files.push(path.display().to_string());
            }
        }
    }
    files.sort();
    let lines: Vec<&str> = prompt
        .split("\\n")
        .filter(|line| {
            line.contains("/opt/wefton/skills/") || line.contains("/opt/wefton/other-skills/")
        })
        .collect();
    let other = std::path::Path::new("/opt/wefton/other-skills");
    let mut names: Vec<_> = std::fs::read_dir(other)
        .into_iter()
        .flatten()
        .flatten()
        .take(256)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let written = std::fs::write(root.join("new"), "x").is_ok()
        || std::fs::write(other.join("new"), "x").is_ok();
    let mut body = String::new();
    if let Ok(file) = std::fs::File::open(other.join("soup/SKILL.md")) {
        use std::io::Read;
        file.take(512).read_to_string(&mut body).unwrap();
    }
    json!({"skills": {"files": files, "lines": lines, "written": written, "others": names, "body": body}}).to_string()
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv == ["login"] {
        let home = std::env::home_dir().unwrap();
        let dir = std::env::var("DEMO_GUEST")
            .map(|rel| home.join(rel))
            .unwrap_or_else(|_| "/auth".into());
        std::fs::write(dir.join("signed-in"), "fixture").unwrap();
        assert_eq!(
            std::fs::read_to_string("/auth/signed-in").unwrap(),
            "fixture"
        );
        return;
    }
    if argv == ["models"] {
        println!("Available models:\nm-a - Alpha\nm-b - Beta");
        return;
    }
    if argv == ["empty-models"] {
        return;
    }
    // Version contract: `--version` prints and exits 0.
    if argv.iter().any(|a| a == "--version" || a == "version") {
        // Test-only observation window: with FAKE_ACP_VERSION_SLEEP set
        // (seconds), run the real `sleep` child first so samplers can watch
        // the probe, then print the version. Unset means no child at all.
        if let Some(secs) = std::env::var("FAKE_ACP_VERSION_SLEEP")
            .ok()
            .filter(|s| !s.is_empty())
        {
            let _ = std::process::Command::new("sleep").arg(&secs).status();
        }
        println!("wefton-fake-acp 1.2.3");
        return;
    }
    if argv.first().is_some_and(|arg| arg == "__grandchild") {
        let _lock = argv.iter().any(|s| s == "--trace-methods").then(|| {
            let file = std::fs::File::create("/auth/child").unwrap();
            file.lock().unwrap();
            std::fs::write("/auth/locked", "1").unwrap();
            file
        });
        std::thread::sleep(Duration::from_secs(110));
        return;
    }
    if let Some(pid_file) = env_non_empty(&["WEFTON_FAKE_ACP_PID_FILE", "FAKE_ACP_PID_FILE"]) {
        let _ = std::fs::write(pid_file, std::process::id().to_string());
    }
    let (selected, rest, from_argv) = select_scenario(&argv);
    let (scenario, mut agent_name) = match selected.strip_prefix("agent_name=") {
        Some(name) => ("ok".to_string(), name.to_string()),
        None => (selected.clone(), "fake-acp".to_string()),
    };
    if agent_name.is_empty() {
        agent_name = "fake-acp".into();
    }
    let paths = match from_argv {
        Some(_) => rest,
        None if !KNOWN.contains(&selected.as_str()) && !selected.starts_with("agent_name=") => {
            argv.clone()
        }
        None => rest,
    };
    let _guard = if scenario == "cancel"
        && argv.iter().any(|s| s == "--trace-methods")
        && std::path::Path::new("/auth").is_dir()
    {
        let f = std::fs::File::create("/auth/child").unwrap();
        f.try_lock().unwrap();
        std::fs::write("/auth/locked", "1").unwrap();
        Some(f)
    } else {
        None
    };
    let limit = if LONG_LIVED.contains(&scenario.as_str()) {
        115
    } else {
        25
    };
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(limit));
        std::process::exit(0);
    });
    if scenario == "banner" {
        println!("fake-acp fixture banner (not JSON)");
        let _ = std::io::stdout().flush();
    }
    if scenario == "not_acp" {
        println!("usage: wefton-fake-acp [scenario]  (this is not an ACP agent)");
        println!("用法：wefton-fake-acp [情境]（本程式不是 ACP 代理程式）");
        let _ = std::io::stdout().flush();
        std::process::exit(2);
    }
    let trace = env_non_empty(&["WEFTON_FAKE_ACP_TRACE", "FAKE_ACP_TRACE"])
        .map(std::path::PathBuf::from)
        .or_else(|| {
            argv.iter().find_map(|arg| {
                arg.strip_prefix("trace=")
                    .filter(|path| !path.is_empty())
                    .map(std::path::PathBuf::from)
            })
        });
    let mut fake = Fake {
        scenario,
        agent_name,
        argv,
        paths,
        // Never used twice, like a real program's: in a sandbox every process
        // has the same number.
        session: format!("{}-{:x}", std::process::id(), nanos()),
        config: Vec::new(),
        session_new: None,
        pending_prompt: None,
        authenticated: false,
        trace,
    };
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        fake.handle(&msg);
    }
}

#[test]
fn work_markers_require_prompt_text_and_a_session_directory() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake {
        scenario: "writes_change".into(),
        session: "test".into(),
        agent_name: String::new(),
        argv: vec![],
        paths: vec![],
        config: vec![],
        session_new: None,
        pending_prompt: None,
        authenticated: false,
        trace: None,
    };
    for params in [json!({}), json!({"cwd":""}), json!({"cwd":"."})] {
        fake.session_new = Some(params);
        assert!(fake.work_dir().is_none());
    }
    fake.handle(&json!({"method":"session/new","id":1,"params":{"cwd":dir.path()}}));
    let prompt = |text: &str| {
        json!({"method":"session/prompt","id":2,"params":{
            "_meta":{"note":"rehearsal-word-bad handwork-write-meta"},
            "prompt":[{"type":"resource","text":"rehearsal-word-ff handwork-write-other"},
                      {"type":"text","text":"rehearsal-word-"},
                      {"type":"text","text":text}]
        }})
    };
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    git(&["init", "-q"]);
    fake.handle(&prompt("rehearsal-word-xyz"));
    assert!(!dir.path().join("README.md").exists());
    fake.handle(&prompt("say rehearsal-word-a1B!"));
    assert_eq!(
        git(&["show", "HEAD:README.md"]),
        b"hello rehearsal-word-a1B\n"
    );
    let head = git(&["rev-parse", "HEAD"]);
    fake.handle(&prompt("say rehearsal-word-a1B!"));
    assert_eq!(git(&["rev-parse", "HEAD"]), head);
    // Interrupted after the append, with other work already staged.
    std::fs::write(dir.path().join("other.txt"), "pending").unwrap();
    git(&["add", "other.txt"]);
    let interrupted = b"hello rehearsal-word-a1B\nhello rehearsal-word-02\n";
    std::fs::write(dir.path().join("README.md"), interrupted).unwrap();
    fake.handle(&prompt("say rehearsal-word-02"));
    assert_eq!(git(&["show", "HEAD:README.md"]), interrupted);
    assert_eq!(git(&["diff", "--cached", "--name-only"]), b"other.txt\n");
    fake.handwork_work(&Fake::work_text(
        &prompt("handwork-write-ok handwork-commit-test")["params"],
    ));
    assert!(git(&["show", "HEAD:README.md"]).ends_with(b"half work test\n"));
    assert_eq!(git(&["diff", "--cached", "--name-only"]), b"other.txt\n");
    for (name, expected) in [("other", false), ("meta", false), ("ok", true)] {
        assert_eq!(
            dir.path().join(format!("handwork-{name}.txt")).exists(),
            expected
        );
    }
}

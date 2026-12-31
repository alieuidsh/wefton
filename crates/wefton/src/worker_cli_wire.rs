use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

pub const HOST_FLAG: &str = "--wefton-worker-task-host";
pub const MAX_REQUEST: usize = 64 * 1024;
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const MAX_REPLY_RESPONSE: usize =
    wefton_feature_ports::messages::reply_evidence::MAX_BYTES + 4096;

pub fn is_reply(args: &[String]) -> bool {
    args.first().is_some_and(|arg| arg == "task") && args.get(1).is_some_and(|arg| arg == "reply")
}

pub fn response_limit(args: &[String]) -> usize {
    if is_reply(args) {
        MAX_REPLY_RESPONSE
    } else {
        MAX_RESPONSE
    }
}
/// The environment entry that names the channel's callback endpoint (a Unix
/// socket path on Linux, a named pipe on Windows) for the host helper.
pub const CALLBACK_ENV: &str = "WEFTON_WORKER_CLI_CALLBACK";
/// First byte of a callback reply: the admitted request ran.
pub const CALLBACK_OK: u8 = 0;
/// First byte of a callback reply: nothing ran. Any other byte but
/// [`CALLBACK_OK`] refuses the same way: the helper never executes, so an
/// unknown callback answer runs nothing.
pub const CALLBACK_REFUSED: u8 = 1;
/// Random bytes in one callback nonce, hex-encoded on the wire.
pub const NONCE_BYTES: usize = 32;

/// A fresh callback nonce: 256 random bits as hex. The server keeps the live
/// ones only; a helper proves it was started by the server by presenting one
/// together with the process id the server spawned for it.
pub fn mint_nonce() -> String {
    let secret: [u8; NONCE_BYTES] = rand::random();
    secret.iter().map(|byte| format!("{byte:02x}")).collect()
}
pub const TIMEOUT: Duration = Duration::from_secs(310);
pub const REFUSED: &str = "worker_task_refused: Worker task command refused / 工人任務指令遭拒";
pub const REFUSED_PREFIX: &[u8] = b"worker_task_refused:";
/// The refusal line for a worker-channel token reason (one line, English then Chinese).
pub fn token_refusal(reason: &str) -> &'static str {
    match reason {
        "worker_token_expired" => {
            "worker_token_expired: the worker token's turn has ended / 工人權杖所屬的回合已結束"
        }
        "worker_token_scope" => {
            "worker_token_scope: a worker token admits worker commands only (task show/precheck/report, project memory, context show) / 工人權杖只能用於工人指令（task show/precheck/report、project memory、context show）"
        }
        _ => {
            "worker_token_invalid: the worker token does not belong to this turn / 工人權杖不屬於此回合"
        }
    }
}

/// Reads one length-prefixed frame of at most `cap` bytes.
pub fn read_frame(stream: &mut impl Read, cap: usize) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > cap {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Writes one length-prefixed frame.
pub fn write_frame(stream: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(bytes)?;
    stream.flush()
}

pub const UNAVAILABLE: &str =
    "worker_task_unavailable: Host task service unavailable / 主機任務服務無法使用";

/// Largest retrieval request the channel carries: the guest names a
/// verb plus a small JSON query object, never data locations.
pub const MAX_RETRIEVAL_REQUEST: usize = 8 * 1024;

/// Whether these words are a decision of the running turn. Their values are
/// not checked here: the host answers a wrong one with what is allowed.
pub fn is_turn_command(args: &[String]) -> bool {
    matches!(
        (
            args.first().map(String::as_str),
            args.get(1).map(String::as_str)
        ),
        (Some("review"), Some("verdict"))
            | (Some("dispatch"), Some("decide"))
            | (Some("task"), Some("ask"))
    )
}

pub fn valid_request(args: &[String]) -> bool {
    if args.is_empty() || args.iter().any(|arg| arg.contains('\0')) {
        return false;
    }
    if is_turn_command(args) {
        return true;
    }
    // One message of a tool server's protocol: ["tool-server", server, message].
    // (`mcp` is the built-in tool server's own command and stays local.)
    if args[0] == "tool-server" {
        return args.len() == 3 && !args[1].is_empty() && args[1].len() <= 64;
    }
    match args[0].as_str() {
        "task" => valid_task_request(args),
        "project" => valid_project_memory_request(args),
        "context" => valid_context_memory_request(args) || valid_context_role_request(args),
        "docs-query" => valid_docs_query_request(args),
        "library-status" => args.len() == 1,
        // The caller names nothing: the host answers with the role it
        // pinned for this session when the sandbox was launched.
        "agent-role" => args.len() == 1,
        // One retrieval route for the four typed verbs. The JSON body
        // carries the verb plus semantic query knobs only; the host
        // pins the role, project, index, and worktree from the session
        // and parses the body strictly before doing anything.
        "retrieval" => {
            args.len() == 2 && args[1].len() <= MAX_RETRIEVAL_REQUEST && args[1].starts_with('{')
        }
        _ => false,
    }
}

/// Read-only library channel routes. The caller never names a scope,
/// project, or data dir: the host pins all three from the session, so no
/// scope, cursor, or path trick can widen what the agent may read.
fn valid_docs_query_request(args: &[String]) -> bool {
    let Some(query) = args.get(1) else {
        return false;
    };
    if query.is_empty() || query.len() > 1024 {
        return false;
    }
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                let Some(value) = args.get(i + 1) else {
                    return false;
                };
                if !matches!(value.as_str(), "hybrid" | "keyword" | "vector") {
                    return false;
                }
                i += 2;
            }
            "--library" => {
                let Some(value) = args.get(i + 1) else {
                    return false;
                };
                if !valid_id(value) {
                    return false;
                }
                i += 2;
            }
            // `--scope`, `--project`, `--data-dir`, and anything unknown
            // are refused: the host locks the scope to the session.
            _ => return false,
        }
    }
    true
}

fn valid_task_request(args: &[String]) -> bool {
    check_task_request(args).is_ok()
}

/// The task words and flags admitted by both ends of the channel. An error
/// identifies the refused word, or the preceding word when a value is missing.
fn check_task_request(args: &[String]) -> Result<(), usize> {
    let operation = args.get(1).ok_or(0_usize)?.as_str();
    if operation == "precheck" {
        return check_precheck_request(args);
    }
    if operation == "reply" {
        return check_reply_request(args);
    }
    if !matches!(operation, "show" | "report") {
        return Err(1);
    }
    let id = args.get(2).ok_or(1_usize)?;
    if !valid_id(id) {
        return Err(2);
    }
    let mut idx = 3;
    while idx < args.len() {
        let flag = args[idx].as_str();
        if flag == "--json" {
            idx += 1;
            continue;
        }
        // `task report --help` names the final line; the host answers it
        // without touching the store.
        if operation == "report" && flag == "--help" {
            idx += 1;
            continue;
        }
        // The in-channel help prints `--project`: a bound worker that
        // repeats its own project is admitted. The host pins every
        // request to the scope's project and refuses a foreign one, so
        // the flag widens nothing.
        if flag == "--project" {
            let value = args.get(idx + 1).ok_or(idx)?;
            if value.starts_with("--") || !valid_id(value) {
                return Err(idx);
            }
            idx += 2;
            continue;
        }
        // `show` admits `--actor` like `report`: the guide teaches
        // `task show <id> --project <id> --actor <actor>`. The host pins
        // it to the bound actor (`worker_request_allowed`, the channel
        // `permit`), so a foreign claim is refused there, never here.
        let allowed = operation == "report"
            && matches!(
                flag,
                "--summary" | "--artifact" | "--check" | "--actor" | "--owner-epoch"
            )
            || operation == "show" && flag == "--actor";
        if !allowed {
            return Err(idx);
        }
        let value = args.get(idx + 1).ok_or(idx)?;
        if value.is_empty() || value.starts_with("--") {
            return Err(idx);
        }
        idx += 2;
    }
    Ok(())
}

/// `task reply <turn> --project <project>`: the scoped reply channel's
/// request shape, one turn and its project, nothing else.
fn check_reply_request(args: &[String]) -> Result<(), usize> {
    let id = args.get(2).ok_or(1_usize)?;
    if !valid_id(id) {
        return Err(2);
    }
    if args.get(3).map(String::as_str) != Some("--project") {
        return Err(3);
    }
    let project = args.get(4).ok_or(3_usize)?;
    if !valid_id(project) {
        return Err(4);
    }
    if args.len() != 5 {
        return Err(5);
    }
    Ok(())
}

fn check_precheck_request(args: &[String]) -> Result<(), usize> {
    let mut idx = 2;
    let mut has_id = false;
    if let Some(candidate) = args.get(idx)
        && !candidate.starts_with('-')
    {
        if !valid_id(candidate) {
            return Err(idx);
        }
        has_id = true;
        idx += 1;
    }
    let mut has_json = false;
    while idx < args.len() {
        let flag = args[idx].as_str();
        if flag == "--json" {
            has_json = true;
            idx += 1;
            continue;
        }
        let value = args.get(idx + 1).ok_or(idx)?;
        if value.is_empty() || value.starts_with("--") {
            return Err(idx);
        }
        let ok = match flag {
            "--project" => valid_id(value),
            "--actor" => true,
            "--tip" => value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()),
            "--version" => value.parse::<u64>().is_ok_and(|v| v > 0),
            "--key" => {
                !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
            }
            _ => false,
        };
        if !ok {
            return Err(idx);
        }
        idx += 2;
    }
    if has_id || has_json { Ok(()) } else { Err(1) }
}

pub fn valid_request_with_optional_positional(args: &[String]) -> bool {
    valid_request(args)
}

pub fn valid_integrator_request(args: &[String]) -> bool {
    if args.len() < 3
        || args[0] != "review"
        || args[1] != "integrate"
        || args.iter().any(|arg| arg.contains('\0'))
    {
        return false;
    }
    let mut idx = 2;
    let mut has_json = false;
    while idx < args.len() {
        let flag = args[idx].as_str();
        if flag == "--json" {
            has_json = true;
            idx += 1;
            continue;
        }
        let Some(value) = args.get(idx + 1) else {
            return false;
        };
        if value.is_empty() || value.starts_with("--") || value.chars().any(char::is_control) {
            return false;
        }
        let ok = match flag {
            "--project" => valid_id(value),
            "--actor" => value.len() <= 160,
            _ => false,
        };
        if !ok {
            return false;
        }
        idx += 2;
    }
    has_json
}

pub fn valid_channel_request(args: &[String]) -> bool {
    valid_request_with_optional_positional(args) || valid_integrator_request(args)
}

/// A bounded, scrubbed sentence for a refused request. Echo only the rejected
/// word (or the command on a scope refusal), never option values or task data.
/// A refused `task show` or `task report` names the shape that works.
pub fn request_refusal(args: &[String]) -> String {
    let invalid = args
        .iter()
        .position(|word| word.contains('\0'))
        .or_else(|| {
            (args.first().map(String::as_str) == Some("task"))
                .then(|| check_task_request(args).err())
                .flatten()
        });
    let word = invalid
        .and_then(|index| args.get(index).map(String::as_str))
        .or_else(|| crate::channel_permission::command_of(args))
        .or_else(|| args.first().map(String::as_str))
        .unwrap_or("<missing command>");
    let scrubbed = wefton_foundation::redact::scrub_args(&[word.to_owned()]);
    let word: String = scrubbed[0].chars().take(128).collect();
    let mut out = format!(
        "worker_task_refused: The worker channel refused {word:?}; use only admitted commands and flags. / 工人通道拒絕此指令或旗標。\n"
    );
    if args.first().map(String::as_str) == Some("task")
        && matches!(args.get(1).map(String::as_str), Some("show" | "report"))
    {
        out.push_str(
            "Check your assignment with `wefton task show <task-id> --json`, and end your turn with `TASK_REPORT <task-id>: <status> <summary>` (COMPLETE when done, PARTIAL while work remains). / 用 `wefton task show <任務> --json` 確認指派，並以 `TASK_REPORT <任務>: <狀態> <摘要>` 作結（完成用 COMPLETE，未完成用 PARTIAL）。\n",
        );
    }
    out
}

fn valid_digits(value: &str) -> bool {
    !value.is_empty() && value.len() <= 16 && value.bytes().all(|b| b.is_ascii_digit())
}

fn valid_project_memory_request(args: &[String]) -> bool {
    let [project, memory, action, rest @ ..] = args else {
        return false;
    };
    if project != "project" || memory != "memory" {
        return false;
    }
    match action.as_str() {
        "list" => valid_memory_read_options(rest, false),
        "add" => valid_memory_add_options(rest),
        // `remove` stays host-only.
        _ => false,
    }
}

fn valid_context_memory_request(args: &[String]) -> bool {
    let [context, show, rest @ ..] = args else {
        return false;
    };
    if context != "context" || show != "show" {
        return false;
    }
    valid_memory_read_options(rest, true)
}

/// A worker's on-demand L2 fetch for a recorded mod: the host serves the
/// task's mod page. The bare `context show --role <role>` form stays local
/// (built-in) and never reaches the channel.
fn valid_context_role_request(args: &[String]) -> bool {
    let [context, show, rest @ ..] = args else {
        return false;
    };
    if context != "context" || show != "show" {
        return false;
    }
    let mut saw_role = false;
    let mut saw_task = false;
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        if arg == "--json" {
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--role=") {
            if !is_role(val) {
                return false;
            }
            saw_role = true;
            i += 1;
        } else if arg == "--role" {
            let Some(val) = rest.get(i + 1) else {
                return false;
            };
            if !is_role(val) {
                return false;
            }
            saw_role = true;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--task=") {
            if !valid_id(val) {
                return false;
            }
            saw_task = true;
            i += 1;
        } else if arg == "--task" {
            let Some(val) = rest.get(i + 1) else {
                return false;
            };
            if !valid_id(val) {
                return false;
            }
            saw_task = true;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--offset=") {
            if !valid_digits(val) {
                return false;
            }
            i += 1;
        } else if arg == "--offset" {
            let Some(val) = rest.get(i + 1) else {
                return false;
            };
            if !valid_digits(val) {
                return false;
            }
            i += 2;
        } else {
            return false;
        }
    }
    saw_role && saw_task
}

fn is_role(value: &str) -> bool {
    matches!(
        value,
        "worker" | "engineer" | "reviewer" | "researcher" | "dispatcher"
    )
}

fn valid_memory_read_options(options: &[String], require_memory_flag: bool) -> bool {
    let mut saw_memory = !require_memory_flag;
    let mut i = 0;
    while i < options.len() {
        let arg = options[i].as_str();
        if arg == "--json" {
            i += 1;
        } else if require_memory_flag && arg == "--memory" {
            saw_memory = true;
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--project=") {
            if !valid_id(val) {
                return false;
            }
            i += 1;
        } else if arg == "--project" {
            let Some(val) = options.get(i + 1) else {
                return false;
            };
            if !valid_id(val) {
                return false;
            }
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--offset=") {
            if !valid_digits(val) {
                return false;
            }
            i += 1;
        } else if arg == "--offset" {
            let Some(val) = options.get(i + 1) else {
                return false;
            };
            if !valid_digits(val) {
                return false;
            }
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--max-bytes=") {
            if !valid_digits(val) {
                return false;
            }
            i += 1;
        } else if arg == "--max-bytes" {
            let Some(val) = options.get(i + 1) else {
                return false;
            };
            if !valid_digits(val) {
                return false;
            }
            i += 2;
        } else {
            return false;
        }
    }
    saw_memory
}

fn valid_memory_add_options(options: &[String]) -> bool {
    let mut has_text = false;
    let mut i = 0;
    while i < options.len() {
        let arg = options[i].as_str();
        if arg == "--json" {
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--project=") {
            if !valid_id(val) {
                return false;
            }
            i += 1;
        } else if arg == "--project" {
            let Some(val) = options.get(i + 1) else {
                return false;
            };
            if !valid_id(val) {
                return false;
            }
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--text=") {
            if val.trim().is_empty() {
                return false;
            }
            has_text = true;
            i += 1;
        } else if arg == "--text" {
            let Some(val) = options.get(i + 1) else {
                return false;
            };
            if val.trim().is_empty() {
                return false;
            }
            has_text = true;
            i += 2;
        } else if arg.starts_with("--") {
            // Refuses `--actor`, `--data-dir`, and any unknown option in worker mode.
            return false;
        } else {
            if !arg.trim().is_empty() {
                has_text = true;
            }
            i += 1;
        }
    }
    has_text
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

#[cfg(unix)]
fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

#[cfg(unix)]
fn read_exact(socket: &mut UnixStream, mut bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        socket.set_read_timeout(Some(remaining(deadline)?))?;
        match socket.read(bytes) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => bytes = &mut bytes[n..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn read(socket: &mut UnixStream, cap: usize, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    read_exact(socket, &mut len, deadline)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > cap {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    read_exact(socket, &mut bytes, deadline)?;
    Ok(bytes)
}

#[cfg(unix)]
pub fn write(socket: &mut UnixStream, bytes: &[u8], deadline: Instant) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    for mut part in [&len.to_be_bytes()[..], bytes] {
        while !part.is_empty() {
            socket.set_write_timeout(Some(remaining(deadline)?))?;
            match socket.write(part) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => part = &part[n..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn reply_channel_accepts_only_the_printed_shape() {
        let reply = ["task", "reply", "turn_1", "--project", "project_1"];
        let args = reply.map(str::to_owned);
        assert!(valid_channel_request(&args));
        assert_eq!(response_limit(&args), MAX_REPLY_RESPONSE);
        assert_eq!(
            response_limit(&["task".into(), "show".into()]),
            MAX_RESPONSE
        );
        for claim in [
            ["--actor", "human:owner"],
            ["--data-dir", "/tmp"],
            ["--project", "foreign"],
        ] {
            let mut spoofed = args.to_vec();
            spoofed.extend(claim.map(str::to_owned));
            assert!(!valid_channel_request(&spoofed));
        }
    }

    #[test]
    fn callback_nonces_are_unique_hex() {
        let (first, second) = (mint_nonce(), mint_nonce());
        assert_eq!(first.len(), NONCE_BYTES * 2);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn task_json_forms_share_the_channel_gate() {
        for args in [
            v(&["task", "show", "task_1", "--json"]),
            v(&["task", "report", "task_1", "--json"]),
            v(&[
                "task",
                "report",
                "task_1",
                "--json",
                "--summary",
                "PARTIAL",
                "--json",
                "--actor",
                "agent:me",
                "--owner-epoch",
                "4",
                "--json",
            ]),
            v(&["task", "precheck", "task_1", "--json"]),
            v(&["task", "precheck", "--json"]),
        ] {
            assert!(valid_channel_request(&args), "{args:?}");
            assert!(valid_request_with_optional_positional(&args), "{args:?}");
        }
    }

    #[test]
    fn task_show_and_report_admit_a_project_value_and_refuse_a_bad_one() {
        // The in-channel help prints `--project`: repeating a project id
        // is admitted at the wire. The host still refuses a foreign one.
        for args in [
            v(&["task", "show", "task_1", "--project", "proj_2"]),
            v(&["task", "show", "task_1", "--json", "--project", "proj_2"]),
            v(&["task", "report", "task_1", "--json", "--project", "proj_2"]),
            v(&[
                "task",
                "report",
                "task_1",
                "--summary",
                "COMPLETE done",
                "--project",
                "proj_2",
            ]),
        ] {
            assert!(valid_channel_request(&args), "{args:?}");
            assert!(valid_request_with_optional_positional(&args), "{args:?}");
        }
        for args in [
            v(&["task", "show", "task_1", "--project", "not an id!!"]),
            v(&["task", "report", "task_1", "--project", "--json"]),
            v(&["task", "report", "task_1", "--project"]),
            v(&["task", "report", "task_1", "--summary", "--json"]),
            v(&["task", "report", "task_1", "--json", "--summary"]),
            v(&["task", "report", "task_1", "--summary", "", "--json"]),
        ] {
            assert!(!valid_channel_request(&args), "{args:?}");
        }
    }

    #[test]
    fn task_show_admits_an_actor_value_like_report() {
        // The taught `task show <id> --project <id> --actor <actor>`
        // shape is admitted at the wire; the host pins the actor to
        // the bound one, so only the own actor passes there.
        for args in [
            v(&["task", "show", "task_1", "--actor", "agent:me"]),
            v(&[
                "task",
                "show",
                "task_1",
                "--project",
                "proj_2",
                "--actor",
                "agent:me",
            ]),
            v(&[
                "task",
                "show",
                "task_1",
                "--actor",
                "agent:me",
                "--project",
                "proj_2",
            ]),
            v(&["task", "show", "task_1", "--json", "--actor", "agent:me"]),
        ] {
            assert!(valid_channel_request(&args), "{args:?}");
            assert!(valid_request_with_optional_positional(&args), "{args:?}");
        }
        // `show` takes no report body: only `--actor` joins `--project`.
        for args in [
            v(&["task", "show", "task_1", "--summary", "PARTIAL x"]),
            v(&["task", "show", "task_1", "--owner-epoch", "0"]),
            v(&["task", "show", "task_1", "--actor"]),
            v(&["task", "show", "task_1", "--actor", "--json"]),
        ] {
            assert!(!valid_channel_request(&args), "{args:?}");
        }
    }

    #[test]
    fn task_refusal_names_the_shape_that_works() {
        for args in [
            v(&["task", "show", "task_1", "--data-dir", "/tmp/x"]),
            v(&["task", "report", "task_1", "--data-dir", "/tmp/x"]),
        ] {
            assert!(!valid_channel_request(&args), "{args:?}");
            let refusal = request_refusal(&args);
            assert!(refusal.contains("worker_task_refused"), "{refusal}");
            // ONE road: only the final line is taught, never the command.
            assert!(
                refusal.contains("TASK_REPORT <task-id>: <status> <summary>"),
                "{refusal}"
            );
            assert!(!refusal.contains("wefton task report"), "{refusal}");
            // Values are never echoed.
            assert!(!refusal.contains("/tmp/x"), "{refusal}");
        }
        // Other commands keep the bare refusal.
        let refusal = request_refusal(&v(&["task", "list", "--json"]));
        assert!(refusal.contains("worker_task_refused"), "{refusal}");
        assert!(!refusal.contains("TASK_REPORT"), "{refusal}");
    }

    #[test]
    fn task_report_admits_help_while_show_does_not() {
        for args in [
            v(&["task", "report", "--help"]),
            v(&["task", "report", "task_1", "--help"]),
            v(&[
                "task",
                "report",
                "task_1",
                "--summary",
                "PARTIAL x",
                "--help",
            ]),
        ] {
            assert!(valid_channel_request(&args), "{args:?}");
            assert!(valid_request_with_optional_positional(&args), "{args:?}");
        }
        let args = v(&["task", "show", "task_1", "--help"]);
        assert!(!valid_channel_request(&args), "{args:?}");
    }

    #[test]
    fn task_json_does_not_admit_other_words_or_flags() {
        for operation in ["show", "precheck", "report"] {
            for flag in [
                "--data-dir",
                "--force",
                "--brief-raw",
                "--json=true",
                "-j",
                "--actor=agent:other",
                "--unknown",
                "extra",
                "--bad\0flag",
            ] {
                let args = v(&["task", operation, "task_1", "--json", flag]);
                assert!(!valid_channel_request(&args), "{args:?}");
                let refusal = request_refusal(&args);
                assert!(refusal.contains("worker_task_refused"), "{refusal}");
                assert!(refusal.contains(&format!("{flag:?}")), "{refusal}");
            }
        }
        let args = v(&["task", "list", "--json"]);
        assert!(!valid_channel_request(&args), "{args:?}");
    }

    #[test]
    fn worker_wire_allows_agent_role_query_and_refuses_role_arguments() {
        assert!(valid_request(&v(&["agent-role"])));
        // The caller names no part of the answer.
        assert!(!valid_request(&v(&["agent-role", "researcher"])));
        assert!(!valid_request(&v(&["agent-role", "--role", "worker"])));
    }

    #[test]
    fn worker_wire_allows_one_small_retrieval_body_and_refuses_the_rest() {
        assert!(valid_request(&v(&["retrieval", "{\"tool\":\"search\"}"])));
        assert!(!valid_request(&v(&["retrieval"])));
        assert!(!valid_request(&v(&[
            "retrieval",
            "{\"tool\":\"search\"}",
            "extra"
        ])));
        assert!(!valid_request(&v(&["retrieval", "search"])));
        assert!(!valid_request(&v(&[
            "retrieval",
            &format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_RETRIEVAL_REQUEST))
        ])));
    }

    #[test]
    fn worker_wire_allows_project_memory_list_l2_and_add_and_refuses_actor_and_remove() {
        assert!(valid_request(&v(&["project", "memory", "list"])));
        assert!(valid_request(&v(&[
            "project",
            "memory",
            "list",
            "--project",
            "proj_1",
            "--offset",
            "0",
            "--max-bytes",
            "4096",
            "--json"
        ])));
        assert!(valid_request(&v(&[
            "context",
            "show",
            "--memory",
            "--project",
            "proj_1",
            "--offset",
            "128"
        ])));
        assert!(valid_request(&v(&[
            "project",
            "memory",
            "add",
            "--text",
            "learned fact",
            "--json"
        ])));
        assert!(valid_request(&v(&[
            "project",
            "memory",
            "add",
            "positional",
            "fact"
        ])));

        // Refused in worker mode: --actor, remove, --data-dir, context show without --memory.
        assert!(!valid_request(&v(&[
            "project",
            "memory",
            "add",
            "--actor",
            "human:lead",
            "--text",
            "spoof"
        ])));
        assert!(!valid_request(&v(&[
            "project",
            "memory",
            "add",
            "--actor=human:lead",
            "--text",
            "spoof"
        ])));
        assert!(!valid_request(&v(&[
            "project", "memory", "remove", "mem_1"
        ])));
        assert!(!valid_request(&v(&[
            "project",
            "memory",
            "list",
            "--data-dir",
            "/tmp"
        ])));
        assert!(!valid_request(&v(&[
            "context",
            "show",
            "--project",
            "proj_1"
        ])));
    }

    #[test]
    fn worker_wire_refuses_desktop_entirely() {
        // Desktop runs locally inside the sandbox; no shape is routable.
        for shape in [
            vec!["desktop"],
            vec!["desktop", "start"],
            vec!["desktop", "start", "--json"],
            vec!["desktop", "tree"],
            vec!["desktop", "find", "submit"],
            vec!["desktop", "act", "e1@4", "click"],
            vec!["desktop", "shot", "--json"],
            vec!["desktop", "stop"],
        ] {
            assert!(!valid_request(&v(&shape)), "{shape:?}");
        }
    }

    #[test]
    fn worker_wire_admits_only_its_own_task_l2_fetch_and_no_mod_choice() {
        // A sandboxed agent can never choose or change a mod.
        for args in [
            vec!["mod", "list"],
            vec!["mod", "check", "folder"],
            vec!["mod", "copy", "builtin", "folder"],
            vec!["mod", "use", "mine"],
        ] {
            assert!(!valid_request(&v(&args)), "{args:?}");
        }
        // Its own task's L2 fetch goes to the host; anything wider is refused.
        assert!(valid_request(&v(&[
            "context", "show", "--role", "worker", "--task", "task_1"
        ])));
        assert!(valid_request(&v(&[
            "context",
            "show",
            "--role=reviewer",
            "--task=task_1",
            "--offset",
            "8",
            "--json"
        ])));
        assert!(!valid_request(&v(&["context", "show", "--role", "worker"])));
        assert!(!valid_request(&v(&[
            "context",
            "show",
            "--role",
            "worker",
            "--task",
            "task_1",
            "--project",
            "p1"
        ])));
        assert!(!valid_request(&v(&[
            "context", "show", "--role", "worker", "--task", "task_1", "--memory"
        ])));
        assert!(!valid_request(&v(&[
            "context", "show", "--role", "leader", "--task", "task_1"
        ])));
    }
}

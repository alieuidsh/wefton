use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::Instant;
use wefton::worker_cli_wire as wire;
use wefton_isolation_backends::worker_cli_mount::SOCKET;

pub(crate) fn run(args: &[String]) -> Option<ExitCode> {
    // Channel wire routes ride the channel to the host (which gates them
    // by the role it bound at launch). In a channel sandbox a command of a
    // session-scoped group that is not wire-shaped runs locally only when it
    // needs no session (help, the standalone role read); the rest is
    // refused so it never acts on the sandbox's throwaway data dir.
    if wefton_cli::sandbox_role::channel_present()
        && args.first().is_some_and(|arg| arg == "red-list")
    {
        return Some(refusal(
            "red_list_sandbox_refused: red-list cannot be used inside a sandbox or worker session; run this command on the host as a human or the controlling leader / 無法在沙盒或工人模式中使用 red-list；請在主機上由人類或控制中的領導代理執行此指令",
        ));
    }
    #[cfg(target_os = "linux")]
    if wefton_cli::sandbox_role::channel_present() && asks_for_the_browser(args) {
        if !wefton::browser_embedded::embedded() {
            return Some(refusal(NO_BROWSER_HERE));
        }
        let mut reply = Vec::new();
        return Some(
            match wefton::browser_embedded::in_agent_sandbox(args, &mut reply) {
                Ok(code)
                    if wefton_foundation::redact::RedactingWriter::new(io::stdout())
                        .write_all(&reply)
                        .is_ok() =>
                {
                    ExitCode::from(wefton_cli::cli_output::exit_code(code) as u8)
                }
                Ok(_) => refusal(wire::UNAVAILABLE),
                Err(message) => refusal(&message),
            },
        );
    }
    // Desktop stays in the sandbox. The turn supervisor handles startup
    // on its own socket, without involving the host channel.
    if wefton_cli::sandbox_role::channel_present()
        && let Some(local) = desktop_local_args(args)
    {
        return Some(run_desktop_local(&local));
    }
    if args.first().is_some_and(|arg| arg == wire::HOST_FLAG) {
        return Some(match crate::worker_host::dispatch_host(&args[1..]) {
            Ok(code) => code,
            Err(()) => refusal(wire::REFUSED),
        });
    }
    if let [word, server] = args
        && word == "mcp-bridge"
        && wefton_cli::sandbox_role::channel_present()
    {
        return Some(bridge(server));
    }
    if let Some(usage) = wefton::turn_commands::usage(args) {
        if args.iter().any(|arg| arg == "--help" || arg == "-h") {
            wefton_foundation::println_clean!("usage: {usage}");
            return Some(ExitCode::SUCCESS);
        }
        if !wefton_cli::sandbox_role::channel_present() {
            return Some(refusal(wefton::turn_commands::OUTSIDE));
        }
    }
    if wire::valid_channel_request(args) && wefton_cli::sandbox_role::channel_present() {
        let is_decision = wire::is_turn_command(args);
        let is_precheck = args.get(1).map(String::as_str) == Some("precheck");
        let is_integrate = args.first().map(String::as_str) == Some("review")
            && args.get(1).map(String::as_str) == Some("integrate");
        return Some(match request(args) {
            Ok(bytes) if wire::is_reply(args) => match bytes.split_first() {
                Some((&wire::CALLBACK_OK, output)) if write_output(output) => ExitCode::SUCCESS,
                Some((_, reason)) if !reason.is_empty() => {
                    refusal(String::from_utf8_lossy(reason).trim_end())
                }
                _ => refusal(wire::REFUSED),
            },
            Ok(bytes) if bytes.starts_with(wire::REFUSED_PREFIX) => {
                refusal(String::from_utf8_lossy(&bytes).trim_end())
            }
            Ok(bytes) if bytes.starts_with(wefton::worker_serve::LATE_PREFIX) => {
                refusal(String::from_utf8_lossy(&bytes).trim_end())
            }
            Ok(bytes) if (is_precheck || is_integrate || is_decision) && bytes.len() >= 2 => {
                let exit = bytes[0];
                if wefton::agent_output::write_reply(args, &bytes[1..]).is_ok() {
                    ExitCode::from(exit)
                } else {
                    refusal(wire::REFUSED)
                }
            }
            Ok(bytes)
                if !bytes.is_empty() && wefton::agent_output::write_reply(args, &bytes).is_ok() =>
            {
                ExitCode::SUCCESS
            }
            Ok(_) => refusal(&wire::request_refusal(args)),
            Err(error) if is_decision && error.kind() == io::ErrorKind::InvalidInput => {
                refusal(&error.to_string())
            }
            Err(_) => refusal(wire::UNAVAILABLE),
        });
    }
    // The channel's presence never takes the wall away: session-scoped
    // groups not forwarded above are refused with `wire::REFUSED`, and
    // anything else that is not local falls back to `CHANNELED_SANDBOX_REFUSED_EN`.
    // Help (`help`, `-h`), version (`-v`, `--version`, `version`) as the
    // first argument, `--help`, and the commands that run locally inside a
    // sandbox (the read verbs, mcp, login, session, doctor — the same set
    // the dispatch wall keeps) fall through to dispatch.
    if wefton_cli::sandbox_role::channel_present()
        && let Some(message) = channel_entry_refusal(args)
    {
        return Some(refusal(&message));
    }
    None
}

/// Refusal message when `args` must be refused by the channel entry instead
/// of falling through to local dispatch. `help`, `-h`, `-v` and `--version`
/// skip the refusal only as the first argument; `--help` skips anywhere.
fn channel_entry_refusal(args: &[String]) -> Option<String> {
    if session_group_refused(args) {
        return Some(wire::request_refusal(args));
    }
    if non_channel_refused(args) {
        return Some(format!(
            "{} worker_sandbox_refused: {} / {}",
            wire::request_refusal(args).trim_end(),
            wefton_cli::cli_dispatch::CHANNELED_SANDBOX_REFUSED_EN,
            wefton_cli::cli_dispatch::CHANNELED_SANDBOX_REFUSED_ZH,
        ));
    }
    None
}

fn session_group_refused(args: &[String]) -> bool {
    args.first().is_some_and(|group| {
        matches!(group.as_str(), "task" | "project" | "context")
            || (group == "review" && args.get(1).is_some_and(|arg| arg == "integrate"))
    }) && !args.iter().any(|arg| arg == "--help")
        && !wefton::context_l2::is_standalone_role_l2_request(args)
}

fn non_channel_refused(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    if matches!(
        first.as_str(),
        "help" | "-h" | "-v" | "--help" | "--version" | "version"
    ) || wefton_cli::cli_dispatch::local_in_sandbox(first)
    {
        return false;
    }
    !args.iter().any(|arg| arg == "--help")
}

/// The relay a coding tool starts as "the tool server": each line goes to the
/// host, which checks it and answers; the server itself runs beside this
/// sandbox.
fn bridge(server: &str) -> ExitCode {
    use std::io::BufRead as _;
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let mut reply = match request(&["tool-server".to_owned(), server.to_owned(), line]) {
            Ok(reply) => reply,
            Err(_) => return refusal(wire::UNAVAILABLE),
        };
        if reply.is_empty() {
            continue;
        }
        reply.push(b'\n');
        let mut out = io::stdout();
        if out.write_all(&reply).and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}

fn write_output(bytes: &[u8]) -> bool {
    let mut out = wefton::agent_output::stdout(false);
    out.write_all(bytes).and_then(|()| out.flush()).is_ok()
}

/// A program without the built-in browser says so and does nothing else.
const NO_BROWSER_HERE: &str = "error: this wefton was built without its browser, so wefton browser does nothing in an agent's sandbox. (reason=browser_not_built_in) / 這個 wefton 沒有內建瀏覽器，代理的沙盒內不能使用 wefton browser。";

/// A browser verb, not a request for its help.
fn asks_for_the_browser(args: &[String]) -> bool {
    args.first().is_some_and(|group| group == "browser")
        && !args.iter().any(|arg| arg == "--help" || arg == "-h")
}

fn refusal(message: &str) -> ExitCode {
    wefton_foundation::eprintln_clean!("{message}");
    ExitCode::FAILURE
}

/// Longest findings text; the whole request has to fit into
/// [`wire::MAX_REQUEST`].
const MAX_FINDINGS: u64 = 48 * 1024;

/// Where a verdict's findings come from: a file of this sandbox, or `-`.
fn findings_source(args: &[String]) -> Option<&str> {
    if !wire::is_turn_command(args) || args[0] != "review" {
        return None;
    }
    let at = args.iter().position(|arg| arg == "--findings");
    at.and_then(|at| args.get(at + 1))
        .map(String::as_str)
        .or_else(|| args.iter().find_map(|arg| arg.strip_prefix("--findings=")))
}

/// Reads the findings here, inside the sandbox: the host opens no path an
/// agent names.
fn findings(from: &str) -> io::Result<String> {
    let bad = |why: String| io::Error::new(io::ErrorKind::InvalidInput, why);
    let source: Box<dyn Read> = if from == "-" {
        Box::new(io::stdin().lock())
    } else {
        let file = std::fs::File::open(from).map_err(|error| {
            bad(format!(
                "not recorded: the findings file {from} cannot be read ({error}) / 無法讀取檢查結果檔案"
            ))
        })?;
        Box::new(file)
    };
    let mut text = String::new();
    source
        .take(MAX_FINDINGS + 1)
        .read_to_string(&mut text)
        .map_err(|error| {
            bad(format!(
                "not recorded: the findings are not readable text ({error}) / 檢查結果不是可讀文字"
            ))
        })?;
    if text.len() as u64 > MAX_FINDINGS {
        return Err(bad(format!(
            "not recorded: the findings are longer than {MAX_FINDINGS} bytes; shorten them / 檢查結果過長，請精簡"
        )));
    }
    Ok(text)
}

fn request(args: &[String]) -> io::Result<Vec<u8>> {
    use rustix::net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
    };
    let deadline = Instant::now() + wire::TIMEOUT;
    let is_precheck_json = args.get(1).map(String::as_str) == Some("precheck")
        && args.iter().any(|arg| arg == "--json");
    let is_integrate_json = args.first().map(String::as_str) == Some("review")
        && args.get(1).map(String::as_str) == Some("integrate")
        && args.iter().any(|arg| arg == "--json");
    let bytes = if let Some(from) = findings_source(args) {
        serde_json::to_vec(&serde_json::json!({ "args": args, "stdin": findings(from)? }))
            .map_err(io::Error::other)?
    } else if is_precheck_json || is_integrate_json {
        let mut stdin_buf = Vec::new();
        io::stdin()
            .lock()
            .take((wire::MAX_REQUEST + 1) as u64)
            .read_to_end(&mut stdin_buf)?;
        if stdin_buf.len() > wire::MAX_REQUEST {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let stdin_text = String::from_utf8(stdin_buf).map_err(|_| io::ErrorKind::InvalidData)?;
        serde_json::to_vec(&serde_json::json!({
            "args": args,
            "stdin": stdin_text,
        }))
        .map_err(io::Error::other)?
    } else {
        serde_json::to_vec(args).map_err(io::Error::other)?
    };
    if bytes.len() > wire::MAX_REQUEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not recorded: the command is too long / 指令過長",
        ));
    }
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    connect(&fd, &SocketAddrUnix::new(SOCKET)?)?;
    let mut socket = UnixStream::from(fd);
    socket.set_nonblocking(false)?;
    wire::write(&mut socket, &bytes, deadline)?;
    wire::read(
        &mut socket,
        wire::response_limit(args) + usize::from(wire::is_reply(args)),
        deadline,
    )
}

/// Split in-sandbox `desktop` argv into the tail past the group word: the
/// group may sit behind global flags (`wefton --json desktop start`),
/// which ride along so `--json` still applies. `None` means this is not
/// a local-desktop call: no `desktop` group word, the host-dispatch flag
/// first, or `--help`/`-h` before `--` or `--app` (help falls through to the normal
/// dispatch, which prints it with exit 0 like the sibling groups).
fn desktop_local_args(args: &[String]) -> Option<Vec<String>> {
    if args.first().is_some_and(|arg| arg == wire::HOST_FLAG) {
        return None;
    }
    if args
        .iter()
        .take_while(|arg| !matches!(arg.as_str(), "--" | "--app") && !arg.starts_with("--app="))
        .any(|arg| arg == "--help" || arg == "-h")
    {
        return None;
    }
    let mut tail = Vec::new();
    let mut seen_group = false;
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        if !seen_group && arg == "desktop" {
            seen_group = true;
            continue;
        }
        if !seen_group && arg == "--data-dir" {
            // A global flag with a value: keep both so parsing still
            // accepts them, and never read the value as a group word.
            tail.push(arg.clone());
            if let Some(value) = items.next() {
                tail.push(value.clone());
            }
            continue;
        }
        if !seen_group && arg.starts_with('-') {
            tail.push(arg.clone());
            continue;
        }
        if !seen_group {
            return None;
        }
        tail.push(arg.clone());
    }
    seen_group.then_some(tail)
}

/// In-sandbox `desktop`: refuse usage errors exactly like the host (exit
/// 2) before resolving the sandbox roots, then drive the engine.
/// Engine failures render like installed handler failures (`error:
/// <message>` plus the reason-token suffix on stderr, exit 1).
fn run_desktop_local(args: &[String]) -> ExitCode {
    ExitCode::from(desktop_local_code(args))
}

/// The exit status of [`run_desktop_local`] as a plain code so tests can
/// pin it without comparing the opaque [`ExitCode`].
fn desktop_local_code(args: &[String]) -> u8 {
    let rendered = |error: &wefton_foundation::core_error::WeftonError| -> u8 {
        let detail = wefton_cli::cli_output::refusal_detail_suffix(error);
        wefton_foundation::eprintln_clean!("error: {}{detail}", error.message);
        // Host parity (`cli_dispatch`, `main`): a `usage_error` is exit 2,
        // every other failure exit 1.
        let usage = error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
            && matches!(
                error.details.get("reason"),
                Some(wefton_foundation::core_error::JsonValue::String(reason))
                if reason == "usage_error"
            );
        if usage { 2 } else { 1 }
    };
    // Usage first: bad verbs and flags refuse without needing the
    // sandbox mode markers.
    if let Err(error) = wefton::commands::desktop::check_args(args) {
        return rendered(&error);
    }
    let roots = match wefton_desktop::sandbox_roots() {
        Ok(roots) => roots,
        Err(error) => return rendered(&error),
    };
    // The engine's tree and find text is foreign: it leaves through the
    // masking writer, like the channel replies above.
    let mut out = wefton::agent_output::stdout(wefton::agent_output::text_reply(args));
    match wefton::commands::desktop::run_local(args, &roots, &mut out) {
        Ok(code) => wefton_cli::cli_output::exit_code(code) as u8,
        Err(error) => rendered(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn bad_verb_is_usage_error_before_roots() {
        // No sandbox markers exist in the test process, so the roots
        // cannot resolve: exit 2 proves the usage error was decided
        // before the roots were consulted.
        assert_eq!(desktop_local_code(&words(&["nope"])), 2);
        assert_eq!(desktop_local_code(&words(&["find"])), 2);
        assert_eq!(desktop_local_code(&words(&[])), 2);
    }

    #[test]
    fn bad_flag_is_usage_error_before_roots() {
        assert_eq!(desktop_local_code(&words(&["start", "--nope"])), 2);
    }

    #[test]
    fn group_word_may_sit_behind_global_flags() {
        assert_eq!(
            desktop_local_args(&words(&["desktop", "start"])),
            Some(words(&["start"]))
        );
        assert_eq!(
            desktop_local_args(&words(&["--json", "desktop", "start"])),
            Some(words(&["--json", "start"]))
        );
        assert_eq!(
            desktop_local_args(&words(&["--data-dir", "/tmp/x", "desktop", "tree"])),
            Some(words(&["--data-dir", "/tmp/x", "tree"]))
        );
    }

    #[test]
    fn help_and_foreign_routes_fall_through() {
        assert_eq!(
            desktop_local_args(&words(&["desktop", "start", "--help"])),
            None
        );
        assert_eq!(
            desktop_local_args(&words(&["--help", "desktop", "start"])),
            None
        );
        assert_eq!(desktop_local_args(&words(&["desktop", "-h"])), None);
        for app in ["--app", "--app=python3"] {
            let args = words(&["desktop", "start", app, "panel.py", "-h", "--help"]);
            assert_eq!(desktop_local_args(&args).unwrap(), args[1..]);
        }
        assert_eq!(
            desktop_local_args(&words(&["desktop", "act", "e1@4", "type", "--", "--help"])),
            Some(words(&["act", "e1@4", "type", "--", "--help"]))
        );
        assert_eq!(desktop_local_args(&words(&["task", "show"])), None);
        assert_eq!(
            desktop_local_args(&words(&["--json", "task", "show"])),
            None
        );
        assert_eq!(
            desktop_local_args(&words(&[wire::HOST_FLAG, "desktop"])),
            None
        );
        assert_eq!(desktop_local_args(&[]), None);
    }

    #[test]
    fn help_short_flags_skip_refusal_only_as_first_argument() {
        for allowed in [
            words(&["help"]),
            words(&["help", "status"]),
            words(&["-h"]),
            words(&["-v"]),
            words(&["--help"]),
            words(&["--version"]),
            words(&["version"]),
            words(&["status", "--help"]),
            words(&["task", "--help"]),
            words(&["context", "--help"]),
        ] {
            assert!(
                channel_entry_refusal(&allowed).is_none(),
                "should allow {allowed:?}"
            );
        }
        for refused in [
            words(&["status"]),
            words(&["status", "help"]),
            words(&["status", "-h"]),
            words(&["status", "-v"]),
            words(&["status", "--version"]),
            words(&["context", "-h"]),
            words(&["task", "report", "help"]),
            words(&["review", "status", "-v"]),
        ] {
            assert!(
                channel_entry_refusal(&refused).is_some(),
                "should refuse {refused:?}"
            );
        }
    }

    #[test]
    fn refused_task_flag_is_named_at_the_sandbox_entry() {
        let args = words(&["task", "show", "task_1", "--json", "--nope"]);
        let message = channel_entry_refusal(&args).unwrap();
        assert!(message.contains("worker_task_refused"), "{message}");
        assert!(message.contains("--nope"), "{message}");
    }
}

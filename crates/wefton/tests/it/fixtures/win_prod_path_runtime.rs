use std::ffi::c_void;
use std::io::{BufRead, Write};
use std::time::Duration;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn IsProcessInJob(process: *mut c_void, job: *mut c_void, in_job: *mut i32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn IsTokenRestricted(token: *mut c_void) -> i32;
    fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    fn GetTokenInformation(
        token: *mut c_void,
        class: u32,
        data: *mut u32,
        bytes: u32,
        written: *mut u32,
    ) -> i32;
}

struct Confinement {
    app_container: bool,
    in_job: bool,
    restricted: bool,
    integrity: u32,
}

fn confinement() -> Confinement {
    let mut token = std::ptr::null_mut();
    let mut in_job = 0;
    let mut app_container = 0;
    let mut label = [0u32; 32];
    let mut written = 0;
    unsafe {
        let process = GetCurrentProcess();
        assert_ne!(IsProcessInJob(process, std::ptr::null_mut(), &mut in_job), 0);
        assert_ne!(OpenProcessToken(process, 0x0008, &mut token), 0);
        let ok = GetTokenInformation(token, 29, &mut app_container, 4, &mut written);
        assert_ne!(ok, 0);
        let restricted = IsTokenRestricted(token) != 0;
        // TOKEN_MANDATORY_LABEL: a pointer to the label SID; its last sub-authority is the level.
        let ok = GetTokenInformation(token, 25, label.as_mut_ptr(), 128, &mut written);
        CloseHandle(token);
        assert_ne!(ok, 0);
        let sid = *(label.as_ptr() as *const *const u8);
        let count = usize::from(*sid.add(1));
        let integrity = std::ptr::read_unaligned(sid.add(8 + 4 * (count - 1)) as *const u32);
        Confinement {
            app_container: app_container != 0,
            in_job: in_job != 0,
            restricted,
            integrity,
        }
    }
}

/// Whether this process can read each path listed in `probe-paths.txt` (file contents, or a
/// folder listing). Only the outcome is recorded, never the data.
fn probes() -> Vec<bool> {
    let list = std::fs::read_to_string("probe-paths.txt").unwrap_or_default();
    list.lines()
        .filter(|line| !line.is_empty())
        .map(|path| {
            let path = std::path::Path::new(path);
            if path.is_dir() {
                std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
            } else {
                std::fs::read(path).is_ok()
            }
        })
        .collect()
}

/// Runs each `commands.txt` line (tab-separated program and arguments) inside the space and
/// writes `command-<n>.txt` (`exit=<code>` then stderr) and `command-<n>.out` (stdout). A line
/// that starts with `notoken` runs without the turn's worker channel; `oldtoken` runs with the
/// token of the first turn this runtime saw (kept in `first-token.txt`).
fn run_commands() {
    const TOKEN: &str = "WEFTON_TURN_TOKEN";
    if let Ok(token) = std::env::var(TOKEN)
        && std::fs::metadata("first-token.txt").is_err()
    {
        std::fs::write("first-token.txt", token).unwrap();
    }
    let list = std::fs::read_to_string("commands.txt").unwrap_or_default();
    for (index, line) in list.lines().filter(|line| !line.is_empty()).enumerate() {
        let mut parts = line.split('\t').peekable();
        let mode = match parts.peek() {
            Some(&("notoken" | "oldtoken")) => parts.next().unwrap_or_default(),
            _ => "",
        };
        let program = parts.next().unwrap_or_default();
        let mut command = wefton_testkit::command_from(program);
        command.args(parts).stdin(std::process::Stdio::null());
        match mode {
            "notoken" => {
                command.env_remove(TOKEN).env_remove("WEFTON_WORKER_PIPE");
            }
            "oldtoken" => {
                command.env(
                    TOKEN,
                    std::fs::read_to_string("first-token.txt").unwrap_or_default(),
                );
            }
            _ => {}
        }
        let (outcome, stdout) = match command.output() {
            Ok(output) => (
                format!(
                    "exit={}\n{}",
                    output
                        .status
                        .code()
                        .map_or_else(|| "none".to_string(), |code| code.to_string()),
                    String::from_utf8_lossy(&output.stderr)
                ),
                output.stdout,
            ),
            Err(error) => (format!("spawn-error={error}\n"), Vec::new()),
        };
        std::fs::write(format!("command-{index}.txt"), outcome).unwrap();
        std::fs::write(format!("command-{index}.out"), stdout).unwrap();
    }
}

fn trace(line: &str) {
    let mut out = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("runtime-trace.jsonl")
        .unwrap();
    writeln!(out, "{line}").unwrap();
}

fn send(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

fn method_is(line: &str, method: &str) -> bool {
    line.contains(&format!(r#""method":"{method}""#))
}

/// Like the real runtime, a resume answers with the thread it resumes and
/// every new thread gets its own id: the first one in this folder is
/// `runtime-thread`, later ones `runtime-thread-<n>`.
fn thread_id(line: &str) -> String {
    if method_is(line, "thread/resume")
        && let Some(rest) = line.split(r#""threadId":""#).nth(1)
        && let Some(end) = rest.find('"')
    {
        return rest[..end].to_string();
    }
    let started = std::fs::read_to_string("runtime-trace.jsonl")
        .unwrap_or_default()
        .lines()
        .filter(|line| method_is(line, "thread/start"))
        .count();
    match started {
        0 | 1 => "runtime-thread".to_string(),
        n => format!("runtime-thread-{n}"),
    }
}

fn rpc_id(line: &str) -> Option<u64> {
    let rest = line
        .strip_prefix(r#"{"id":"#)
        .or_else(|| line.strip_prefix(r#"{"jsonrpc":"2.0","id":"#))?;
    let end = rest.find(',')?;
    rest[..end].parse().ok()
}

fn main() {
    let argv: Vec<_> = std::env::args().skip(1).collect();
    if argv == ["--version"] {
        println!("codex-cli 0.171.0");
        return;
    }
    if argv == ["--descendant"] {
        std::thread::sleep(Duration::from_secs(90));
        return;
    }
    let cwd = std::env::current_dir().unwrap();
    let cwd = cwd.to_str().unwrap().replace('\\', r#"\\"#);
    let pid = std::process::id();
    let Confinement {
        app_container,
        in_job,
        restricted,
        integrity,
    } = confinement();
    let work_write = std::fs::write("inside.txt", b"allowed").is_ok();
    let outside_write = std::fs::write("../../outside/denied.txt", b"denied").is_ok();
    let probes = probes();
    run_commands();
    let temp = std::env::var("TEMP").unwrap_or_default();
    let temp_write = std::fs::write(std::path::Path::new(&temp).join("probe.tmp"), b"t").is_ok();
    trace(&format!(
        r#"{{"argv":{argv:?},"cwd":"{cwd}","pid":{pid},"app_container":{app_container},"in_job":{in_job},"restricted":{restricted},"integrity":{integrity},"work_write":{work_write},"outside_write":{outside_write},"temp_write":{temp_write},"probes":{probes:?}}}"#
    ));
    let behavior = std::fs::read_to_string("behavior.txt").unwrap_or_default();
    if behavior == "spawn-hang" {
        std::thread::sleep(Duration::from_secs(90));
        return;
    }
    if behavior == "host-exit" {
        let descendant = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .arg("--descendant")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        trace(&format!(r#"{{"descendant":{}}}"#, descendant.id()));
    }
    let mut thread = String::from("runtime-thread");
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let turn = method_is(&line, "turn/start");
        let result: std::borrow::Cow<str> = if method_is(&line, "initialize") {
            if behavior == "missing-stderr" {
                trace(&line);
            }
            r#"{"codexHome":"fixture","platformFamily":"windows","platformOs":"windows","userAgent":"fixture"}"#.into()
        } else if method_is(&line, "account/rateLimits/read") {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            format!(
                r#"{{"rateLimits":{{"limitName":"codex","primary":{{"usedPercent":0,"windowDurationMins":300,"resetsAt":{}}},"secondary":{{"usedPercent":0,"windowDurationMins":10080,"resetsAt":{}}}}}}}"#,
                now + 3600,
                now + 86400,
            ).into()
        } else if method_is(&line, "thread/start") || method_is(&line, "thread/resume") {
            trace(&line);
            thread = if behavior == "duplicate-thread" {
                "runtime-thread".to_string()
            } else {
                thread_id(&line)
            };
            format!(r#"{{"thread":{{"id":"{thread}"}}}}"#).into()
        } else if turn {
            trace(&line);
            match behavior.as_str() {
                "crash" => std::process::exit(37),
                "gated" => {
                    for _ in 0..1_000 {
                        if std::path::Path::new("complete-turn.txt").is_file() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                "hold" => {
                    for _ in 0..12_000 {
                        if std::path::Path::new("complete-turn.txt").is_file() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                "stall" | "host-exit" => {
                    std::thread::sleep(Duration::from_secs(90));
                    return;
                }
                _ => {}
            }
            r#"{"turn":{"id":"runtime-turn"}}"#.into()
        } else {
            "{}".into()
        };
        if let Some(id) = rpc_id(&line) {
            send(&format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#));
        }
        if turn {
            for frame in TURN_FRAMES {
                send(&frame.replace(
                    r#""threadId":"runtime-thread""#,
                    &format!(r#""threadId":"{thread}""#),
                ));
            }
        }
    }
}

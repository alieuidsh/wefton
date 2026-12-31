//! Real-sandbox browser engine tests: the published program (with its
//! built-in Obscura engine) drives open, read, click, snapshot and shot
//! inside bubblewrap, exactly as an agent's `wefton browser` calls do.
//! The engine binary comes from `WEFTON_ENGINE_PROGRAM` (a published
//! build); without it the tests skip, because the main-workspace binary
//! has no engine linked in. With `WEFTON_REQUIRE_REAL_BWRAP=1` a sandbox
//! failure fails the test; it never silently passes.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::path::PathBuf;

fn require_real() -> bool {
    std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1")
}

fn engine_program() -> Option<PathBuf> {
    std::env::var_os("WEFTON_ENGINE_PROGRAM").map(PathBuf::from)
}

fn unique_base(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "wefton-browser-engine-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ))
}

fn skip(what: &str) -> bool {
    if require_real() {
        panic!("real bubblewrap run required but {what}");
    }
    eprintln!("SKIP browser engine test: {what}");
    true
}

/// One sandbox for one test: the engine binary beside the agent's folders,
/// a channel socket stand-in for the launcher, and file pages to open.
/// Every browser call runs in its own session (`setsid`), the way CLIs do.
struct Sandbox {
    base: PathBuf,
}

impl Sandbox {
    fn start(name: &str) -> Option<Sandbox> {
        if engine_program().is_none() {
            // The gate hosts have no engine program: skip there, always.
            // Run with WEFTON_ENGINE_PROGRAM set where the engine is built.
            eprintln!("SKIP browser engine test: no WEFTON_ENGINE_PROGRAM in this run");
            return None;
        }
        let probe = std::process::Command::new("bwrap")
            .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
            .output();
        let usable = probe.is_ok_and(|output| output.status.success());
        if !usable && skip("bubblewrap unusable") {
            return None;
        }
        let base = unique_base(name);
        let _ = std::fs::remove_dir_all(&base);
        for dir in ["work", "tmp", "run", "home", "bin"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        std::fs::copy(engine_program().unwrap(), base.join("bin/wefton")).unwrap();
        std::fs::write(
            base.join("work/index.html"),
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>engine page</title></head>\
             <body><h1>文傳字測驗 engine marker</h1>\
             <p>Hangul check: \u{D55C}\u{AD6D}\u{C5B4}</p>\
             <button id=\"go\" onclick=\"location='page2.html'\">press</button></body></html>",
        )
        .unwrap();
        std::fs::write(
            base.join("work/page2.html"),
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>second</title></head>\
             <body><h1>second page 第二頁</h1></body></html>",
        )
        .unwrap();
        Some(Sandbox { base })
    }

    /// Run one `wefton browser` call in its own session inside the sandbox
    /// and return the parsed JSON reply.
    fn call(&self, args: &[&str], env: &HashMap<String, String>) -> serde_json::Value {
        let script = format!(
            "mkdir -p /run/wefton-worker && touch /run/wefton-worker/cli.sock && cd {} && setsid {} browser {}",
            self.base.join("work").display(),
            self.base.join("bin/wefton").display(),
            args.join(" "),
        );
        let mut command = std::process::Command::new("bwrap");
        command
            .args([
                "--unshare-user",
                "--unshare-net",
                "--unshare-uts",
                "--unshare-ipc",
                "--uid",
                "0",
                "--gid",
                "0",
                "--tmpfs",
                "/",
                "--tmpfs",
                "/tmp",
                "--tmpfs",
                "/run",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
            ])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--ro-bind", "/bin", "/bin"])
            .args(["--ro-bind", "/sbin", "/sbin"])
            .args(["--ro-bind", "/lib", "/lib"])
            .args(["--ro-bind", "/lib64", "/lib64"])
            .args(["--ro-bind", "/etc", "/etc"])
            .arg("--bind")
            .arg(&self.base)
            .arg(&self.base)
            .env("TMPDIR", self.base.join("tmp"))
            .env("XDG_RUNTIME_DIR", self.base.join("run"))
            .env("HOME", self.base.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .envs(env)
            .args(["bash", "-c", &script]);
        let output = command.output().unwrap();
        assert!(
            output.status.success() || !output.stdout.is_empty() || !output.stderr.is_empty(),
            "browser call produced nothing: {args:?}",
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Ok(reply) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
            return reply;
        }
        // A refused call reports on stderr as text: fold it into the same
        // shape the tests assert on.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr
            .rfind("(reason=")
            .and_then(|at| stderr[at + 8..].split(')').next())
            .unwrap_or_default();
        assert!(
            !output.status.success() && stderr.starts_with("error: "),
            "browser call was neither JSON nor a reported refusal: {args:?} stdout={stdout:?} stderr={stderr:?}",
        );
        serde_json::json!({"ok": false, "reason": reason, "message": stderr.trim()})
    }

    /// Like `call`, but feeds `stdin_text` to the browser command (for batch).
    fn call_stdin(
        &self,
        args: &[&str],
        env: &HashMap<String, String>,
        stdin_text: &str,
    ) -> serde_json::Value {
        use std::io::Write;
        use std::process::Stdio;
        let script = format!(
            "mkdir -p /run/wefton-worker && touch /run/wefton-worker/cli.sock && cd {} && setsid {} browser {}",
            self.base.join("work").display(),
            self.base.join("bin/wefton").display(),
            args.join(" "),
        );
        let mut command = std::process::Command::new("bwrap");
        command
            .args([
                "--unshare-user",
                "--unshare-net",
                "--unshare-uts",
                "--unshare-ipc",
                "--uid",
                "0",
                "--gid",
                "0",
                "--tmpfs",
                "/",
                "--tmpfs",
                "/tmp",
                "--tmpfs",
                "/run",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
            ])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--ro-bind", "/bin", "/bin"])
            .args(["--ro-bind", "/sbin", "/sbin"])
            .args(["--ro-bind", "/lib", "/lib"])
            .args(["--ro-bind", "/lib64", "/lib64"])
            .args(["--ro-bind", "/etc", "/etc"])
            .arg("--bind")
            .arg(&self.base)
            .arg(&self.base)
            .env("TMPDIR", self.base.join("tmp"))
            .env("XDG_RUNTIME_DIR", self.base.join("run"))
            .env("HOME", self.base.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .envs(env)
            .args(["bash", "-c", &script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(stdin_text.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Ok(reply) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
            return reply;
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!("batch call was not JSON: {args:?} stdout={stdout:?} stderr={stderr:?}");
    }

    fn session_pid(&self) -> Option<u32> {
        let text = std::fs::read_to_string(
            self.base
                .join("tmp/wefton-browser-agent/browser-control/agent/session.json"),
        )
        .ok()?;
        text.split("\"pid\":")
            .nth(1)?
            .split(|c: char| !c.is_ascii_digit())
            .find(|part| !part.is_empty())?
            .parse()
            .ok()
    }

    /// The engine workers of this sandbox: its binary path names the base,
    /// so other tests' workers never match.
    fn engine_workers(&self) -> Vec<u32> {
        let marker = self.base.to_string_lossy().into_owned();
        tree_with_marker(&marker)
            .into_iter()
            .filter(|pid| cmdline_of(*pid).contains("--wefton-browser-engine"))
            .collect()
    }

    fn ended_reason(&self) -> Option<String> {
        std::fs::read_to_string(
            self.base
                .join("tmp/wefton-browser-agent/browser-control/agent/ended"),
        )
        .ok()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// Host pids whose command line names a marker, plus their descendants.
/// Guest pids read from inside the pid namespace would be namespace-local,
/// so the tree is identified from the host side instead.
fn tree_with_marker(marker: &str) -> Vec<u32> {
    let mut parents: Vec<(u32, u32, String)> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
            .unwrap_or_default();
        parents.push((pid, ppid, cmdline));
    }
    let mut tree: Vec<u32> = parents
        .iter()
        .filter(|(_, _, cmdline)| cmdline.contains(marker))
        .map(|(pid, _, _)| *pid)
        .collect();
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, ppid, _) in &parents {
            if tree.contains(ppid) && !tree.contains(pid) {
                tree.push(*pid);
                grew = true;
            }
        }
    }
    tree
}

fn cmdline_of(pid: u32) -> String {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
        .unwrap_or_default()
}

fn wait_for(mut check: impl FnMut() -> bool, what: &str, secs: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs.max(60));
    while std::time::Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    panic!("timed out waiting for {what}");
}

fn no_env() -> HashMap<String, String> {
    HashMap::new()
}

fn reason_of(reply: &serde_json::Value) -> String {
    reply
        .get("reason")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned()
}

/// Open, read, click, read, and shoot a page with Chinese text: the
/// default snapshot carries the page text, the click lands on the second
/// page, and the PNG shot succeeds (a missing glyph draws its box, never
/// an error).
#[test]
fn real_iso_browser_engine_flow_reads_clicks_and_shoots() {
    let Some(sandbox) = Sandbox::start("flow") else {
        return;
    };
    let env = no_env();
    let opened = sandbox.call(
        &[
            "open",
            &format!("file://{}/work/index.html", sandbox.base.display()),
        ],
        &env,
    );
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    assert!(
        opened
            .get("engine")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .contains("built in"),
        "the sandbox browser is the built-in engine, not a download: {opened}"
    );
    let snap = sandbox.call(&["snap"], &env);
    let items = snap
        .get("items")
        .and_then(|value| value.as_array())
        .unwrap();
    let text: Vec<&str> = items.iter().filter_map(|value| value.as_str()).collect();
    assert!(
        text.iter().any(|line| line.contains("文傳字測驗")),
        "the default snapshot reads the page text: {items:?}"
    );
    assert!(
        text.iter().any(|line| line.contains("e1 button")),
        "the default snapshot lists the elements: {items:?}"
    );
    let reference = items
        .iter()
        .filter_map(|value| value.as_str())
        .find(|line| {
            line.starts_with('e')
                && line
                    .chars()
                    .nth(1)
                    .is_some_and(|cell| cell.is_ascii_digit())
        })
        .and_then(|line| line.split_whitespace().next())
        .unwrap()
        .to_owned();
    let clicked = sandbox.call(&["act", &reference, "click"], &env);
    assert_eq!(
        clicked.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{clicked}"
    );
    let again = sandbox.call(&["snap"], &env);
    let page2 = format!("file://{}/work/page2.html", sandbox.base.display());
    assert_eq!(
        again.get("url").and_then(|value| value.as_str()),
        Some(page2.as_str()),
        "the click landed on the second page: {again}"
    );
    let shot = sandbox.call(&["shot"], &env);
    assert_eq!(
        shot.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{shot}"
    );
    let path = shot
        .get("path")
        .and_then(|value| value.as_str())
        .expect("the shot names its file");
    let bytes = std::fs::read(path).expect("the shot file exists");
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() > 10_000,
        "the shot is a non-trivial PNG: {} bytes",
        bytes.len()
    );
    let closed = sandbox.call(&["close"], &env);
    assert_eq!(
        closed.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{closed}"
    );
}

/// The sandbox browser refuses what it must: files outside the work
/// folder, private addresses, and the network beyond.
#[test]
fn real_iso_browser_engine_refusals_stay_closed() {
    let Some(sandbox) = Sandbox::start("refusals") else {
        return;
    };
    let env = no_env();
    let outside = sandbox.call(&["open", "file:///etc/hostname"], &env);
    assert_eq!(
        outside.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{outside}"
    );
    assert_eq!(reason_of(&outside), "network_denied");
    let private = sandbox.call(&["open", "http://127.0.0.1/"], &env);
    assert_eq!(
        private.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{private}"
    );
    let outer = sandbox.call(&["open", "http://example.com/"], &env);
    assert_eq!(
        outer.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{outer}"
    );
    // Failed opens may still have started a worker; close the space again.
    let _ = sandbox.call(&["close"], &env);
}

/// Limits, close and the turn end: a higher agent value changes nothing,
/// a lower one ends the worker with its reason; after close and after
/// the turn no worker is left.
#[test]
fn real_iso_browser_engine_limits_close_and_turn_end() {
    let Some(sandbox) = Sandbox::start("lifecycle") else {
        return;
    };
    let page = format!("file://{}/work/index.html", sandbox.base.display());
    // A higher value changes nothing: the built-in cap rules.
    let mut high = HashMap::new();
    high.insert("WEFTON_BROWSER_MEMORY_MB".into(), "99999".into());
    let opened = sandbox.call(&["open", &page], &high);
    assert_eq!(
        opened.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{opened}"
    );
    // Several looks of the limit's watch pass in these seven seconds.
    for _ in 0..14 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            !sandbox.engine_workers().is_empty(),
            "the worker survives a raised agent value",
        );
    }
    // A lower value ends the next worker, and the reason says memory.
    let closed_first = sandbox.call(&["close"], &no_env());
    assert_eq!(
        closed_first.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{closed_first}"
    );
    let mut low = HashMap::new();
    low.insert("WEFTON_BROWSER_MEMORY_MB".into(), "20".into());
    low.insert("WEFTON_BROWSER_IDLE_SECS".into(), "60".into());
    let reopened = sandbox.call(&["open", &page], &low);
    if reopened.get("ok") == Some(&serde_json::Value::Bool(true)) {
        // A fast open can return before the watcher's first tick; the
        // worker still trips right after.
        wait_for(
            || sandbox.engine_workers().is_empty(),
            "the worker to end over the lowered limit",
            30,
        );
    } else {
        assert_eq!(
            reason_of(&reopened),
            "browser_memory_limit",
            "the lowered limit refuses the open: {reopened}"
        );
    }
    wait_for(
        || sandbox.engine_workers().is_empty(),
        "the worker to end over the lowered limit",
        30,
    );
    let why = sandbox.ended_reason().unwrap_or_default();
    assert!(
        why.starts_with("memory "),
        "the worker names the limit: {why:?}"
    );
    let snap = sandbox.call(&["snap"], &low);
    assert_eq!(
        snap.get("ok"),
        Some(&serde_json::Value::Bool(false)),
        "{snap}"
    );
    // After close no worker is left.
    let fresh = sandbox.call(&["open", &page], &no_env());
    assert_eq!(
        fresh.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{fresh}"
    );
    let closed = sandbox.call(&["close"], &no_env());
    assert_eq!(
        closed.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{closed}"
    );
    wait_for(
        || sandbox.engine_workers().is_empty(),
        "the worker to end after close",
        30,
    );
    // After the turn (its folder gone, nothing touched for a whole idle
    // period) no worker is left either.
    let mut brief = HashMap::new();
    brief.insert("WEFTON_BROWSER_IDLE_SECS".into(), "8".into());
    let last = sandbox.call(&["open", &page], &brief);
    assert_eq!(
        last.get("ok"),
        Some(&serde_json::Value::Bool(true)),
        "{last}"
    );
    assert!(
        sandbox.session_pid().is_some(),
        "the turn recorded its worker"
    );
    std::fs::remove_dir_all(sandbox.base.join("tmp")).unwrap();
    wait_for(
        || sandbox.engine_workers().is_empty(),
        "the worker to end after its turn",
        60,
    );
}

#[test]
fn real_iso_browser_batch_one_look_and_refuses_replacement() {
    let Some(sandbox) = Sandbox::start("batch") else {
        return;
    };
    let env = no_env();
    let page = sandbox.base.join("work/form.html");
    std::fs::write(
        &page,
        r#"<!doctype html><body>
        <input id="first"><input id="last">
        <select id="city"><option>East</option><option>West</option></select>
        <button onclick="document.getElementById('reply').textContent =
            document.getElementById('first').value + ' ' + document.getElementById('last').value +
            ' ' + document.getElementById('city').value">Submit</button>
        <div id="reply"></div></body>"#,
    )
    .unwrap();
    let url = format!("file://{}", page.display());
    let opened = sandbox.call(&["open", &url], &env);
    let result = sandbox.call(
        &[
            "batch",
            "- <<'END'\nact e1 fill Mia\nact e2 fill Kent\nact e3 select West\nact e4 press Enter\nEND",
        ],
        &env,
    );
    let closed = sandbox.call(&["close"], &env);
    assert_eq!(closed["ok"], true, "{closed}");
    assert_eq!(result["ok"], true, "{result}");
    assert!(
        result["items"].to_string().contains("Mia Kent West"),
        "{result}"
    );
    assert_eq!(
        result["ref_epoch"],
        opened["ref_epoch"].as_u64().unwrap() + 1
    );

    // The clone even carries the old marker and fingerprint. A lookup by
    // number, selector or text alone would press the replacement.
    std::fs::write(&page, r#"<!doctype html><body>
        <input oninput="const b = document.getElementById('send'); b.replaceWith(b.cloneNode(true)); document.getElementById('reply').textContent='Changed'">
        <button id="send" onclick="document.getElementById('reply').textContent='Wrong click'">Send</button>
        <div id="reply"></div></body>"#).unwrap();
    let result = sandbox.call(
        &[
            "batch",
            &format!("- <<'END'\nopen {url}\nact e1 fill Mia\nact e2 click\nact e1 fill Late\nEND"),
        ],
        &env,
    );
    let _closed = sandbox.call(&["close"], &env);
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["results"][2]["reason"], "stale_ref", "{result}");
    assert_eq!(result["results"][3]["skipped"], true, "{result}");
    let items = result["items"].to_string();
    assert!(
        items.contains("Changed") && !items.contains("Wrong click"),
        "{result}"
    );
}

fn click_env(sandbox: &Sandbox) -> HashMap<String, String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sandbox.base, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(
        sandbox.base.join("tmp"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    HashMap::from([("XDG_RUNTIME_DIR".into(), sandbox.base.display().to_string())])
}

#[test]
fn real_iso_browser_click_overlay_and_live_refs() {
    let Some(sandbox) = Sandbox::start("pc1") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(sandbox.base.join("work/index.html"), r#"<!doctype html><body>
    <button id="send" onclick="document.querySelector('p').textContent='Sent'">Send</button>
    <div style="display:none"><button>Hidden</button></div>
    <dialog><button>Closed</button></dialog>
    <div id="cover" style="position:absolute;left:0;top:0;width:240px;height:100px;z-index:7"><span>START</span></div>
    <p>pending</p><script>
    const cover = document.getElementById('cover');
    cover.addEventListener('click', () => {
      cover.remove();
      const send = document.getElementById('send');
      send.textContent='Confirm';
      const other = document.createElement('span');
      other.textContent='Change';
      other.addEventListener('click', () => {
        send.replaceWith(send.cloneNode(true));
        other.remove();
      });
      send.before(other);
    });
    </script>"#).unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let opened = sandbox.call(&["open", &url], &env);
    assert_eq!(opened["ok"], true, "{opened}");
    let list = sandbox.call(&["snap", "--interactive"], &env);
    assert_eq!(
        list["items"],
        serde_json::json!(["e1 div \"START\""]),
        "{list}"
    );
    let found = sandbox.call(&["find", "START"], &env);
    assert!(found["items"].to_string().contains("e1 div"), "{found}");
    let started = sandbox.call(&["act", "e1", "click"], &env);
    assert!(
        started["items"].to_string().contains("e2 span"),
        "{started}"
    );
    assert!(
        started["items"].to_string().contains("e3 button"),
        "{started}"
    );
    let _all = sandbox.call(&["snap", "--all"], &env);
    let changed = sandbox.call(&["act", "e2", "click"], &env);
    assert_eq!(changed["ok"], true, "{changed}");
    let stale = sandbox.call(&["act", "e3", "click"], &env);
    sandbox.call(&["close"], &env);
    assert_eq!(stale["reason"], "stale_ref", "{stale}");
    let items = stale["items"].to_string();
    assert!(
        items.contains("button") && !items.contains("Sent") && !items.contains("e3 button"),
        "{stale}"
    );
}

#[test]
fn real_iso_browser_click_targets_and_miss() {
    let Some(sandbox) = Sandbox::start("pc2") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(sandbox.base.join("work/index.html"), r#"<!doctype html><body>
    <div style="cursor:pointer"><span>Pointer</span></div>
    <div role="tab">Tab</div><span tabindex="0">Focus</span>
    <svg width="100" height="60"><rect width="90" height="50" aria-label="Box"/></svg>
    <button onclick="document.getElementById('veil').style.display='block'">Cover</button>
    <div id="veil" style="display:none;position:absolute;top:0;left:0;width:100%;height:600px;z-index:10">Busy</div>
    <p>pending</p><script>
    document.querySelector('rect').addEventListener('click', () => {
      document.querySelector('p').textContent='Box clicked';
      document.querySelector('button').textContent='Hide';
    });
    </script>"#).unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    sandbox.call(&["open", &url], &env);
    let list = sandbox.call(&["snap", "--interactive"], &env);
    assert_eq!(list["items"].as_array().unwrap().len(), 5, "{list}");
    let clicked = sandbox.call(&["act", "e4", "click"], &env);
    assert!(
        clicked["items"].to_string().contains("Box clicked"),
        "{clicked}"
    );
    let covered = sandbox.call(&["act", "e5", "click"], &env);
    assert_eq!(covered["ok"], true, "{covered}");
    let miss = sandbox.call(&["act", "e2", "click"], &env);
    sandbox.call(&["close"], &env);
    assert_eq!(miss["reason"], "click_missed", "{miss}");
    assert!(miss["message"].as_str().unwrap().contains("veil"), "{miss}");
}

#[test]
fn real_iso_browser_click_range_and_drag() {
    let Some(sandbox) = Sandbox::start("pc3") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(sandbox.base.join("work/index.html"), r#"<!doctype html><body>
    <input type="range" min="10" max="80" step="5" oninput="document.querySelector('p').textContent=this.value">
    <div style="width:50px;height:50px" onmousedown="window.startX=event.clientX">Move</div>
    <div role="button" style="margin-left:100px;width:40px">Here</div>
    <p>waiting</p><script>
    document.addEventListener('mousemove', e => {
      if (e.buttons === 1) document.querySelector('p').textContent='moved '+(e.clientX-window.startX);
    });
    </script>"#).unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let open = sandbox.call(&["open", &url], &env);
    assert_eq!(open["ok"], true, "{open}");
    let set = sandbox.call(&["act", "e1", "set", "35"], &env);
    assert!(
        set["items"].as_array().unwrap().iter().any(|s| s == "35"),
        "{set}"
    );
    let drag = sandbox.call(&["act", "e2", "drag", "by", "30,10"], &env);
    assert!(drag["items"].to_string().contains("moved 30"), "{drag}");
    let to = sandbox.call(&["act", "e2", "drag", "e3"], &env);
    sandbox.call(&["close"], &env);
    assert!(to["items"].to_string().contains("moved 95"), "{to}");
}

#[test]
fn real_iso_browser_click_typed_label_and_removed_handler() {
    let Some(sandbox) = Sandbox::start("pc4") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><body>
    <div role="button" style="height:30px"></div>
    <span id="once">Only once</span>
    <div style="cursor:pointer"><span role="button" id="nested">Nested</span></div>
    <span class="icon" style="content:url(icon.png);float:right;height:18px;cursor:pointer"
          onclick="document.getElementById('out').textContent='icon tapped'"></span>
    <p id="out"></p>
    <script>
    Object.defineProperty(document.querySelector('div'),'value',{value:42});
    const once = document.getElementById('once');
    once.addEventListener('click', () => {
        document.getElementById('out').textContent='done';
    }, {once:true});
    </script>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let open = sandbox.call(&["open", &url], &env);
    assert_eq!(open["ok"], true, "{open}");
    assert!(open["items"].to_string().contains("42"), "{open}");
    let acted = sandbox.call(&["act", "e2", "click"], &env);
    assert!(acted["items"].to_string().contains("done"), "{acted}");
    let icon = sandbox.call(&["act", "e4", "click"], &env);
    assert!(icon["items"].to_string().contains("icon tapped"), "{icon}");
    let again = sandbox.call(&["act", "e2", "click"], &env);
    sandbox.call(&["close"], &env);
    assert_eq!(again["reason"], "click_missed", "{again}");
    assert!(
        again["message"].as_str().unwrap().contains("span#once"),
        "{again}"
    );
}

#[test]
fn real_iso_browser_click_below_fold_listed_and_clickable() {
    let Some(sandbox) = Sandbox::start("rvpc1") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(sandbox.base.join("work/index.html"), r#"<!doctype html><body>
    <button id="top" onclick="document.getElementById('out').textContent='top clicked'">Top</button>
    <div style="height:3000px">spacer</div>
    <button id="bottom" onclick="document.getElementById('out').textContent='bottom clicked'">Bottom</button>
    <p id="out">pending</p>"#).unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let opened = sandbox.call(&["open", &url], &env);
    assert_eq!(opened["ok"], true, "{opened}");
    // The below-fold button is listed with a ref in every mode.
    assert!(
        opened["items"].to_string().contains("e2 button"),
        "{opened}"
    );
    let list = sandbox.call(&["snap", "--interactive"], &env);
    assert!(list["items"].to_string().contains("e2 button"), "{list}");
    let all = sandbox.call(&["snap", "--all"], &env);
    assert!(all["items"].to_string().contains("e2 button"), "{all}");
    let found = sandbox.call(&["find", "Bottom"], &env);
    assert!(found["items"].to_string().contains("e2 button"), "{found}");
    // A single act scrolls it into view and clicks it.
    let clicked = sandbox.call(&["act", "e2", "click"], &env);
    assert_eq!(clicked["ok"], true, "{clicked}");
    assert!(
        clicked["items"].to_string().contains("bottom clicked"),
        "{clicked}"
    );
    // The top button has scrolled out of view; a batch click scrolls back.
    let batched = sandbox.call_stdin(&["batch", "-"], &env, "act e1 click\nsnap\n");
    assert_eq!(batched["results"][0]["ok"], true, "{batched}");
    assert!(
        batched["items"].to_string().contains("top clicked"),
        "{batched}"
    );
    sandbox.call(&["close"], &env);
}

#[test]
fn real_iso_browser_point_click_and_drag() {
    let Some(sandbox) = Sandbox::start("pt") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><body style="margin:0">
    <svg width="120" height="90"><circle role="img" aria-label="Plot" cx="41" cy="28" r="10"/></svg>
    <canvas style="position:absolute;left:150px;top:0;width:120px;height:90px"></canvas>
    <p>pending</p><script>
    const output = document.querySelector('p');
    document.querySelector('circle').addEventListener('click', e => {
      const box = document.querySelector('circle').getBBox();
      output.textContent = [e.pageX,e.pageY,box.x,box.y].join('/');
    });
    const pad = document.querySelector('canvas');
    pad.onmousedown = e => output.textContent = 'start '+e.clientX;
    pad.onmousemove = e => { if(e.buttons===1) output.textContent += '+'; };
    pad.onmouseup = e => output.textContent += 'end '+e.clientX;
    </script>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    sandbox.call(&["open", &url], &env);
    let shot = sandbox.call(&["shot"], &env);
    assert_eq!(shot["ok"], true, "{shot}");
    let click = sandbox.call(&["act", "41,28", "click"], &env);
    let items = click["items"].to_string();
    for word in ["41,28", "img", "Plot", "41/28/31/18"] {
        assert!(items.contains(word), "{click}");
    }
    for args in [
        &["act", "-1,20", "click"][..],
        &["act", "1280,10", "click"],
        &["act", "160,20", "drag", "10,720"],
    ] {
        let refused = sandbox.call(args, &env);
        assert!(refused.to_string().contains("outside"), "{refused}");
    }
    let unchanged = sandbox.call(&["snap"], &env);
    assert!(unchanged["items"].to_string().contains("41/28/31/18"));
    let drag = sandbox.call(&["act", "160,20", "drag", "230,45"], &env);
    sandbox.call(&["close"], &env);
    for word in ["160,20", "230,45", "canvas", "start 160++++++++++end 230"] {
        assert!(drag["items"].to_string().contains(word), "{drag}");
    }
}

#[test]
fn real_iso_browser_point_empty_cell_state() {
    let Some(sandbox) = Sandbox::start("cell") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><style>
    span {display:inline-block;width:40px;height:40px;border:1px solid}
    </style><body><span id="one"></span><span id="two"></span>
    <script>for(const cell of document.querySelectorAll('span'))
      cell.addEventListener('click', () => cell.classList.add('occupied'));</script>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    sandbox.call(&["open", &url], &env);
    let list = sandbox.call(&["snap", "--interactive"], &env);
    assert_eq!(list["items"].as_array().unwrap().len(), 2, "{list}");
    let first = sandbox.call(&["act", "e1", "click"], &env);
    let second = sandbox.call(&["act", "70,22", "click"], &env);
    sandbox.call(&["close"], &env);
    assert!(
        first["items"].to_string().contains("one occupied"),
        "{first}"
    );
    assert!(
        second["items"].to_string().contains("two occupied"),
        "{second}"
    );
}

#[test]
fn real_iso_browser_point_scaled_full_shot() {
    let Some(sandbox) = Sandbox::start("scale") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html>
    <body style="margin:0;height:1600px">
    <button style="position:absolute;left:150px;top:1200px;width:100px;height:80px"
      onclick="this.textContent='Done'">Below</button>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    sandbox.call(&["open", &url], &env);
    let shot = sandbox.call(&["shot", "--full"], &env);
    assert_eq!(shot["ok"], true, "{shot}");
    let result = sandbox.call(&["act", "100,620", "click"], &env);
    sandbox.call(&["close"], &env);
    let items = result["items"].to_string();
    assert!(
        items.contains("Below") && items.contains("Done"),
        "{result}"
    );
}

#[test]
fn real_iso_browser_delegated_controls_and_state() {
    let Some(sandbox) = Sandbox::start("controls") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><body>
    <section onclick="document.querySelector('p').textContent=event.target.textContent">
      <ul><li>First</li><li>Second</li></ul>
      <div><span>Red</span> <span>Green</span></div>
    </section>
    <label><input type="radio" value="6">Even</label>
    <label for="opt">Save</label><input id="opt" type="checkbox" checked>
    <input type="input" aria-label="Name" value="Pat">
    <input type="password" value="never-print-this">
    <p>waiting</p>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let open = sandbox.call(&["open", &url], &env);
    let rows = open["items"].as_array().unwrap();
    for expected in [
        "li \"Second\"",
        "span \"Green\"",
        "radio unchecked \"Even",
        "checkbox checked \"Save",
        "text \"Name",
        "Pat",
    ] {
        assert!(
            rows.iter().any(|r| r.as_str().unwrap().contains(expected)),
            "{expected}: {open}"
        );
    }
    assert!(!open.to_string().contains("never-print-this"));
    let green = rows
        .iter()
        .filter_map(|r| r.as_str())
        .find(|r| r.contains("span \"Green\""))
        .unwrap();
    let clicked = sandbox.call(
        &["act", green.split_whitespace().next().unwrap(), "click"],
        &env,
    );
    sandbox.call(&["close"], &env);
    assert_eq!(clicked["ok"], true, "{clicked}");
    assert!(
        !clicked["items"].to_string().contains("waiting"),
        "{clicked}"
    );
}

#[test]
fn real_iso_browser_local_drawn_resize_and_feedback() {
    let Some(sandbox) = Sandbox::start("corner") else {
        return;
    };
    let env = click_env(&sandbox);
    let work = sandbox.base.join("work");
    std::fs::create_dir(work.join("sub")).unwrap();
    std::fs::write(
        work.join("sub/page.html"),
        r#"<!doctype html><body>
    <canvas width="160" height="120"></canvas>
    <textarea style="position:absolute;left:200px;top:50px;width:90px;height:60px"></textarea>
    <input type="checkbox" aria-label="Print">
    <button onclick="document.querySelector('dialog').setAttribute('open','')">More</button>
    <dialog>Saved</dialog>"#,
    )
    .unwrap();
    std::os::unix::fs::symlink("sub/page.html", work.join("alias")).unwrap();
    for bad in ["alias", "../bin/wefton", "missing.html"] {
        let denied = sandbox.call(&["open", bad], &env);
        assert_eq!(denied["reason"], "network_denied", "{denied}");
        assert!(
            denied["message"]
                .as_str()
                .unwrap()
                .contains("folder/page.html")
        );
    }
    let open = sandbox.call(&["open", "sub/page.html"], &env);
    assert!(
        open["items"].to_string().contains("drawn area 160x120 at"),
        "{open}"
    );
    let field = open["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .find(|s| s.contains("textarea"))
        .unwrap();
    let corner = field
        .split_once("corner ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    let dragged = sandbox.call(&["act", corner, "drag", "320,150"], &env);
    assert!(
        dragged["change"].as_str().unwrap().contains("textarea"),
        "{dragged}"
    );
    let result = sandbox.call(
        &["batch", "- <<'END'\nact e2 click\nact e3 click\nEND"],
        &env,
    );
    assert!(
        result["results"][0]["change"]
            .as_str()
            .unwrap()
            .contains("checkbox checked"),
        "{result}"
    );
    assert!(
        result["results"][1]["change"]
            .as_str()
            .unwrap()
            .contains("dialog"),
        "{result}"
    );
    assert!(
        result["change"].as_str().unwrap().contains("Saved"),
        "{result}"
    );
    sandbox.call(&["close"], &env);
}

#[test]
fn real_iso_browser_drawn_css_and_quiet_action() {
    let Some(sandbox) = Sandbox::start("blocks") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><style>
    i {display:inline-block;background:blue;border:1px solid;width:10px;height:10px}
    </style><body><i></i><i></i><button>Nothing</button>"#,
    )
    .unwrap();
    let open = sandbox.call(&["open", "index.html"], &env);
    assert!(
        open["items"]
            .to_string()
            .contains("look at it with browser shot"),
        "{open}"
    );
    let result = sandbox.call(&["act", "e1", "click"], &env);
    sandbox.call(&["close"], &env);
    assert_eq!(result["change"], "nothing changed", "{result}");
}

#[test]
fn real_iso_browser_float_targets_keep_overlay_checks() {
    let Some(sandbox) = Sandbox::start("float") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><style>
    body {margin:0;width:120px}
    #bar {height:20px;line-height:20px}
    #share {content:url(glyph.png);float:right;height:16px;margin:2px}
    #row {padding:2px;border-bottom:1px solid}
    #veil {position:absolute;top:0;left:0;width:120px;height:60px;z-index:8;display:none}
    </style><body>
    <div id="bar"><span style="content:url(previous.png);height:12px;margin:3px"></span><span id="share"></span></div><div><div id="row"><label>Info</label><input style="width:110px"></div></div>
    <p>Choose</p><div id="veil">Busy</div>
    <script>
    const icon = document.getElementById('share');
    icon.addEventListener('click', () => {
      document.querySelector('p').textContent = 'Shared';
      document.getElementById('veil').style.display = 'block';
    });
    </script>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let open = sandbox.call(&["open", &url], &env);
    assert!(open["items"].to_string().contains("share"), "{open}");
    let result = sandbox.call(&["act", "e1", "click"], &env);
    assert!(result["items"].to_string().contains("Shared"), "{result}");
    let blocked = sandbox.call(&["act", "e1", "click"], &env);
    sandbox.call(&["close"], &env);
    assert_eq!(blocked["reason"], "click_missed", "{blocked}");
}

#[test]
fn real_iso_browser_svg_release_on_ref_and_batch() {
    let Some(sandbox) = Sandbox::start("release") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(sandbox.base.join("work/index.html"), r#"<!doctype html><body>
    <svg width="90" height="60"><text x="20" y="30">Go</text></svg>
    <p>0</p><script>
      const out = document.querySelector('p');
      document.querySelector('text').addEventListener('mouseup', () => out.textContent = String(Number(out.textContent)+1));
    </script>"#).unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    sandbox.call(&["open", &url], &env);
    let first = sandbox.call(&["act", "e1", "click"], &env);
    assert!(
        first["items"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("1")),
        "{first}"
    );
    let next = sandbox.call(&["batch", "- <<'END'\nact e1 click\nEND"], &env);
    sandbox.call(&["close"], &env);
    assert!(
        next["items"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("2")),
        "{next}"
    );
}

#[test]
fn real_iso_browser_inner_scroll_target() {
    let Some(sandbox) = Sandbox::start("panel") else {
        return;
    };
    let env = click_env(&sandbox);
    std::fs::write(
        sandbox.base.join("work/index.html"),
        r#"<!doctype html><body>
    <div style="height:90px;overflow-y:scroll"><div style="height:300px"></div>
      <button onclick="document.querySelector('p').textContent='Finished'">Continue</button>
    </div><p>Ready</p>"#,
    )
    .unwrap();
    let url = format!("file://{}/work/index.html", sandbox.base.display());
    let open = sandbox.call(&["open", &url], &env);
    assert!(open["items"].to_string().contains("e1 button"), "{open}");
    let done = sandbox.call(&["act", "e1", "click"], &env);
    sandbox.call(&["close"], &env);
    assert!(done["items"].to_string().contains("Finished"), "{done}");
}

fn drag_fixture(name: &str, html: &str) -> Option<(Sandbox, HashMap<String, String>, String)> {
    let sandbox = Sandbox::start(name)?;
    let env = click_env(&sandbox);
    std::fs::write(sandbox.base.join("work/index.html"), html).unwrap();
    let open = sandbox.call(&["open", "index.html"], &env);
    assert_eq!(open["ok"], true, "{open}");
    Some((sandbox, env, open["items"].to_string()))
}

#[test]
fn real_iso_browser_drag_spellings() {
    let Some((sandbox, env, _)) = drag_fixture(
        "forms",
        r#"<!doctype html><body style="margin:0">
    <div style="width:100px;height:60px" onmousedown="window.x=event.clientX">start</div>
    <p></p><script>let count=0;document.onmouseup=e=>document.querySelector('p').textContent=
    (++count)+' drag '+window.x+' to '+e.clientX</script>"#,
    ) else {
        return;
    };
    for (index, (args, expected)) in [
        (&["act", "e1", "drag", "20,20", "90,30"][..], "20 to 90"),
        (&["drag", "e1", "20,20", "90,30"], "20 to 90"),
        (&["act", "drag", "20,20", "90,30"], "20 to 90"),
        (&["drag", "20,20", "90,30"], "20 to 90"),
        (&["act", "e1", "drag", "to", "90,30"], "50 to 90"),
        (&["drag", "e1", "90,30"], "50 to 90"),
        (&["act", "e1", "drag", "90,30"], "50 to 90"),
        (&["e1", "drag", "90,30"], "50 to 90"),
        (&["20,20", "drag", "90,30"], "20 to 90"),
        (
            &["act", "e1", "drag", "from", "20,20", "to", "90,30"],
            "20 to 90",
        ),
        (&["act", "e1", "drag", "by", "-20,0"], "50 to 30"),
        (&["drag", "e1", "by", "10,0"], "50 to 60"),
    ]
    .into_iter()
    .enumerate()
    {
        let result = sandbox.call(args, &env);
        assert!(
            result["items"]
                .to_string()
                .contains(&format!("{} drag {expected}", index + 1)),
            "{args:?} {result}"
        );
    }
    let stale = sandbox.call(&["act", "e999", "drag", "20,20", "90,30"], &env);
    assert_eq!(stale["reason"], "stale_ref", "{stale}");
    for args in [
        &["act", "e1", "drag", "bad"][..],
        &["act", "e1", "drag", "-bad"],
        &["act", "e1", "drag", "by", "99999,0"],
        &["act", "e1", "drag", "from", "20,20", "to", "90,30", "extra"],
        &["act", "e1", "mousedown"],
        &["drag", "e1"],
    ] {
        let result = sandbox.call(args, &env);
        assert!(
            result["message"]
                .as_str()
                .unwrap()
                .contains("wefton browser act e1 drag by 20,20"),
            "{result}"
        );
    }
    sandbox.call(&["close"], &env);
}

#[test]
fn real_iso_browser_drag_scrolled_cells() {
    let Some((sandbox, env, _)) = drag_fixture(
        "cells",
        r#"<!doctype html><body>
    <div style="height:110px;overflow:auto"><div style="height:180px"></div>
    <div style="height:20px" onmousedown="window.started=true">first</div>
    <div style="height:60px"></div>
    <div style="height:20px" onmouseup="if(window.started)document.querySelector('p').textContent='arrived'">last</div>
    <div style="height:180px"></div></div><p>waiting</p>
    <script>
    let events=[];
    for(const type of ['pointerdown','mousedown','pointermove','mousemove','pointerup','mouseup']){
      document.addEventListener(type,e=>{
        if(e.isTrusted && (e.buttons || type.endsWith('up')))events.push(type);
        if(type==='mouseup' && events.join(' ')==='pointerdown mousedown '+'pointermove mousemove '.repeat(10)+'pointerup mouseup')
          document.querySelector('p').textContent+=' ordered';
      });
    }</script>"#,
    ) else {
        return;
    };
    let result = sandbox.call(&["act", "e1", "drag", "e2"], &env);
    assert!(
        result["items"].to_string().contains("arrived ordered"),
        "{result}"
    );
    let result = sandbox.call(&["drag", "e1", "e2"], &env);
    assert_eq!(result["ok"], true, "{result}");
    sandbox.call(&["close"], &env);
}

#[test]
fn real_iso_browser_drag_slider() {
    let Some((sandbox, env, items)) = drag_fixture(
        "slider",
        r#"<!doctype html><body style="margin:0">
    <div class="ui-slider" style="width:200px;height:30px" onmousedown="document.querySelector('p').textContent=event.target.id">
    <span class="ui-slider-handle" role="slider" aria-valuemin="1" aria-valuemax="8" aria-valuenow="2" tabindex="0" id="thumb"
      style="display:block;width:20px;height:30px" onkeydown="if(event.which===39 && document.activeElement===this) document.querySelector('p').textContent='right'"></span></div><p>waiting</p>"#,
    ) else {
        return;
    };
    let drag = sandbox.call(&["act", "100,15", "drag", "160,15"], &env);
    let press = sandbox.call(&["act", "e2", "press", "ArrowRight"], &env);
    let track = sandbox.call(&["drag", "e1", "160,15"], &env);
    assert!(
        track["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "thumb"),
        "{track}"
    );
    assert!(
        drag["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "thumb"),
        "{drag}"
    );
    assert!(
        items.contains("10,15")
            && items.contains("min=1 max=8 value=2")
            && items.contains("ArrowRight"),
        "{items}"
    );
    assert!(press["items"].to_string().contains("right"), "{press}");
    sandbox.call(&["close"], &env);
}

#[test]
fn real_iso_browser_drag_resize_hint() {
    let Some((sandbox, env, items)) =
        drag_fixture("hint", r#"<!doctype html><body><textarea>notes</textarea>"#)
    else {
        return;
    };
    assert!(
        items.contains("wefton browser act e1 drag by 20,20"),
        "{items}"
    );
    let resized = sandbox.call(&["act", "e1", "drag", "by", "20,20"], &env);
    assert!(
        resized["change"].as_str().unwrap().contains("textarea"),
        "{resized}"
    );
    sandbox.call(&["close"], &env);
}

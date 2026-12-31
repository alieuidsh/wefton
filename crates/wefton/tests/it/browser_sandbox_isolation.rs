#![cfg(target_os = "linux")]
//! Real-sandbox browser network and teardown checks. The browser holder
//! is launched exactly as in production (the installed binary in its
//! watchdog mode, bubblewrap around the in-sandbox host), and the guest
//! payload reports what a process inside the sandbox can actually do.
//! With `WEFTON_REQUIRE_REAL_BWRAP=1` a sandbox launch failure fails
//! the test; it never silently passes.

use std::os::linux::net::SocketAddrExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton::browser_session::{BrowserSpacePaths, guest_argv, layout, read_session};

fn require_real() -> bool {
    std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1")
}

/// A fixture directory no other test in this process shares: tests run
/// as threads of one process under `cargo test`, and each fixture
/// removes its directory when it starts and ends.
fn unique_base(network: &str, space: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "wefton-browser-iso-{}-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        network,
        space
    ))
}

fn bwrap_usable() -> bool {
    let probe = std::process::Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    match probe {
        Ok(output) if output.status.success() => true,
        result => {
            if require_real() {
                panic!("real bubblewrap is required but the probe failed: {result:?}");
            }
            eprintln!("SKIP browser sandbox test: bubblewrap unusable: {result:?}");
            false
        }
    }
}

fn wefton_bin() -> PathBuf {
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_wefton") {
        return path.into();
    }
    let executable = std::env::current_exe().expect("locate the test executable");
    executable
        .parent()
        .and_then(Path::parent)
        .expect("locate the cargo profile directory")
        .join("wefton")
}

fn wait_for(mut check: impl FnMut() -> bool, what: &str, secs: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs.max(60));
    while std::time::Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

/// Wait until the space answers on its control socket. The launch is
/// recorded before the in-sandbox host binds the socket, so a single
/// connect races the bind; polling the answer itself, as the start of
/// a space does, waits for exactly the readiness the test needs.
fn wait_cdp_ready(lay: &BrowserSpacePaths, token: &str, secs: u64) {
    wait_for(
        || wefton::browser_session::cdp_ready(lay, token),
        "control socket answer",
        secs,
    );
}

fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Host pids of the guest payload tree: processes whose command line
/// names the payload inside this space, plus their descendants. Guest
/// pids written from inside the pid namespace would be namespace-local
/// numbers, so the tree is identified from the host side instead.
fn guest_tree(root: &Path) -> Vec<u32> {
    let marker = root
        .join("browser-bin/payload.py")
        .to_string_lossy()
        .into_owned();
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
        .filter(|(_, _, cmdline)| cmdline.contains(&marker))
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

// Every probe publishes its results with a rename, so a test that sees
// the file never reads it half written.
const PROBE: &str = r#"
import json, os, socket, sys, threading, urllib.request
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

results_path, host_port, abstract_name, space_root, marker = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5]
out = {}

def attempt(name, fn):
    try:
        fn()
        out[name] = "ok"
    except Exception as error:
        out[name] = f"fail:{error}"

attempt("host_tcp", lambda: socket.create_connection(("127.0.0.1", host_port), 3).close())
attempt("external_tcp", lambda: socket.create_connection(("93.184.216.34", 80), 3).close())

def dns():
    infos = socket.getaddrinfo("example.com", 80, socket.AF_INET, socket.SOCK_STREAM)
    socket.create_connection(infos[0][4], 3).close()
attempt("dns", dns)

def abstract():
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3)
    sock.connect("\0" + abstract_name)
    sock.close()
attempt("abstract", abstract)

def resolver_socket():
    path = "/run/systemd/resolve/io.systemd.Resolve"
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3)
    sock.connect(path)
    query = {"method": "io.systemd.Resolve.ResolveHostname", "parameters": {"name": "localhost"}}
    sock.sendall(json.dumps(query).encode() + b"\0")
    if b"addresses" not in sock.recv(65536):
        raise RuntimeError("no answer")
attempt("resolver", resolver_socket)

def local_page():
    handler = partial(SimpleHTTPRequestHandler, directory=space_root)
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    body = urllib.request.urlopen(f"http://127.0.0.1:{port}/page.html", timeout=3).read().decode()
    server.shutdown()
    if marker not in body:
        raise RuntimeError("page content mismatch")
attempt("local_page", local_page)

with open(results_path + ".part", "w") as handle:
    json.dump(out, handle)
os.replace(results_path + ".part", results_path)
"#;

/// Stand-in for the browser debugging endpoint: it speaks the pipe
/// protocol on the inherited descriptors 3 (in) and 4 (out), exactly
/// where the real browser's debugging pipe sits.
const CDP_STANDIN: &str = r#"
import base64, json, os, sys
incoming = os.fdopen(3, "rb", buffering=0)
outgoing = os.fdopen(4, "wb", buffering=0)
LOG = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "cdp-calls.log")
JPEG = base64.b64encode(bytes([0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10] + [0] * 14 + [0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x64, 0x00, 0x64] + [0] * 10)).decode()
targets = [{"targetId": "T1_BLANK", "type": "page", "url": "about:blank"}]
contexts = []

def target_of(session):
    wanted = (session or "")[2:]
    for target in targets:
        if target["targetId"] == wanted:
            return target
    return targets[0]

def snap(session):
    target = target_of(session)
    return json.dumps({"url": target["url"], "title": "TAB=" + target["targetId"], "items": [{"ref": "e1", "kind": "button", "text": "Go", "selector": "[data-wefton-ref=\"e1\"]", "fp": "BUTTON:1:Go"}]})

def evaluate(expression, session):
    if expression.lstrip().startswith("() =>"):
        # A real browser answers an uninvoked function with the
        # function object, never with its return value.
        return {"result": {"type": "function", "className": "Function"}}
    if "CFG" in expression:
        return {"result": {"type": "string", "value": snap(session)}}
    if "getBoundingClientRect" in expression:
        return {"result": {"type": "string", "value": json.dumps({"x": 10, "y": 10})}}
    if "scrollWidth" in expression:
        return {"result": {"type": "string", "value": json.dumps({"w": 100, "h": 100})}}
    if "found" in expression:
        return {"result": {"type": "string", "value": json.dumps({"found": True, "url": target_of(session)["url"], "fp": "BUTTON:1:Go"})}}
    return {"result": {"type": "object"}}

def send(message):
    outgoing.write(json.dumps(message).encode() + b"\0")
    outgoing.flush()

while True:
    frame = b""
    while not frame.endswith(b"\0"):
        chunk = incoming.read(1)
        if not chunk:
            sys.exit(0)
        frame += chunk
    try:
        request = json.loads(frame.rstrip(b"\0"))
    except Exception:
        continue
    method = request.get("method", "")
    params = request.get("params", {})
    session = request.get("sessionId")
    ident = request.get("id", 0)
    with open(LOG, "a") as handle:
        handle.write(json.dumps({"method": method, "params": params, "session": session}) + "\n")
    events = []
    if method == "Target.getTargets":
        result = {"targetInfos": targets, "marker": "INSIDE-DEBUG-ENDPOINT"}
    elif method == "Target.createBrowserContext":
        contexts.append("ctx%d" % (len(contexts) + 1))
        result = {"browserContextId": contexts[-1]}
    elif method == "Target.createTarget":
        ident_target = "T%d_OPENED" % (len(targets) + 1)
        targets.append({"targetId": ident_target, "type": "page", "url": params.get("url", ""), "browserContextId": params.get("browserContextId")})
        result = {"targetId": ident_target}
    elif method == "Target.attachToTarget":
        result = {"sessionId": "S-" + params.get("targetId", "")}
    elif method == "Page.navigate":
        target_of(session)["url"] = params.get("url", "")
        result = {"frameId": "frame1"}
        events.append({"method": "Page.loadEventFired", "sessionId": session, "params": {}})
    elif method == "Runtime.evaluate":
        result = evaluate(params.get("expression", ""), session)
    elif method == "Page.captureScreenshot":
        result = {"data": JPEG}
    elif method.startswith("Browser.") and method != "Browser.setDownloadBehavior":
        send({"id": ident, "error": {"code": -32601, "message": "'%s' wasn't found" % method}})
        continue
    else:
        result = {}
    send({"id": ident, "result": result})
    for event in events:
        send(event)
"#;

/// Probe for the control socket of another space: from inside this
/// sandbox the other space's socket path must be unreachable.
const SOCK_PROBE: &str = r#"
import os, socket, sys
results_path, other_sock = sys.argv[1], sys.argv[2]
try:
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(3)
    sock.connect(other_sock)
    outcome = "ok"
except Exception as error:
    outcome = f"fail:{error}"
with open(results_path + ".part", "w") as handle:
    handle.write(outcome)
os.replace(results_path + ".part", results_path)
"#;

const SLEEPER: &str = r#"
import os, subprocess, sys, time
pids_path = sys.argv[1]
child = subprocess.Popen(["sleep", "3600"])
with open(pids_path + ".part", "w") as handle:
    handle.write(f"{os.getpid()} {child.pid}")
os.replace(pids_path + ".part", pids_path)
time.sleep(3600)
"#;

struct Fixture {
    base: PathBuf,
    lay: BrowserSpacePaths,
    watchdog: std::process::Child,
}

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

impl Fixture {
    fn launch(network: &str, script: &str, script_args: &[String], owner_pid: u32) -> Fixture {
        Self::launch_space(network, "space-a", script, script_args, owner_pid)
    }

    fn launch_space(
        network: &str,
        space: &str,
        script: &str,
        script_args: &[String],
        owner_pid: u32,
    ) -> Fixture {
        let base = unique_base(network, space);
        Self::launch_at(base, network, space, script, script_args, owner_pid)
    }

    fn launch_keep(network: &str, space: &str, keep: &str, script: &str) -> Fixture {
        let base = unique_base(network, &format!("{space}-keep"));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        Self::launch_full(
            base,
            &data,
            network,
            space,
            Some(keep),
            script,
            &[],
            std::process::id(),
        )
    }

    fn launch_at_data(
        base: PathBuf,
        data: &Path,
        network: &str,
        space: &str,
        script: &str,
        script_args: &[String],
    ) -> Fixture {
        Self::launch_full(
            base,
            data,
            network,
            space,
            None,
            script,
            script_args,
            std::process::id(),
        )
    }

    fn launch_at(
        base: PathBuf,
        network: &str,
        space: &str,
        script: &str,
        script_args: &[String],
        owner_pid: u32,
    ) -> Fixture {
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        Self::launch_full(
            base,
            &data,
            network,
            space,
            None,
            script,
            script_args,
            owner_pid,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_full(
        base: PathBuf,
        data: &Path,
        network: &str,
        space: &str,
        keep: Option<&str>,
        script: &str,
        script_args: &[String],
        owner_pid: u32,
    ) -> Fixture {
        let lay = layout(data, space, keep);
        std::fs::create_dir_all(&lay.root).unwrap();
        std::fs::create_dir_all(lay.root.join("browser-bin")).unwrap();
        std::fs::create_dir_all(&lay.profile).unwrap();
        std::fs::write(lay.root.join("page.html"), "local page marker").unwrap();
        let script_path = lay.root.join("browser-bin/payload.py");
        // Like the downloaded browser, the executable itself must be
        // inside this space. The watchdog checks the first payload word.
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o700)
                .open(&script_path)
                .unwrap();
            write!(file, "#!/usr/bin/python3\n{script}").unwrap();
        }
        let resolve = |arg: &str| -> String {
            match arg {
                "ROOT" => lay.root.to_string_lossy().into_owned(),
                "RESULTS" => lay.root.join("results.json").to_string_lossy().into_owned(),
                "PIDS" => lay
                    .root
                    .join("guest-pids.txt")
                    .to_string_lossy()
                    .into_owned(),
                other => other.to_owned(),
            }
        };
        let mut payload = vec![script_path.to_string_lossy().into_owned()];
        payload.extend(script_args.iter().map(|arg| resolve(arg)));
        // The holder requires this marker somewhere in the command;
        // it goes last so the payload sees its own arguments first.
        payload.push(format!("--user-data-dir={}", lay.profile.display()));
        let exe = wefton_bin();
        let argv = guest_argv(&exe, &lay, TOKEN, payload);
        let session = serde_json::json!({
            "space": space,
            "space_root": lay.root.to_string_lossy(),
            "profile": lay.profile.to_string_lossy(),
            "downloads": lay.downloads.to_string_lossy(),
            "cdp_token": TOKEN,
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": network,
            "file_root": null,
            "private_network": false,
            "pid": null,
            "pid_start": null,
            "owner_pid": owner_pid,
            "owner_start": wefton::browser_session::proc_start_time(owner_pid),
            "ref_epoch": 1,
            "url": "about:blank",
            "title": "",
            "refs": [],
            "last_activity": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            "close_requested": false,
            "argv": argv,
        });
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        std::fs::write(
            &lay.session_file,
            serde_json::to_string_pretty(&session).unwrap(),
        )
        .unwrap();
        let watchdog = wefton_testkit::command_from(&exe)
            .arg("--wefton-browser-watchdog")
            .arg(&lay.session_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let fixture = Fixture {
            base,
            lay,
            watchdog,
        };
        // The holder must record the sandbox child pid; without it the
        // launch failed and the test must say so.
        let session_file = fixture.lay.session_file.clone();
        let recorded = std::time::Instant::now();
        let mut ok = false;
        while recorded.elapsed() < std::time::Duration::from_secs(60) {
            if let Some(state) = read_session(&session_file) {
                if let Some(reason) = state["start_error"].as_str() {
                    panic!("browser watchdog refused launch: {reason}");
                }
                if state["pid"].as_u64().is_some_and(|pid| pid > 1) {
                    ok = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !ok {
            panic!(
                "browser sandbox did not launch within 60s (network={network}); \
                 a launch failure is a test failure, never a skip"
            );
        }
        fixture
    }

    fn sandbox_pid(&self) -> u32 {
        read_session(&self.lay.session_file)
            .and_then(|value| value.get("pid").and_then(|pid| pid.as_u64()))
            .unwrap_or(0) as u32
    }

    fn wait_watchdog_exit(&mut self, secs: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs.max(60));
        loop {
            if let Ok(Some(_)) = self.watchdog.try_wait() {
                return;
            }
            if std::time::Instant::now() >= deadline {
                let _ = self.watchdog.kill();
                panic!("watchdog did not exit within {secs}s");
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.watchdog.kill();
        let _ = self.watchdog.wait();
        // A killed holder cannot remove its socket directory.
        wefton::browser_session::release_sock_dir(&self.lay.sock);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

struct HostServices {
    tcp_port: u16,
    tcp_accepts: std::sync::Arc<AtomicUsize>,
    abstract_name: String,
}

fn host_services() -> HostServices {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let tcp_port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let tcp_accepts = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = tcp_accepts.clone();
    std::thread::spawn(move || {
        for _ in 0..600 {
            match listener.accept() {
                Ok((stream, _)) => {
                    counter.fetch_add(1, Ordering::SeqCst);
                    drop(stream);
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
    });
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let abstract_name = format!(
        "wefton-browser-probe-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    );
    let abstract_addr =
        std::os::unix::net::SocketAddr::from_abstract_name(abstract_name.as_bytes()).unwrap();
    let unix = std::os::unix::net::UnixListener::bind_addr(&abstract_addr).unwrap();
    unix.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        for _ in 0..600 {
            match unix.accept() {
                Ok((stream, _)) => drop(stream),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
    });
    HostServices {
        tcp_port,
        tcp_accepts,
        abstract_name,
    }
}

fn run_probe(network: &str) -> (serde_json::Value, HostServices) {
    let services = host_services();
    let mut fixture = Fixture::launch(
        network,
        PROBE,
        &[
            "RESULTS".into(),
            services.tcp_port.to_string(),
            services.abstract_name.clone(),
            "ROOT".into(),
            "local page marker".into(),
        ],
        std::process::id(),
    );
    // The probe writes its results inside the space; the holder is
    // still running afterwards.
    let results_path = fixture.lay.root.join("results.json");
    wait_for(
        || results_path.is_file(),
        "probe results inside the sandbox",
        60,
    );
    let text = std::fs::read_to_string(&results_path).unwrap();
    let results: serde_json::Value = serde_json::from_str(&text).unwrap();
    // Closing the session must end the whole sandbox tree.
    let sandbox_pid = fixture.sandbox_pid();
    assert!(wefton::browser_session::close_session(&fixture.lay).unwrap());
    fixture.wait_watchdog_exit(30);
    wait_for(|| !pid_alive(sandbox_pid), "sandbox tree after close", 15);
    (results, services)
}

#[test]
fn real_iso_browser_none_blocks_direct_traffic() {
    if !bwrap_usable() {
        return;
    }
    let (results, services) = run_probe("none");
    // A process inside the sandbox, not the browser and not any proxy,
    // must fail every direct connection: host loopback, external, DNS
    // and abstract sockets are all cut by the empty namespace.
    for key in ["host_tcp", "external_tcp", "dns", "abstract", "resolver"] {
        let value = results.get(key).and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            value.starts_with("fail"),
            "under policy none, {key} must fail from inside the sandbox, got: {results}"
        );
    }
    // A space-local page served inside the namespace still loads.
    assert_eq!(
        results.get("local_page").and_then(|v| v.as_str()),
        Some("ok"),
        "space-local page must load under policy none: {results}"
    );
    // The host listener saw no sandbox connection; it does see ours.
    assert_eq!(services.tcp_accepts.load(Ordering::SeqCst), 0);
    std::net::TcpStream::connect(("127.0.0.1", services.tcp_port)).unwrap();
    wait_for(
        || services.tcp_accepts.load(Ordering::SeqCst) == 1,
        "host listener control connection",
        10,
    );
}

#[test]
fn real_iso_browser_full_matches_agent_network() {
    if !bwrap_usable() {
        return;
    }
    let (results, services) = run_probe("full");
    // Under full, the sandbox shares the host network exactly as the
    // space's agent does: host loopback works. Abstract sockets match
    // the agent too: on a scoping kernel the agent hears only its own
    // abstract domain (no socket of the host but its own channel), so
    // the browser must fail there as well; without scoping both hear
    // the host's.
    assert_eq!(
        results.get("host_tcp").and_then(|v| v.as_str()),
        Some("ok"),
        "under policy full, host loopback must work from inside: {results}"
    );
    let scoped = wefton_isolation_backends::desktop_launch::landlock_scoping_available();
    let abstract_got = results
        .get("abstract")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(
        abstract_got.starts_with(if scoped { "fail" } else { "ok" }),
        "under policy full, abstract sockets must {} from inside (scoping kernel: {scoped}): {results}",
        if scoped {
            "fail, like the agent's"
        } else {
            "work, like the agent's"
        },
    );
    assert_eq!(
        results.get("local_page").and_then(|v| v.as_str()),
        Some("ok"),
        "space-local page must load under policy full: {results}"
    );
    assert!(services.tcp_accepts.load(Ordering::SeqCst) >= 1);
}

#[test]
fn real_iso_browser_close_and_owner_death_kill_the_tree() {
    if !bwrap_usable() {
        return;
    }
    // Phase 1: explicit close ends the sandboxed process tree.
    let mut fixture = Fixture::launch("full", SLEEPER, &["PIDS".into()], std::process::id());
    let pids_path = fixture.lay.root.join("guest-pids.txt");
    wait_for(|| pids_path.is_file(), "guest sleeper start", 30);
    wait_for(
        || guest_tree(&fixture.lay.root).len() >= 2,
        "guest payload tree on the host",
        15,
    );
    let sandbox_pid = fixture.sandbox_pid();
    assert!(wefton::browser_session::close_session(&fixture.lay).unwrap());
    fixture.wait_watchdog_exit(30);
    wait_for(
        || guest_tree(&fixture.lay.root).is_empty() && !pid_alive(sandbox_pid),
        "guest tree after close",
        15,
    );

    // Phase 2: the owning agent process dying ends the tree too.
    let mut owner = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let owner_pid = owner.id();
    let mut fixture = Fixture::launch("full", SLEEPER, &["PIDS".into()], owner_pid);
    let pids_path = fixture.lay.root.join("guest-pids.txt");
    wait_for(
        || pids_path.is_file(),
        "guest sleeper start (owner phase)",
        30,
    );
    wait_for(
        || guest_tree(&fixture.lay.root).len() >= 2,
        "guest payload tree on the host (owner phase)",
        15,
    );
    let sandbox_pid = fixture.sandbox_pid();
    // The owner dies; the holder must notice and tear the tree down
    // without any close call.
    let _ = owner.kill();
    let _ = owner.wait();
    fixture.wait_watchdog_exit(30);
    wait_for(
        || guest_tree(&fixture.lay.root).is_empty() && !pid_alive(sandbox_pid),
        "guest tree after owner death",
        15,
    );
    // The session file must be gone with the holder.
    assert!(!fixture.lay.session_file.exists());

    // Phase 3: under policy none the whole tree is checked too, not
    // only the sandbox pid.
    let mut fixture = Fixture::launch("none", SLEEPER, &["PIDS".into()], std::process::id());
    let pids_path = fixture.lay.root.join("guest-pids.txt");
    wait_for(
        || pids_path.is_file(),
        "guest sleeper start (none phase)",
        30,
    );
    wait_for(
        || guest_tree(&fixture.lay.root).len() >= 2,
        "guest payload tree on the host (none phase)",
        15,
    );
    let sandbox_pid = fixture.sandbox_pid();
    assert!(wefton::browser_session::close_session(&fixture.lay).unwrap());
    fixture.wait_watchdog_exit(30);
    wait_for(
        || guest_tree(&fixture.lay.root).is_empty() && !pid_alive(sandbox_pid),
        "guest tree after close (none phase)",
        15,
    );
}

/// Host-side process tree of a pid (itself plus descendants).
fn host_tree(root_pid: u32) -> Vec<u32> {
    let mut parents: Vec<(u32, u32)> = Vec::new();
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
        parents.push((pid, ppid));
    }
    let mut tree = vec![root_pid];
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, ppid) in &parents {
            if tree.contains(ppid) && !tree.contains(pid) {
                tree.push(*pid);
                grew = true;
            }
        }
    }
    tree
}

/// Listening TCP socket inodes from one /proc/net/tcp* view.
fn listening_tcp_inodes(net_view: &Path) -> std::collections::BTreeSet<String> {
    let mut inodes = std::collections::BTreeSet::new();
    for name in ["tcp", "tcp6"] {
        let Ok(text) = std::fs::read_to_string(net_view.join(name)) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.get(3) == Some(&"0A")
                && let Some(inode) = fields.get(9)
            {
                inodes.insert(inode.to_string());
            }
        }
    }
    inodes
}

fn socket_inodes(pid: u32) -> Vec<String> {
    let mut inodes = Vec::new();
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return inodes;
    };
    for entry in entries.flatten() {
        if let Ok(target) = std::fs::read_link(entry.path())
            && let Some(text) = target
                .to_string_lossy()
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
        {
            inodes.push(text.to_owned());
        }
    }
    inodes
}

#[test]
fn real_iso_browser_control_socket_only() {
    if !bwrap_usable() {
        return;
    }
    use std::io::{Read as _, Write as _};
    // A browser holder under policy none, its debugging endpoint
    // served through the pipe by the stand-in payload.
    let mut fixture = Fixture::launch("none", CDP_STANDIN, &[], std::process::id());
    let sandbox_pid = fixture.sandbox_pid();
    let watchdog_pid = fixture.watchdog.id();

    // (a) No listening TCP socket is owned by the holder or its
    // children, on the host or inside the sandbox namespace, and the
    // session names no TCP port at all.
    let session = wefton::browser_session::read_session(&fixture.lay.session_file).unwrap();
    assert!(
        session.get("port").is_none(),
        "session must not name a port: {session}"
    );
    let host_listeners = listening_tcp_inodes(Path::new("/proc/net"));
    let mut owned: Vec<u32> = host_tree(watchdog_pid);
    owned.extend(guest_tree(&fixture.lay.root));
    for pid in &owned {
        for inode in socket_inodes(*pid) {
            assert!(
                !host_listeners.contains(&inode),
                "holder tree pid {pid} owns a listening TCP socket"
            );
        }
    }
    // The namespace view must come from a guest process (the holder
    // supervisor itself still sits in the host namespace): pick the
    // tree member whose network namespace differs from this process.
    let own_ns = std::fs::read_link("/proc/self/ns/net").unwrap();
    wait_for(
        || {
            guest_tree(&fixture.lay.root).iter().any(|pid| {
                std::fs::read_link(format!("/proc/{pid}/ns/net")).is_ok_and(|ns| ns != own_ns)
            })
        },
        "guest payload inside the sandbox",
        15,
    );
    let guest_pid = *guest_tree(&fixture.lay.root)
        .iter()
        .find(|pid| std::fs::read_link(format!("/proc/{pid}/ns/net")).is_ok_and(|ns| ns != own_ns))
        .unwrap();
    let sandbox_listeners = listening_tcp_inodes(Path::new(&format!("/proc/{guest_pid}/net")));
    assert!(
        sandbox_listeners.is_empty(),
        "sandbox namespace must have no TCP listeners: {sandbox_listeners:?}"
    );

    // The control socket works with the session token: this is the
    // only way to reach the debugging endpoint.
    wait_cdp_ready(&fixture.lay, TOKEN, 30);
    let mut client = wefton::browser_cdp::CdpClient::connect(&fixture.lay.sock, TOKEN).unwrap();
    let result = client
        .call("Target.getTargets", serde_json::json!({}), None)
        .unwrap();
    assert_eq!(
        result.get("marker").and_then(|value| value.as_str()),
        Some("INSIDE-DEBUG-ENDPOINT")
    );
    drop(client);

    // (c) The old demo flow now fails: a host process without the
    // token is refused at the handshake and gets no debugging answer.
    let mut raw = std::os::unix::net::UnixStream::connect(&fixture.lay.sock).unwrap();
    raw.write_all(b"WEFTON-CDP wrong-token\n").unwrap();
    raw.write_all(b"{\"id\":1,\"method\":\"Target.getTargets\",\"params\":{}}")
        .unwrap();
    raw.write_all(b"\0").unwrap();
    raw.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut answer = Vec::new();
    let _ = raw.read_to_end(&mut answer);
    assert!(
        !String::from_utf8_lossy(&answer).contains("INSIDE-DEBUG-ENDPOINT"),
        "a tokenless host process must not drive the browser"
    );

    // (b) Another space (full network) cannot reach this socket: the
    // path is not bound into its sandbox at all.
    let other = Fixture::launch_space(
        "full",
        "space-b",
        SOCK_PROBE,
        &[
            "RESULTS".into(),
            fixture.lay.sock.to_string_lossy().into_owned(),
        ],
        std::process::id(),
    );
    let other_results = other.lay.root.join("results.json");
    wait_for(|| other_results.is_file(), "other space probe results", 60);
    let outcome = std::fs::read_to_string(&other_results).unwrap();
    assert!(
        outcome.starts_with("fail"),
        "another space must not reach the control socket, got: {outcome}"
    );
    drop(other);

    // Closing ends the tree here too.
    assert!(wefton::browser_session::close_session(&fixture.lay).unwrap());
    fixture.wait_watchdog_exit(30);
    wait_for(
        || !pid_alive(sandbox_pid),
        "sandbox tree after close (socket test)",
        15,
    );
}

fn run_cli(fixture: &Fixture, data: &Path, args: &[&str]) -> (bool, String, String) {
    let _ = fixture;
    let mut argv: Vec<std::ffi::OsString> = vec!["browser".into()];
    argv.extend(args.iter().map(std::ffi::OsString::from));
    argv.push("--data-dir".into());
    argv.push(data.as_os_str().to_owned());
    let output = wefton_testkit::command_from(wefton_bin())
        .args(&argv)
        .env_remove("WEFTON_PROJECT")
        .env_remove("WEFTON_ACTOR")
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn real_iso_browser_cli_sequence_through_holder() {
    if !bwrap_usable() {
        return;
    }
    // The whole command sequence runs through the real holder and the
    // real CLI, one short-lived connection per command: snap, find,
    // act and shot must each return real page data, in a row. The
    // endpoint is a stand-in with faithful evaluate semantics (an
    // uninvoked function yields a function object, not page data).
    // The terminal handlers key the space from the invocation
    // context; with no project or actor flags this is the default.
    let space = wefton::web_fetch::space_key(None, None);
    let mut fixture = Fixture::launch_space("none", &space, CDP_STANDIN, &[], std::process::id());
    // Show the CLI the opened page and one snapshot reference.
    wefton::browser_session::touch_session(
        &fixture.lay,
        serde_json::json!({
            "url": "file:///page.html",
            "title": "Stand-in page",
            "refs": [{"ref": "e1", "kind": "button", "text": "Go", "fp": "BUTTON:1:Go", "selector": "[data-wefton-ref=\"e1\"]"}],
        }),
    )
    .unwrap();
    // layout's data dir: control is <base>/data/browser-control/<space>.
    let data = fixture
        .lay
        .control_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    // browser open runs through the CLI first: under policy none it
    // may only open pages inside the space, so the page lives in the
    // space root; the stand-in answers the navigation and snapshot
    // with real page data (the button text proves the call landed).
    let page = fixture.lay.root.join("page.html");
    std::fs::create_dir_all(&fixture.lay.root).unwrap();
    std::fs::write(&page, "<title>Stand-in page</title>").unwrap();
    let page_url = format!("file://{}", page.display());
    let (ok, stdout, stderr) = run_cli(&fixture, &data, &["open", &page_url]);
    assert!(ok, "browser open failed: stdout={stdout} stderr={stderr}");
    assert!(
        stdout.contains("Go"),
        "browser open returned no page data: {stdout}"
    );
    for (verb, args, expect) in [
        ("snap", vec!["snap"], "Go"),
        ("find", vec!["find", "Go"], "Go"),
        ("act", vec!["act", "e1", "click"], "Go"),
        ("snap-again", vec!["snap"], "Go"),
    ] {
        let (ok, stdout, stderr) = run_cli(&fixture, &data, &args);
        assert!(ok, "browser {verb} failed: stdout={stdout} stderr={stderr}");
        assert!(
            stdout.contains(expect),
            "browser {verb} returned no real page data: {stdout}"
        );
    }
    let (ok, stdout, stderr) = run_cli(&fixture, &data, &["shot"]);
    assert!(ok, "browser shot failed: stdout={stdout} stderr={stderr}");
    let shot_path = stdout
        .lines()
        .find_map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .and_then(|value| {
                    value
                        .get("path")
                        .and_then(|path| path.as_str())
                        .map(str::to_owned)
                })
        })
        .unwrap_or_default();
    assert!(
        Path::new(&shot_path).is_file(),
        "screenshot was not written: {stdout}"
    );
    // Close through the CLI ends the tree.
    let (ok, _, stderr) = run_cli(&fixture, &data, &["close"]);
    assert!(ok, "browser close failed: {stderr}");
    let sandbox_pid = fixture.sandbox_pid();
    fixture.wait_watchdog_exit(30);
    wait_for(
        || !pid_alive(sandbox_pid),
        "sandbox tree after CLI close",
        15,
    );
}

#[test]
fn real_iso_browser_socket_with_long_data_dir() {
    if !bwrap_usable() {
        return;
    }
    // A data directory path of 200+ characters must not push the
    // control socket over the Unix path limit: the socket lives in
    // the short runtime directory and is recorded in the session.
    let deep = tempfile::Builder::new()
        .prefix("wefton-deep-")
        .tempdir()
        .unwrap();
    let base = deep.path().join("a".repeat(90)).join("b".repeat(90));
    let fixture = Fixture::launch_at(
        base,
        "none",
        "space-a",
        CDP_STANDIN,
        &[],
        std::process::id(),
    );
    assert!(
        fixture.lay.sock.to_string_lossy().len() < 100,
        "socket path too long: {}",
        fixture.lay.sock.display()
    );
    wait_for(
        || fixture.lay.sock.exists(),
        "control socket file in the runtime directory",
        15,
    );
    let mut client = wefton::browser_cdp::CdpClient::connect(&fixture.lay.sock, TOKEN).unwrap();
    let result = client
        .call("Target.getTargets", serde_json::json!({}), None)
        .unwrap();
    assert_eq!(
        result.get("marker").and_then(|value| value.as_str()),
        Some("INSIDE-DEBUG-ENDPOINT")
    );
    drop(client);
    drop(fixture);
}

fn run_cli_env(data: &Path, args: &[&str], env: &[(&str, &str)]) -> (bool, String, String) {
    let mut argv: Vec<std::ffi::OsString> = vec!["browser".into()];
    argv.extend(args.iter().map(std::ffi::OsString::from));
    argv.push("--data-dir".into());
    argv.push(data.as_os_str().to_owned());
    let mut command = wefton_testkit::command_from(wefton_bin());
    command.args(&argv);
    for key in [
        "WEFTON_PROJECT",
        "WEFTON_PROJECT_ID",
        "WEFTON_ACTOR",
        "WEFTON_AGENT_ID",
        "WEFTON_AGENT",
        "WEFTON_PRINCIPAL",
    ] {
        command.env_remove(key);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn data_of(fixture: &Fixture) -> PathBuf {
    fixture
        .lay
        .control_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn cdp_calls(fixture: &Fixture) -> Vec<serde_json::Value> {
    std::fs::read_to_string(fixture.lay.root.join("cdp-calls.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn title_of(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .and_then(|value| {
            value
                .get("title")
                .and_then(|t| t.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

#[test]
fn real_iso_browser_navigation_error_is_reported() {
    if !bwrap_usable() {
        return;
    }
    let space = wefton::web_fetch::space_key(None, None);
    let script = CDP_STANDIN.replace(
        r#"result = {"frameId": "frame1"}"#,
        r#"result = {"frameId": "frame1", "errorText": "net::ERR_FAILED"}"#,
    );
    assert_ne!(script, CDP_STANDIN);
    let fixture = Fixture::launch_space("none", &space, &script, &[], std::process::id());
    let data = data_of(&fixture);
    let page = fixture.lay.root.join("page.html");
    std::fs::write(&page, "<title>p</title>").unwrap();
    let (ok, stdout, stderr) =
        run_cli_env(&data, &["open", &format!("file://{}", page.display())], &[]);
    assert!(!ok, "navigation must fail: stdout={stdout} stderr={stderr}");
    assert!(
        stderr.contains("navigation failed") || stderr.contains("導覽失敗"),
        "{stderr}"
    );
}

#[test]
fn real_iso_browser_open_uses_the_real_cdp_flow() {
    if !bwrap_usable() {
        return;
    }
    // The recorded wire calls of `browser open`: a new browser context,
    // a page created in that context, an attach to the returned page,
    // and every later verb driving that page (not the blank tab).
    let space = wefton::web_fetch::space_key(None, None);
    let fixture = Fixture::launch_space("none", &space, CDP_STANDIN, &[], std::process::id());
    let data = data_of(&fixture);
    let page = fixture.lay.root.join("page.html");
    std::fs::write(&page, "<title>p</title>").unwrap();
    let page_url = format!("file://{}", page.display());
    let (ok, stdout, stderr) = run_cli_env(&data, &["open", &page_url], &[]);
    assert!(ok, "browser open failed: stdout={stdout} stderr={stderr}");
    assert_eq!(title_of(&stdout), "TAB=T2_OPENED", "{stdout}");
    let calls = cdp_calls(&fixture);
    let methods: Vec<&str> = calls
        .iter()
        .filter_map(|call| call["method"].as_str())
        .collect();
    assert!(
        !methods.contains(&"Browser.createBrowserContext"),
        "{methods:?}"
    );
    let at = |name: &str| {
        methods
            .iter()
            .position(|m| *m == name)
            .unwrap_or(usize::MAX)
    };
    assert!(
        at("Target.createBrowserContext") < at("Target.createTarget")
            && at("Target.createTarget") < at("Target.attachToTarget")
            && at("Target.attachToTarget") < at("Page.navigate")
            && at("Page.navigate") != usize::MAX,
        "{methods:?}"
    );
    let create = calls
        .iter()
        .find(|call| call["method"] == "Target.createTarget")
        .unwrap();
    assert_eq!(create["params"]["browserContextId"], "ctx1", "{create}");
    let attach = calls
        .iter()
        .find(|call| call["method"] == "Target.attachToTarget")
        .unwrap();
    assert_eq!(attach["params"]["targetId"], "T2_OPENED", "{attach}");
    let navigate = calls
        .iter()
        .find(|call| call["method"] == "Page.navigate")
        .unwrap();
    assert_eq!(navigate["session"], "S-T2_OPENED", "{navigate}");
    // Later verbs drive the opened page.
    let (ok, stdout, stderr) = run_cli_env(&data, &["snap"], &[]);
    assert!(ok, "browser snap failed: {stderr}");
    assert_eq!(title_of(&stdout), "TAB=T2_OPENED", "{stdout}");
    // A second open disposes the previous context and uses a new one.
    let (ok, stdout, stderr) = run_cli_env(&data, &["open", &page_url], &[]);
    assert!(ok, "second open failed: {stderr}");
    assert_eq!(title_of(&stdout), "TAB=T3_OPENED", "{stdout}");
    let calls = cdp_calls(&fixture);
    assert!(
        calls
            .iter()
            .any(|call| call["method"] == "Target.disposeBrowserContext"
                && call["params"]["browserContextId"] == "ctx1"),
        "the previous context is disposed"
    );
    assert!(
        calls
            .iter()
            .any(|call| call["method"] == "Target.createTarget"
                && call["params"]["browserContextId"] == "ctx2")
    );
    drop(fixture);

    // --keep: the kept profile's own browser is reused, with its
    // persistent default context on every open (no new context).
    let fixture = Fixture::launch_keep("none", &space, "work", CDP_STANDIN);
    let data = data_of(&fixture);
    let page = fixture.lay.root.join("page.html");
    std::fs::write(&page, "<title>p</title>").unwrap();
    let page_url = format!("file://{}", page.display());
    for round in 0..2 {
        let (ok, stdout, stderr) = run_cli_env(&data, &["open", &page_url, "--keep", "work"], &[]);
        assert!(
            ok,
            "kept open {round} failed: stdout={stdout} stderr={stderr}"
        );
    }
    let calls = cdp_calls(&fixture);
    assert!(
        !calls
            .iter()
            .any(|call| call["method"] == "Target.createBrowserContext"),
        "a kept profile never gets a throwaway context"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["method"] == "Target.createTarget"
                && call["params"].get("browserContextId").is_none())
            .count(),
        2,
        "both kept opens use the default context"
    );
}

#[test]
fn real_iso_browser_file_url_escapes_are_refused() {
    if !bwrap_usable() {
        return;
    }
    // Under policy none only files inside the space open. Encoded dot
    // segments, encoded slashes, links (dangling ones included) and
    // files outside are refused before any navigation.
    let space = wefton::web_fetch::space_key(None, None);
    let fixture = Fixture::launch_space("none", &space, CDP_STANDIN, &[], std::process::id());
    let data = data_of(&fixture);
    let root = fixture.lay.root.display().to_string();
    let outside = fixture.base.join("outside.html");
    std::fs::write(&outside, "host file").unwrap();
    std::os::unix::fs::symlink(&outside, fixture.lay.root.join("link.html")).unwrap();
    std::os::unix::fs::symlink(
        fixture.base.join("missing.html"),
        fixture.lay.root.join("dangling.html"),
    )
    .unwrap();
    for bad in [
        format!("file://{root}/%2e%2e/%2e%2e/%2e%2e/outside.html"),
        format!("file://{root}/..%2f..%2f..%2foutside.html"),
        format!("file://{root}/link.html"),
        format!("file://{root}/dangling.html"),
        format!("file://{}", outside.display()),
    ] {
        let (ok, stdout, stderr) = run_cli_env(&data, &["open", &bad], &[]);
        assert!(!ok, "{bad} must be refused: {stdout}");
        assert!(stderr.contains("network_denied"), "{bad}: {stderr}");
    }
    assert!(
        !cdp_calls(&fixture)
            .iter()
            .any(|call| call["method"] == "Page.navigate"),
        "no refused address may reach the browser"
    );
    assert!(!fixture.base.join("missing.html").exists());
}

#[test]
fn real_iso_browser_planted_links_are_refused() {
    if !bwrap_usable() {
        return;
    }
    // The guest can replace `web` and `shots` in its space with links
    // to host directories; the host-side writes of snap and shot must
    // refuse them and write nothing outside the space.
    let space = wefton::web_fetch::space_key(None, None);
    let fixture = Fixture::launch_space("none", &space, CDP_STANDIN, &[], std::process::id());
    let data = data_of(&fixture);
    wefton::browser_session::touch_session(
        &fixture.lay,
        serde_json::json!({"url": "about:blank", "refs": []}),
    )
    .unwrap();
    let outside = fixture.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let _ = std::fs::remove_dir_all(fixture.lay.root.join("web"));
    let _ = std::fs::remove_dir_all(&fixture.lay.shots);
    std::os::unix::fs::symlink(&outside, fixture.lay.root.join("web")).unwrap();
    std::os::unix::fs::symlink(&outside, &fixture.lay.shots).unwrap();
    let (ok, stdout, stderr) = run_cli_env(&data, &["snap"], &[]);
    assert!(!ok, "snap through a planted link must fail: {stdout}");
    assert!(stderr.contains("path_escape"), "{stderr}");
    let (ok, stdout, stderr) = run_cli_env(&data, &["shot"], &[]);
    assert!(!ok, "shot through a planted link must fail: {stdout}");
    assert!(stderr.contains("path_escape"), "{stderr}");
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing may be written outside the space"
    );
}

/// Probe for host files: everything here must be unreadable from
/// inside a browser sandbox, at its host path and under /host.
const HOST_PROBE: &str = r#"
import json, os, socket, sys
results_path = sys.argv[1]
paths = sys.argv[2:]
out = {"host_dir": os.path.exists("/host"), "wslg": os.path.exists("/mnt/wslg"), "x11": os.path.exists("/tmp/.X11-unix"), "ipc": os.readlink("/proc/self/ns/ipc"), "read": {}}
for path in paths:
    for candidate in (path, "/host" + path):
        try:
            with open(candidate, "rb") as handle:
                handle.read(16)
            out["read"][candidate] = "ok"
        except Exception as error:
            out["read"][candidate] = "fail:" + type(error).__name__
with open(results_path + ".part", "w") as handle:
    json.dump(out, handle)
os.replace(results_path + ".part", results_path)
"#;

#[test]
fn real_iso_browser_sandbox_sees_no_host() {
    if !bwrap_usable() {
        return;
    }
    // With /mnt/wslg present on the host (WSL), a browser sandbox must
    // still see no host root: not $HOME, not the data dir's logins, not
    // another space's control state, not the WSLg sockets, and not the
    // host's IPC.
    if !Path::new("/mnt/wslg").is_dir() && require_real() {
        eprintln!("note: /mnt/wslg is absent on this host; the probe still runs");
    }
    let base = std::env::temp_dir().join(format!("wefton-browser-nohost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let data = base.join("data");
    let logins = data.join("logins");
    std::fs::create_dir_all(&logins).unwrap();
    std::fs::write(logins.join("fixture-login.json"), "SYNTHETIC_LOGIN_CANARY").unwrap();
    let other = wefton::browser_session::layout(&data, "space-b", None);
    std::fs::create_dir_all(&other.control_dir).unwrap();
    std::fs::write(&other.session_file, "{\"cdp_token\": \"SYNTHETIC\"}").unwrap();
    // A canary file in the host home (outside every bound path) and
    // one beside the data dir.
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/root".into()));
    let home_canary_dir = home.join(format!(".wefton-nohost-canary-{}", std::process::id()));
    std::fs::create_dir_all(&home_canary_dir).unwrap();
    let home_canary = home_canary_dir.join("canary.txt");
    std::fs::write(&home_canary, "SYNTHETIC_HOME_CANARY").unwrap();
    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _home_guard = RemoveOnDrop(home_canary_dir.clone());
    std::fs::write(base.join("host-canary.txt"), "SYNTHETIC_HOST_CANARY").unwrap();
    let args = vec![
        "RESULTS".to_owned(),
        home_canary.display().to_string(),
        base.join("host-canary.txt").display().to_string(),
        logins.join("fixture-login.json").display().to_string(),
        other.session_file.display().to_string(),
        "/mnt/wslg/runtime-dir".to_owned(),
        "/etc/shadow".to_owned(),
    ];
    let fixture =
        Fixture::launch_at_data(base.clone(), &data, "none", "space-a", HOST_PROBE, &args);
    let results_path = fixture.lay.root.join("results.json");
    wait_for(|| results_path.is_file(), "host probe results", 60);
    let seen: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&results_path).unwrap()).unwrap();
    assert_eq!(seen["host_dir"], false, "no /host inside: {seen}");
    assert_eq!(seen["wslg"], false, "no WSLg inside: {seen}");
    assert_eq!(seen["x11"], false, "no host X11 sockets inside: {seen}");
    for (path, outcome) in seen["read"].as_object().unwrap() {
        assert!(
            outcome.as_str().unwrap_or_default().starts_with("fail"),
            "{path} must not be readable from the browser sandbox: {seen}"
        );
    }
    let host_ipc = std::fs::read_link("/proc/self/ns/ipc").unwrap();
    assert_ne!(
        seen["ipc"].as_str().unwrap_or_default(),
        host_ipc.to_string_lossy(),
        "{seen}"
    );
    drop(fixture);
}

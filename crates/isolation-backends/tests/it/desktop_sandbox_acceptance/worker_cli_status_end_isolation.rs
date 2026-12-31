//! Worker CLI, status mirror, session end, and isolation tests.
use super::*;

/// Guest probe: start a bare display server as a daemon (no auth: the
/// lifetime tests below do not need it), prove the socket serves, then exit
/// without waiting, leaving the server to the session tree.
const XVFB_DAEMON_PROBE: &str = r#"
import json, os, subprocess, time
display = ":10"
log = open("/work/xvfb.log", "w")
server = subprocess.Popen(
    ["/usr/bin/Xvfb", display, "-nolisten", "tcp", "-nolisten", "local",
     "-extension", "GLX", "-screen", "0", "800x600x8"],
    stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
    start_new_session=True, close_fds=True)
socket = "/tmp/.X11-unix/X10"
for _ in range(100):
    if os.path.exists(socket):
        break
    time.sleep(0.1)
out = {"socket": os.path.exists(socket), "xvfb_pid": server.pid,
       "display": display}
with open("/work/probe.json", "w") as handle:
    json.dump(out, handle)
"#;

/// Guest probe: an authenticated display whose cookie must not leak across
/// sessions (two-session isolation). argv[1] is our own 32 hex chars,
/// argv[2] the peer session's live cookie: ours connects, the peer's (and
/// a bogus one) must not — if the servers were ever shared, the peer's
/// real cookie would connect.
const XVFB_AUTH_PROBE: &str = r#"
import json, os, subprocess, sys, time
cookie = sys.argv[1]
peer = sys.argv[2]
display = ":10"
rc = subprocess.run(
    ["/usr/bin/xauth", "-f", "/work/Xauth", "add", display, ".", cookie],
    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL).returncode
assert rc == 0, "xauth refused the cookie"
log = open("/work/xvfb.log", "w")
server = subprocess.Popen(
    ["/usr/bin/Xvfb", display, "-nolisten", "tcp", "-nolisten", "local",
     "-extension", "GLX", "-auth", "/work/Xauth",
     "-screen", "0", "800x600x8"],
    stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
    start_new_session=True, close_fds=True)
socket = "/tmp/.X11-unix/X10"
for _ in range(100):
    if os.path.exists(socket):
        break
    time.sleep(0.1)
def shot(auth, path):
    return subprocess.run(
        ["/usr/bin/xwd", "-display", display, "-root", "-out", path],
        env={**os.environ, "XAUTHORITY": auth},
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL).returncode
own = shot("/work/Xauth", "/work/own.xwd")
subprocess.run(
    ["/usr/bin/xauth", "-f", "/work/Peer", "add", display, ".", peer],
    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL).returncode
peer_xwd = shot("/work/Peer", "/work/peer.xwd")
subprocess.run(
    ["/usr/bin/xauth", "-f", "/work/Fake", "add", display, ".",
     "0" * 32],
    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL).returncode
fake = shot("/work/Fake", "/work/fake.xwd")
try:
    entries = sorted(os.listdir("/tmp/.X11-unix"))
except OSError:
    entries = []
out = {"socket": os.path.exists(socket), "xvfb_pid": server.pid,
       "own_xwd": own, "peer_xwd": peer_xwd, "fake_xwd": fake,
       "x11_entries": entries}
with open("/work/probe.json", "w") as handle:
    json.dump(out, handle)
"#;

/// Count distinct pixels of an XWD root shot on the host (prints one int).
const HOST_XWD_COUNT: &str = r#"
import struct, sys
blob = open(sys.argv[1], "rb").read()
words = struct.unpack(">" + "I" * 20, blob[:80])
header, width, height, bpp, stride, colors = words[0], words[4], words[5], words[11], words[12], words[19]
assert bpp == 32, bpp
assert width * 4 == stride, (width, stride)
start = header + colors * 12
pixels = blob[start:start + stride * height]
print(len(set(pixels[at:at + 4] for at in range(0, len(pixels), 4))))
"#;

fn xwd_distinct_pixels(shot: &Path) -> usize {
    static NEXT_SCRIPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = NEXT_SCRIPT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let script =
        std::env::temp_dir().join(format!("wefton-xwd-{unique}-{}.py", std::process::id()));
    std::fs::write(&script, HOST_XWD_COUNT).unwrap();
    let output = std::process::Command::new("/usr/bin/python3")
        .arg(&script)
        .arg(shot)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("host xwd parse");
    let _ = std::fs::remove_file(&script);
    assert!(output.status.success(), "xwd parse failed: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn fresh_hex(bytes: usize) -> String {
    use std::io::Read;
    let mut raw = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut raw)
        .unwrap();
    raw.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Build a staged-CLI invocation for [`Session::exec_output`]: the guest
/// binary plus the `desktop` group word plus `words`.
fn cli_words(cli: &str, words: &[&str]) -> Vec<String> {
    let mut out = vec![cli.to_owned(), "desktop".to_owned()];
    out.extend(words.iter().map(|word| (*word).to_owned()));
    out
}

/// Host pids of live worker-driven Xvfb servers serving exactly
/// `display` (the guest display word on their own command line).
fn worker_xvfb_on_display(display: &str) -> Vec<u32> {
    leaked_worker_xvfb()
        .into_iter()
        .filter(|pid| {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            String::from_utf8_lossy(&cmdline)
                .replace('\0', " ")
                .split_whitespace()
                .any(|word| word == display)
        })
        .collect()
}

/// The worker entry must preserve one text argument, provide live help,
/// and leave the second ref usable. Check the app's receipt independently.
#[test]
#[ignore = "needs real bubblewrap, GTK3, Xvfb and the installed command"]
fn accept_worker_cli_desktop_text_and_change() {
    if !require_desktop_engine()
        || crate::run_with_real_helper(
            "desktop_sandbox_acceptance::worker_cli_status_end_isolation::accept_worker_cli_desktop_text_and_change",
            "WEFTON_TEST_DESKTOP_SUPERVISED",
        )
    {
        return;
    }
    let _held = DesktopLock::acquire();
    let Some(binary) = require_wefton_binary() else {
        return;
    };
    let mut session = Session::launch(
        "worker",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    let cli = session.stage_wefton(&binary);
    session.write_probe(
        "panel.py",
        r#"
import ctypes as c
g=c.CDLL("libgtk-3.so.0")
P,S=c.c_void_p,c.c_char_p
def call(fn,restype,*args):
    f=getattr(g,"gtk_"+fn)
    f.restype=restype
    f.argtypes=[type(a) for a in args]
    return f(*args)
call("init",None,P(),P())
win=P(call("window_new",P,c.c_int(0)))
box=P(call("box_new",P,c.c_int(1),c.c_int(4)))
label=P(call("label_new",P,S(b"Locker 47")))
entry=P(call("entry_new",P))
btn=P(call("button_new_with_label",P,S(b"Reserve")))
def record(widget,data):
    with open("/work/receipt","ab") as receipt:
        receipt.write(call("entry_get_text",S,entry)+b"\n")
    call("label_set_text",None,label,S(b"Saved K28"))
cb=c.CFUNCTYPE(None,P,P)(record)
g.g_signal_connect_data(btn,S(b"clicked"),cb,P(),P(),0)
call("container_add",None,win,box)
for child in (label,entry,btn): call("container_add",None,box,child)
call("widget_show_all",None,win)
call("main",None)
"#,
    );
    let mut invoke = |args: &[&str], code: i32| {
        let v = session.exec_output(args[0], &cli_words(&cli, args));
        assert_eq!(v["code"], code, "{v}");
        v[if code == 0 { "out" } else { "err" }]
            .as_str()
            .unwrap()
            .trim()
            .to_owned()
    };
    let mut view = invoke(&["start", "--app", "python3 /work/panel.py"], 0);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !view.contains("Reserve") {
        assert!(Instant::now() < deadline, "{view}");
        std::thread::sleep(Duration::from_millis(100));
        view = invoke(&["tree"], 0);
    }
    assert!(view.contains("Locker 47"), "{view}");
    let control = |word: &str| {
        view.lines()
            .find(|line| line.contains(word))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
    };
    let field = control("type");
    let reserve = control("Reserve");
    let help = invoke(&["act", field], 2);
    assert!(
        help.contains(&format!("wefton desktop act {field} type ")) && help.contains("activate"),
        "{help}"
    );
    let typed = invoke(&["act", field, "type", "New York", "--json"], 0);
    let result: Value = serde_json::from_str(&typed).unwrap();
    assert_eq!(result["value"], "New York");
    assert!(
        invoke(&["act", field, "type", "New York"], 0)
            .contains("8 characters -> 8 characters. nothing changed")
    );
    let changed = invoke(&["act", reserve, "click"], 0);
    assert_eq!(changed.lines().count(), 1);
    assert!(changed.contains("Saved K28"), "{changed}");
    assert!(invoke(&["find", "K28"], 0).contains("Saved K28"));
    assert!(invoke(&["find", "Reserve"], 0).contains(reserve));
    assert!(invoke(&["act", "e999999", "click"], 1).contains("stale_ref"));
    invoke(&["stop"], 0);
    assert_eq!(
        wefton_foundation::fs_probe::read_regular_file_bounded(&session.work.join("receipt"), 128)
            .unwrap(),
        b"New York\n"
    );
    session.close();
}

/// Acceptance 1 end to end, through the product's own launch: the worker
/// command runs locally inside the session sandbox — start a graphical
/// program, screenshot the drawn display, read the tree, stop — with the
/// freshly built `wefton` binary staged on `/work` (the guest root is
/// read-only, so the host stages it into the work bind). Then the entry
/// shape: flags before the group word still route locally as JSON, and
/// `--help` falls through to the normal dispatch with exit 0.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_worker_cli_end_to_end() {
    if !require_desktop_engine()
        || crate::run_with_real_helper(
            "desktop_sandbox_acceptance::worker_cli_status_end_isolation::accept_worker_cli_end_to_end",
            "WEFTON_TEST_DESKTOP_SUPERVISED",
        )
    {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let Some(binary) = require_wefton_binary() else {
        return;
    };
    if !Path::new("/usr/bin/xclock").exists() {
        assert!(
            !real_bwrap_required(),
            "xclock is required for the worker CLI test"
        );
        eprintln!("SKIP: /usr/bin/xclock is not installed");
        return;
    }
    let mut session = Session::launch(
        "worker",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    let cli = session.stage_wefton(&binary);
    let start = session.exec_output(
        "cli-start",
        &cli_words(&cli, &["start", "--app", "/usr/bin/xclock"]),
    );
    assert_eq!(start["code"], 0, "{start}");
    // Poll the screenshot until the clock draws; the host counts the
    // pixels itself (more than one distinct pixel proves the draw).
    let shot_path = session.work.join("shot.xwd");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut drawn = false;
    let mut last = Value::Null;
    while Instant::now() < deadline {
        let shot = session.exec_output(
            "cli-shot",
            &cli_words(&cli, &["shot", "--out", "/work/shot.xwd"]),
        );
        if shot["code"] == 0 && xwd_distinct_pixels(&shot_path) > 1 {
            drawn = true;
            last = shot;
            break;
        }
        last = shot;
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(drawn, "the clock never drew: {last}");
    let tree = session.exec_output("cli-tree", &cli_words(&cli, &["tree"]));
    assert_eq!(tree["code"], 0, "{tree}");
    let hint = tree["out"].as_str().unwrap();
    assert!(
        hint.contains("AT-SPI")
            && hint.contains("desktop shot")
            && hint.contains("desktop act 40,60 click"),
        "{tree}"
    );
    let png = session.exec_output(
        "cli-png",
        &cli_words(&cli, &["shot", "--out", "/work/clock.png", "--json"]),
    );
    assert_eq!(png["code"], 0, "{png}");
    let shot: Value = serde_json::from_str(png["out"].as_str().unwrap()).unwrap();
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(
        &session.work.join("clock.png"),
        5 * 1024 * 1024,
    )
    .unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(shot["bytes"], bytes.len());
    assert_eq!(shot["format"], "png");
    assert_eq!(shot["width"], 1280);
    assert_eq!(shot["height"], 800);
    let stop = session.exec_output("cli-stop", &cli_words(&cli, &["stop"]));
    assert_eq!(stop["code"], 0, "{stop}");
    // Flags before the group word still route to the local desktop, and
    // `--json` rides along: the start answers as one JSON object.
    let flagged = session.exec_output(
        "cli-flag-first",
        &[
            cli.clone(),
            "--json".to_owned(),
            "desktop".to_owned(),
            "start".to_owned(),
        ],
    );
    assert_eq!(flagged["code"], 0, "{flagged}");
    let answer: Value = serde_json::from_str(flagged["out"].as_str().unwrap_or("")).unwrap();
    assert_eq!(answer["ok"], true, "{flagged}");
    assert_eq!(answer["display"], ":10", "{flagged}");
    let stop = session.exec_output("cli-stop-json", &cli_words(&cli, &["stop"]));
    assert_eq!(stop["code"], 0, "{stop}");
    // `--help` is not a local-desktop call: the normal dispatch prints
    // the desktop help with exit 0, like the host.
    let help = session.exec_output("cli-help", &cli_words(&cli, &["--help"]));
    assert_eq!(help["code"], 0, "{help}");
    assert!(
        help["out"]
            .as_str()
            .is_some_and(|text| text.contains("desktop")),
        "{help}"
    );
    session.close();
    assert!(leaked_bare_xvfb().is_empty());
    assert!(leaked_worker_xvfb().is_empty());
}

/// Acceptance 4, through the product's own launch: the launch records the
/// display decision and the session cgroup, where host status reads it —
/// allowed with a live session while up, stopped once the tree is gone
/// (the decision persists; the session does not). Stopping the display
/// inside the sandbox changes nothing on the host: the session is alive,
/// and the host tracks the session, never the display. Nothing the agent
/// wrote is consulted — no state file is even written.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_status_reports_the_recorded_session() {
    if !require_desktop_engine()
        || crate::run_with_real_helper(
            "desktop_sandbox_acceptance::worker_cli_status_end_isolation::accept_status_reports_the_recorded_session",
            "WEFTON_TEST_DESKTOP_SUPERVISED",
        )
    {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let Some(binary) = require_wefton_binary() else {
        return;
    };
    // Test-owned data dir (shared into the session) so the record stays
    // readable after the session closes.
    let data = scratch_dir("recorded");
    let data = data.canonicalize().unwrap();
    let _record = RecordGuard::for_data(&data);
    let mut session = Session::launch_shared(
        "recorded",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
        "worker",
        &data,
        "agent-a",
    );
    let display = session_display(&session.data);
    assert_eq!(
        display.decision,
        wefton_isolation_backends::desktop_launch::DesktopLaunch::Enabled
    );
    assert_eq!(display.reason, "desktop_allowed");
    assert!(display.session_alive, "a fresh session reads stopped");
    let cli = session.stage_wefton(&binary);
    let start = session.exec_output(
        "recorded-start",
        &cli_words(&cli, &["start", "--app", "sleep 30"]),
    );
    assert_eq!(start["code"], 0, "{start}");
    assert!(
        !session.agent_leaf.join("desktop-session.json").exists(),
        "the engine writes no host-visible state file"
    );
    let stop = session.exec_output("recorded-stop", &cli_words(&cli, &["stop"]));
    assert_eq!(stop["code"], 0, "{stop}");
    let display = session_display(&session.data);
    assert!(
        display.session_alive,
        "stopping the display stops no session"
    );
    session.close();
    let display = session_display(&data);
    assert_eq!(
        display.decision,
        wefton_isolation_backends::desktop_launch::DesktopLaunch::Enabled
    );
    assert_eq!(display.reason, "desktop_allowed");
    assert!(!display.session_alive, "a closed session reads alive");
    let _ = std::fs::remove_dir_all(&data);
    assert!(leaked_bare_xvfb().is_empty());
    assert!(leaked_worker_xvfb().is_empty());
}

/// Acceptance 4, two sessions on one data dir: each runs its own display
/// (the in-sandbox side stays per-session), while host status tracks the
/// latest launch's session only — one record per space, latest wins.
/// Killing one session's server changes nothing on the host (the session
/// is alive; display death is visible only inside that sandbox); closing
/// the latest session stops the record even while the first session still
/// runs.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_two_sessions_share_one_record() {
    if !require_desktop_engine()
        || crate::run_with_real_helper(
            "desktop_sandbox_acceptance::worker_cli_status_end_isolation::accept_two_sessions_share_one_record",
            "WEFTON_TEST_DESKTOP_SUPERVISED",
        )
    {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let Some(binary) = require_wefton_binary() else {
        return;
    };
    let data = scratch_dir("xstat");
    let data = data.canonicalize().unwrap();
    let _record = RecordGuard::for_data(&data);
    let mut first = Session::launch_shared(
        "xstat-a",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
        "worker",
        &data,
        "agent-a",
    );
    let mut second = Session::launch_shared(
        "xstat-b",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
        "worker",
        &data,
        "agent-b",
    );
    let cli_a = first.stage_wefton(&binary);
    let cli_b = second.stage_wefton(&binary);
    let start_a = first.exec_output(
        "xstat-start-a",
        &cli_words(&cli_a, &["start", "--display", "11", "--app", "sleep 60"]),
    );
    assert_eq!(start_a["code"], 0, "{start_a}");
    let start_b = second.exec_output(
        "xstat-start-b",
        &cli_words(&cli_b, &["start", "--display", "12", "--app", "sleep 60"]),
    );
    assert_eq!(start_b["code"], 0, "{start_b}");
    let display = session_display(&second.data);
    assert!(display.session_alive, "live sessions read stopped");
    // Kill A's server behind its back (the host pid serving :11): the
    // host record does not move — A's session is alive, and the host
    // tracks sessions, not displays.
    let servers = worker_xvfb_on_display(":11");
    assert_eq!(servers.len(), 1, "one server serves :11: {servers:?}");
    kill9(servers[0]);
    let tree_b = second.exec_output("xstat-tree-b", &cli_words(&cli_b, &["tree"]));
    assert_eq!(tree_b["code"], 0, "{tree_b}");
    let display = session_display(&second.data);
    assert!(display.session_alive, "a dead display stops no session");
    // Closing the latest session stops the record, even though the first
    // session still runs: one record per space, latest wins.
    second.close();
    let display = session_display(&data);
    assert!(
        !display.session_alive,
        "the closed latest session reads alive"
    );
    first.close();
    let display = session_display(&data);
    assert!(!display.session_alive);
    let _ = std::fs::remove_dir_all(&data);
    assert!(leaked_bare_xvfb().is_empty());
    assert!(leaked_worker_xvfb().is_empty());
}

/// Start a bare display server in the session (daemonized, socket up);
/// returns the guest probe record.
fn start_bare_display(session: &mut Session, label: &str) -> Value {
    session.write_probe("daemon.py", XVFB_DAEMON_PROBE);
    let code = session.exec(label, vec!["/usr/bin/python3", "/work/daemon.py"]);
    assert_eq!(code, 0, "daemon probe: {}", session.read_probe());
    let found = session.read_probe();
    assert_eq!(found["socket"], true, "{found}");
    found
}

/// Acceptance 3, normal end: the guest stops its own display before it
/// exits; the server is already gone before the host closes the tree,
/// and nothing survives after.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_end_by_normal_exit() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "endnormal",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    let found = start_bare_display(&mut session, "daemon");
    assert!(
        !leaked_bare_xvfb().is_empty(),
        "the display never came up on the host"
    );
    // The guest stops its own display before it exits.
    let pid = found["xvfb_pid"].as_u64().unwrap().to_string();
    assert_eq!(
        session.exec("guest-stop", vec!["/bin/kill", "-TERM", pid.as_str()]),
        0
    );
    poll_empty("end-normal", 30, leaked_bare_xvfb);
    session.close();
    assert!(leaked_bare_xvfb().is_empty());
}

/// Acceptance 3, timeout: the test plays the turn runner — the tree idles
/// past a real deadline (`wait_exit` proves the expiry: no exit, full
/// wait, runtime still answering), then the production `stop()` reaps it;
/// no server survives before the close.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_end_by_timeout() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "endtimeout",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    start_bare_display(&mut session, "daemon");
    assert!(
        !leaked_bare_xvfb().is_empty(),
        "the display never came up on the host"
    );
    // The turn's wait with a short budget: the idle tree must still be
    // there when the budget runs out.
    let turn = PlatformDeadline {
        operation_id: "accept-timeout".into(),
        phase: "accept".into(),
        remaining_ms: 20_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    };
    let waited = Instant::now();
    let exit = session.process.wait_exit(&session.tree, &turn).unwrap();
    assert!(
        exit.is_none(),
        "the idle tree exited by itself instead of timing out"
    );
    assert!(
        waited.elapsed() >= Duration::from_secs(20),
        "the wait returned before the deadline expired"
    );
    assert_eq!(session.exec("still-alive", vec!["/bin/true"]), 0);
    // The runner's answer to an expired turn: the production stop.
    session
        .backend
        .stop(&session.request, &session.tree)
        .unwrap();
    poll_empty("end-timeout", 30, leaked_bare_xvfb);
    session.close();
    assert!(leaked_bare_xvfb().is_empty());
}

/// Acceptance 3, cancel: the run is cancelled mid-session and the
/// cancellation is observed through the production port; cancel alone
/// reaps nothing (the runner acts on it), then the production `stop()`
/// leaves no display process behind before the close.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_end_by_cancel() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "endcancel",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    start_bare_display(&mut session, "daemon");
    assert!(
        !leaked_bare_xvfb().is_empty(),
        "the display never came up on the host"
    );
    session.cancel.cancel();
    assert!(
        session
            .process
            .cancellation_requested(&session.request.cancel_ref)
            .unwrap(),
        "the cancel did not fire through the port"
    );
    assert_eq!(session.exec("cancel-alive", vec!["/bin/true"]), 0);
    assert!(
        !leaked_bare_xvfb().is_empty(),
        "cancel alone reaped the tree: the runner's stop proves nothing then"
    );
    session
        .backend
        .stop(&session.request, &session.tree)
        .unwrap();
    poll_empty("end-cancel", 30, leaked_bare_xvfb);
    session.close();
    assert!(leaked_bare_xvfb().is_empty());
}

/// Acceptance 3, runner killed: SIGKILL the runtime inside the sandbox.
/// The runtime is the namespace init, so the kernel reaps the namespace
/// with it — no server survives before any host cleanup runs at all, and
/// the teardown below only releases.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_end_by_runner_killed() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "endrunner",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    start_bare_display(&mut session, "daemon");
    assert!(
        !leaked_bare_xvfb().is_empty(),
        "the display never came up on the host"
    );
    let install = session.install.to_string_lossy().into_owned();
    let work = session.work.to_string_lossy().into_owned();
    // The fixture runtime runs at the guest path; attribute it through
    // the supervisor ancestor (argv alone cannot tell sessions apart).
    let runners: Vec<u32> = host_procs_with("/opt/wefton/codex")
        .into_iter()
        .filter(|pid| {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
            let base = text
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .rsplit('/')
                .next()
                .unwrap_or_default();
            base == "codex" && descends_from_own_bwrap(*pid, &work)
        })
        .collect();
    assert_eq!(runners.len(), 1, "one fixture runtime: {runners:?}");
    kill9(runners[0]);
    poll_gone("end-runner", 30, runners[0]);
    // Nothing left before any cleanup: init's death took the namespace.
    poll_empty("end-runner", 30, leaked_bare_xvfb);
    session.close_after_kill().unwrap();
    assert!(leaked_bare_xvfb().is_empty());
    assert!(host_procs_with(&install).is_empty());
}

/// Acceptance 3, host process killed: SIGKILL the sandbox supervisors
/// themselves; the kernel reaps the namespace members on its own, so no
/// server survives before any host cleanup runs at all.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_end_by_host_killed() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "endhost",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    start_bare_display(&mut session, "daemon");
    assert!(
        !leaked_bare_xvfb().is_empty(),
        "the display never came up on the host"
    );
    let work = session.work.to_string_lossy().into_owned();
    // Every bwrap layer of this session mentions the work bind; kill them
    // all (outer first) so no supervisor survives.
    let mut supervisors: Vec<u32> = host_procs_with("bwrap")
        .into_iter()
        .filter(|pid| {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            String::from_utf8_lossy(&cmdline)
                .replace('\0', " ")
                .contains(&work)
        })
        .collect();
    assert!(!supervisors.is_empty(), "no sandbox supervisor for {work}");
    supervisors.sort();
    for pid in supervisors {
        kill9(pid);
    }
    // Nothing left before any cleanup: the teardown below only releases.
    poll_empty("end-host", 30, leaked_bare_xvfb);
    poll_empty("end-host", 30, || live_pids_with(&work));
    session.close_after_kill().unwrap();
    assert!(leaked_bare_xvfb().is_empty());
    assert!(host_procs_with(&work).is_empty());
}

/// Two sessions at once have separate displays: both serve `:10` in their
/// own namespaces with different cookies, each sees only its own socket,
/// and neither the peer's live cookie nor a bogus one connects.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_two_sessions_isolated() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut first = Session::launch(
        "isoa",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    let mut second = Session::launch(
        "isob",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    let cookie_a = fresh_hex(16);
    let cookie_b = fresh_hex(16);
    assert_ne!(cookie_a, cookie_b);
    first.write_probe("auth.py", XVFB_AUTH_PROBE);
    second.write_probe("auth.py", XVFB_AUTH_PROBE);
    let code_a = first.exec(
        "auth-a",
        vec![
            "/usr/bin/python3",
            "/work/auth.py",
            cookie_a.as_str(),
            cookie_b.as_str(),
        ],
    );
    let code_b = second.exec(
        "auth-b",
        vec![
            "/usr/bin/python3",
            "/work/auth.py",
            cookie_b.as_str(),
            cookie_a.as_str(),
        ],
    );
    assert_eq!(code_a, 0, "auth probe A: {}", first.read_probe());
    assert_eq!(code_b, 0, "auth probe B: {}", second.read_probe());
    for (name, session) in [("A", &first), ("B", &second)] {
        let found = session.read_probe();
        assert_eq!(found["socket"], true, "{name}: {found}");
        assert_eq!(found["own_xwd"], 0, "{name}: {found}");
        assert_ne!(found["peer_xwd"], 0, "{name}: {found}");
        assert_ne!(found["fake_xwd"], 0, "{name}: {found}");
        assert_eq!(found["x11_entries"], json!(["X10"]), "{name}: {found}");
    }
    let auth_a = std::fs::read(first.work.join("Xauth")).unwrap();
    let auth_b = std::fs::read(second.work.join("Xauth")).unwrap();
    assert_ne!(auth_a, auth_b, "the two sessions share a cookie");
    first.close();
    second.close();
    assert!(leaked_bare_xvfb().is_empty());
}

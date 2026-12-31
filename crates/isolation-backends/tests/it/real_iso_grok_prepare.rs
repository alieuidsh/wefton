//! Real sandbox tests for Grok self-unpacked payload preparation.
//!
//! `real_iso_grok_real_binary_prepares_and_answers_initialize` runs the
//! vendor's binary from `WEFTON_REAL_GROK_BINARY` in an empty home with no
//! network (never `~/.grok`, never signs in, never sends a prompt) and
//! verifies it answers `initialize` from the read-only prepared payload.

#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use wefton_contracts::isolation_plan::MountPlanEntry;
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
use wefton_isolation_backends::bwrap_launch::{
    HostView, Scope, ScopeLimits, scoped_mounts_with_network,
};
use wefton_isolation_backends::host_inventory::view_without_homes;
use wefton_isolation_backends::reviewed_sandbox::{ReviewedLaunch, command_scoped};
use wefton_isolation_backends::runtime_prepared::{PrepareOutcome, Prepared, ensure_prepared};

const INITIALIZE_LINE: &str = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{\"fs\":{\"readTextFile\":true},\"terminal\":true},\"clientInfo\":{\"name\":\"wefton-real-iso\",\"version\":\"1\"}}}\n";

const SESSION_NEW_LINE: &str = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"session/new\",\"params\":{\"cwd\":\"/work\",\"mcpServers\":[]}}\n";

const MADE_UP_SIGN_IN: &str = "made-up-sign-in-token";

const GROK_WHOLE_ACP_STANDIN: &str = r#"#!/usr/bin/python3
import hashlib, json, os, sys

SIGN_IN = "made-up-sign-in-token"

if len(sys.argv) < 2 or sys.argv[1] != "agent":
    sys.exit(0)

home = os.environ["HOME"]
grok_home = os.environ.get("GROK_HOME", os.path.join(home, ".grok"))
rt_root = os.path.join(grok_home, "runtime")
os.makedirs(rt_root, exist_ok=True)
h = "standinhash"
open(os.path.join(rt_root, f".lock-{h}"), "a").close()
open(os.path.join(rt_root, f".host-{h}@linux"), "a").close()
target = os.path.join(rt_root, h)
stamp = os.path.join(target, ".unpacked")

def matches_unpacked():
    if not os.path.isfile(stamp):
        return False
    with open(stamp, "r", encoding="utf-8") as fh:
        lines = [line.strip() for line in fh if line.strip()]
    for line in lines:
        size_s, mtime_s, rel = line.split(" ", 2)
        try:
            st = os.lstat(os.path.join(target, rel))
        except OSError:
            return False
        if st.st_size != int(size_s) or st.st_mtime_ns != int(mtime_s):
            return False
    return bool(lines)

if not matches_unpacked():
    if os.path.exists(target):
        try:
            os.rename(target, target + ".stale")
        except OSError as exc:
            sys.stderr.write(
                f"grok: unpack Grok's background service in {rt_root}: "
                f"set aside the stale {target}: {exc.strerror} (os error {exc.errno})\n"
            )
            sys.exit(1)
    os.makedirs(target, exist_ok=True)
    os.makedirs(os.path.join(target, "cursor-worker"), exist_ok=True)
    with open(os.path.join(target, "cursor-worker", ".npmrc"), "w") as fh:
        fh.write("ignore-scripts=true\n")
    rels = ["cursor-worker/.npmrc"]
    with open(os.path.join(target, "SHA256SUMS"), "w") as sums:
        for rel in rels:
            with open(os.path.join(target, rel), "rb") as rf:
                digest = hashlib.sha256(rf.read()).hexdigest()
            sums.write(f"{digest}  ./{rel}\n")
    with open(stamp, "w") as sf:
        for rel in rels:
            st = os.lstat(os.path.join(target, rel))
            sf.write(f"{st.st_size} {st.st_mtime_ns} {rel}\n")

def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)

def signed_in():
    path = os.path.join(grok_home, "auth.json")
    try:
        with open(path, "r", encoding="utf-8") as fh:
            return SIGN_IN in fh.read()
    except OSError:
        return False

for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    rid = req["id"]
    method = req["method"]
    if method == "initialize":
        send(id=rid, result=dict(protocolVersion=1, _meta=dict(agentVersion="2.0.21-standin")))
    elif method == "session/new":
        if not signed_in():
            send(id=rid, error=dict(code=-32000, message="Authentication required", data="no auth method id provided"))
        else:
            send(id=rid, result=dict(
                sessionId="standin-session",
                models=dict(availableModels=[dict(modelId="grok-4.7"), dict(modelId="composer-2.5")], currentModelId="grok-4.7"),
                configOptions=[dict(id="model", currentValue="grok-4.7")],
            ))
    elif method == "session/set_config_option":
        send(id=rid, result={})
    elif method == "session/prompt":
        send(method="session/update", params=dict(sessionId="standin-session", update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text="standin-reply"))))
        send(id=rid, result=dict(stopReason="end_turn"))
        auth_path = os.path.join(grok_home, "auth.json")
        with open(auth_path, "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"token": SIGN_IN, "renewed": True}))
"#;

const COPILOT_WHOLE_ACP_STANDIN: &str = r#"#!/usr/bin/python3
import json, os, sys

SIGN_IN = "made-up-sign-in-token"

if "--version" in sys.argv:
    pkg = os.path.join(os.environ["HOME"], ".cache/copilot/pkg")
    deep = os.path.join(pkg, "linux-x64", "1.0.127-standin")
    os.makedirs(deep, exist_ok=True)
    with open(os.path.join(deep, ".extraction-complete"), "w", encoding="utf-8") as fh:
        fh.write("complete\n")
    with open(os.path.join(deep, "blob.bin"), "wb") as fh:
        fh.write(bytes(1_048_576))
    print("GitHub Copilot CLI 1.0.127-standin.")
    sys.exit(0)
if sys.argv[1:] != ["agent", "--no-leader", "stdio"]:
    sys.exit(0)

copilot_home = os.environ.get("COPILOT_HOME", os.path.join(os.environ["HOME"], ".copilot"))

def send(**msg):
    print(json.dumps(dict(jsonrpc="2.0", **msg)), flush=True)

def signed_in():
    path = os.path.join(copilot_home, "config.json")
    try:
        with open(path, "r", encoding="utf-8") as fh:
            return SIGN_IN in fh.read()
    except OSError:
        return False

for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    rid = req["id"]
    method = req["method"]
    if method == "initialize":
        send(id=rid, result=dict(protocolVersion=1, agentInfo=dict(name="copilot-standin", version="1.0.127")))
    elif method == "session/new":
        if not signed_in():
            send(id=rid, error=dict(code=-32000, message="Sign in required"))
        else:
            send(id=rid, result=dict(
                sessionId="copilot-standin",
                models=dict(availableModels=[dict(modelId="claude-sonnet-5.5")], currentModelId="claude-sonnet-5.5"),
                configOptions=[dict(id="model", currentValue="claude-sonnet-5.5"), dict(id="reasoning_effort", currentValue="medium")],
            ))
    elif method in ("session/set_config_option", "session/set_model"):
        send(id=rid, result={})
    elif method == "session/prompt":
        send(method="session/update", params=dict(sessionId="copilot-standin", update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text="copilot-standin-reply"))))
        send(id=rid, result=dict(stopReason="end_turn"))
        with open(os.path.join(copilot_home, "config.json"), "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"token": SIGN_IN, "renewed": True}))
"#;

const REALISTIC_STANDIN: &str = r#"#!/usr/bin/python3
import hashlib, os, sys

if len(sys.argv) < 2 or sys.argv[1] != "agent":
    sys.exit(0)

home = os.environ["HOME"]
rt_root = os.path.join(home, ".grok", "runtime")
os.makedirs(rt_root, exist_ok=True)
h = "standinhash"
open(os.path.join(rt_root, f".lock-{h}"), "a").close()
open(os.path.join(rt_root, f".host-{h}@linux"), "a").close()
target = os.path.join(rt_root, h)
stamp = os.path.join(target, ".unpacked")

def matches_unpacked():
    if not os.path.isfile(stamp):
        return False
    with open(stamp, "r", encoding="utf-8") as fh:
        lines = [line.strip() for line in fh if line.strip()]
    for line in lines:
        size_s, mtime_s, rel = line.split(" ", 2)
        try:
            st = os.lstat(os.path.join(target, rel))
        except OSError:
            return False
        if st.st_size != int(size_s) or st.st_mtime_ns != int(mtime_s):
            return False
    return bool(lines)

if not matches_unpacked():
    if os.path.exists(target):
        try:
            os.rename(target, target + ".stale")
        except OSError as exc:
            sys.stderr.write(
                f"grok: unpack Grok's background service in {rt_root}: "
                f"set aside the stale {target}: {exc.strerror} (os error {exc.errno})\n"
            )
            sys.exit(1)
    os.makedirs(target, exist_ok=True)
    os.makedirs(os.path.join(target, "cursor-worker"), exist_ok=True)
    with open(os.path.join(target, "cursor-worker", ".npmrc"), "w") as fh:
        fh.write("ignore-scripts=true\n")
    svc = os.path.join(target, "service.sh")
    with open(svc, "w") as fh:
        fh.write(
            '#!/bin/sh\n'
            'IFS= read -r line\n'
            'echo \'{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"_meta":{"agentVersion":"2.0.21-standin"}}}\'\n'
        )
    os.chmod(svc, 0o755)
    rels = ["cursor-worker/.npmrc", "service.sh"]
    with open(os.path.join(target, "SHA256SUMS"), "w") as sums:
        for rel in rels:
            with open(os.path.join(target, rel), "rb") as rf:
                digest = hashlib.sha256(rf.read()).hexdigest()
            sums.write(f"{digest}  ./{rel}\n")
    with open(stamp, "w") as sf:
        for rel in rels:
            st = os.lstat(os.path.join(target, rel))
            sf.write(f"{st.st_size} {st.st_mtime_ns} {rel}\n")

os.execv(os.path.join(target, "service.sh"), [os.path.join(target, "service.sh")])
"#;

fn namespace_unavailable(reason: &str) -> bool {
    [
        "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.",
        "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.",
        "bwrap: unshare failed: Operation not permitted",
        "bwrap: Creating new namespace failed: Operation not permitted",
        "bwrap: Creating new namespace failed: Resource temporarily unavailable",
    ]
    .iter()
    .any(|message| reason.contains(message))
}

fn require_real_bwrap() -> bool {
    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|value| value == "1");
    let probe = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    match probe {
        Ok(output) if output.status.success() => true,
        Ok(output)
            if namespace_unavailable(&String::from_utf8_lossy(&output.stderr)) && !required =>
        {
            eprintln!("SKIP REAL-ISO: bwrap namespaces unavailable");
            false
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !required => {
            eprintln!("SKIP REAL-ISO: bwrap unavailable");
            false
        }
        result => panic!("REAL-ISO bubblewrap probe failed: {result:?}"),
    }
}

#[allow(unsafe_code)]
fn inherit_without_cloexec(fd: std::os::fd::RawFd) -> std::io::Result<OwnedFd> {
    let duped = unsafe { libc::fcntl(fd, libc::F_DUPFD, 3) };
    if duped < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duped) })
}

fn grok_turn_mounts(
    host_home: &Path,
    data: &Path,
    project: &Path,
    state_src: &Path,
    prepared: &Prepared,
    exe_fd: u32,
) -> Vec<String> {
    const STATE_GUEST: &str = "/var/lib/wefton-state";
    let masks = view_without_homes(
        &[host_home.display().to_string()],
        data,
        std::slice::from_ref(&project.display().to_string()),
        &[],
        &[],
        Vec::new(),
    )
    .expect("host inventory masks");
    let plans: Vec<MountPlanEntry> = masks
        .iter()
        .filter_map(|mask| mask.host_view_entry(mask.path.to_str()?))
        .collect();
    let view = HostView::new(&plans, Some(data), data);
    let payload_bind = LinuxBind {
        source_identity: prepared.source.to_string_lossy().into_owned(),
        source: prepared.source.clone(),
        destination: PathBuf::from(STATE_GUEST).join(&prepared.guest_suffix),
        access: LinuxMountAccess::ReadOnly,
    };
    let state_bind = LinuxBind {
        source_identity: state_src.to_string_lossy().into_owned(),
        source: state_src.to_path_buf(),
        destination: PathBuf::from(STATE_GUEST),
        access: LinuxMountAccess::ReadWrite,
    };
    let runtime_bind = LinuxBind {
        source_identity: format!("/proc/self/fd/{exe_fd}"),
        source: PathBuf::from(format!("/proc/self/fd/{exe_fd}")),
        destination: PathBuf::from("/opt/tool"),
        access: LinuxMountAccess::ReadOnly,
    };
    let mut mounts = scoped_mounts_with_network(
        project,
        Some(view),
        &std::env::current_exe().expect("current exe"),
        false,
        &[&state_bind, &payload_bind, &runtime_bind],
        Path::new("/work"),
        Some("xai.grok"),
        false,
    )
    .expect("turn mounts");
    let mut net_cmd = Command::new("network-files-args");
    wefton_isolation_backends::bwrap_launch::network_files::bind_at_paths(&mut net_cmd)
        .expect("network files");
    let network: Vec<String> = net_cmd
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if let Some(pos) = mounts.iter().position(|arg| arg == "--die-with-parent") {
        mounts.splice(pos + 1..pos + 1, network);
    }
    mounts.extend([
        "--setenv".into(),
        "HOME".into(),
        STATE_GUEST.into(),
        "--setenv".into(),
        "GROK_HOME".into(),
        format!("{STATE_GUEST}/.grok"),
        "--setenv".into(),
        "GROK_DISABLE_AUTOUPDATER".into(),
        "1".into(),
        "--setenv".into(),
        "PATH".into(),
        "/usr/bin:/bin".into(),
        "--chdir".into(),
        "/work".into(),
        "--".into(),
        "/opt/tool".into(),
        "agent".into(),
        "--no-leader".into(),
        "stdio".into(),
    ]);
    mounts
}

fn seed_grok_sign_in(state: &Path, token: &str) {
    std::fs::create_dir_all(state.join(".grok")).unwrap();
    std::fs::write(
        state.join(".grok/auth.json"),
        format!(r#"{{"token":"{token}"}}"#),
    )
    .unwrap();
}

fn run_turn_launch_lines(
    binary: &Path,
    version: &str,
    identity: &str,
    seed_auth: Option<&str>,
    lines: &[&str],
) -> String {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let data = dir.path().join("data");
    let host_home = dir.path().join("host");
    let project = dir.path().join("project");
    let state = dir.path().join("seat-state");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    if let Some(token) = seed_auth {
        seed_grok_sign_in(&state, token);
    }
    let bwrap = Path::new("/usr/bin/bwrap");
    let prepared = match ensure_prepared(&data, "xai.grok", version, identity, binary, bwrap)
        .expect("ensure_prepared succeeds")
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready payload, got {other:?}"),
    };
    let file = std::fs::File::open(binary).expect("open binary");
    let held = inherit_without_cloexec(file.as_raw_fd()).expect("inherit fd");
    let exe_fd = held.as_raw_fd() as u32;
    let mounts = grok_turn_mounts(&host_home, &data, &project, &state, &prepared, exe_fd);
    let mut child = Command::new(bwrap)
        .args(&mounts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn turn sandbox");
    drop(held);
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        stdin.write_all(line.as_bytes()).unwrap();
    }
    stdin.flush().unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn run_turn_launch_initialize(binary: &Path, version: &str, identity: &str) -> serde_json::Value {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let data = dir.path().join("data");
    let host_home = dir.path().join("host");
    let project = dir.path().join("project");
    let state = dir.path().join("seat-state");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let bwrap = Path::new("/usr/bin/bwrap");
    let prepared = match ensure_prepared(&data, "xai.grok", version, identity, binary, bwrap)
        .expect("ensure_prepared succeeds")
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready payload, got {other:?}"),
    };
    let file = std::fs::File::open(binary).expect("open binary");
    let held = inherit_without_cloexec(file.as_raw_fd()).expect("inherit fd");
    let exe_fd = held.as_raw_fd() as u32;
    let mounts = grok_turn_mounts(&host_home, &data, &project, &state, &prepared, exe_fd);
    let mut child = Command::new(bwrap)
        .args(&mounts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn turn sandbox");
    drop(held);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(INITIALIZE_LINE.as_bytes()).unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|value| value.get("id").and_then(serde_json::Value::as_u64) == Some(1))
        .unwrap_or_else(|| panic!("no initialize answer in stdout: {stdout}"))
}

fn run_prepare_then_initialize(binary: &Path, version: &str, identity: &str) -> serde_json::Value {
    let dir = wefton_testkit::ForceTempDir::new().expect("tempdir");
    let data = dir.path().join("data");
    let bwrap = Path::new("/usr/bin/bwrap");
    let prepared = match ensure_prepared(&data, "xai.grok", version, identity, binary, bwrap)
        .expect("ensure_prepared succeeds")
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready payload, got {other:?}"),
    };
    let home = dir.path().join("turn-home");
    let work = dir.path().join("turn-work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let lock = wefton_isolation_backends::run_lease_sync::start_installed(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data.clone(),
            runtime: "xai.grok".into(),
            install: "host-fixture".into(),
        },
    )
    .expect("the install's shared lock");
    let scope = Scope::detect(ScopeLimits::probe(), std::time::Duration::from_secs(30))
        .expect("the user scope of the sandbox");
    let mut cmd = command_scoped(
        &ReviewedLaunch {
            bwrap,
            binary,
            guest_exe: "/opt/tool",
            argv: &["agent", "--no-leader", "stdio"],
            env: &[
                ("GROK_HOME", "/var/lib/wefton-state/.grok"),
                ("GROK_DISABLE_AUTOUPDATER", "1"),
            ],
            home_src: Some(&home),
            home_guest: "/var/lib/wefton-state",
            work_src: Some(&work),
            chdir: "/work",
            payload: Some((&prepared.source, &prepared.guest_suffix)),
            networked: false,
        },
        &scope,
        &lock,
    )
    .expect("reviewed_sandbox::command");
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn sandbox");
    let mut stdin = child.take_stdin().unwrap();
    stdin.write_all(INITIALIZE_LINE.as_bytes()).unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|value| value.get("id").and_then(serde_json::Value::as_u64) == Some(1))
        .unwrap_or_else(|| panic!("no initialize answer in stdout: {stdout}"))
}

#[test]
fn real_iso_grok_turn_standin_session_new_with_seat_auth() {
    if !require_real_bwrap() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let binary = dir.path().join("grok-whole-standin");
    std::fs::write(&binary, GROK_WHOLE_ACP_STANDIN).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o500)).unwrap();
    let stdout = run_turn_launch_lines(
        &binary,
        "2.0.21-standin",
        "whole-turn",
        Some(MADE_UP_SIGN_IN),
        &[INITIALIZE_LINE, SESSION_NEW_LINE],
    );
    let reply = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|value| value.get("id").and_then(serde_json::Value::as_u64) == Some(2))
        .unwrap_or_else(|| panic!("no session/new answer in stdout: {stdout}"));
    assert_eq!(reply["result"]["sessionId"], "standin-session");
    assert!(
        reply["result"]["models"]["availableModels"]
            .as_array()
            .is_some_and(|models| !models.is_empty()),
        "{reply}"
    );
}

#[test]
fn real_iso_grok_turn_standin_session_new_without_seat_auth_fails() {
    if !require_real_bwrap() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let binary = dir.path().join("grok-whole-standin");
    std::fs::write(&binary, GROK_WHOLE_ACP_STANDIN).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o500)).unwrap();
    let stdout = run_turn_launch_lines(
        &binary,
        "2.0.21-standin",
        "whole-turn-no-auth",
        None,
        &[INITIALIZE_LINE, SESSION_NEW_LINE],
    );
    let reply = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|value| value.get("id").and_then(serde_json::Value::as_u64) == Some(2))
        .unwrap_or_else(|| panic!("no session/new answer in stdout: {stdout}"));
    assert_eq!(reply["error"]["code"], -32000);
}

#[test]
fn real_iso_copilot_turn_standin_session_new_with_seat_sign_in() {
    if !require_real_bwrap() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let binary = dir.path().join("copilot-whole-standin");
    std::fs::write(&binary, COPILOT_WHOLE_ACP_STANDIN).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o500)).unwrap();
    let data = dir.path().join("data");
    let host_home = dir.path().join("host");
    let project = dir.path().join("project");
    let state = dir.path().join("seat-state");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(state.join(".copilot")).unwrap();
    std::fs::write(
        state.join(".copilot/config.json"),
        format!(r#"{{"token":"{MADE_UP_SIGN_IN}"}}"#),
    )
    .unwrap();
    let prepared = match ensure_prepared(
        &data,
        "github.copilot",
        "1.0.127-standin",
        "copilot-whole",
        &binary,
        Path::new("/usr/bin/bwrap"),
    )
    .unwrap()
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    let masks = view_without_homes(
        &[host_home.display().to_string()],
        &data,
        std::slice::from_ref(&project.display().to_string()),
        &[],
        &[],
        Vec::new(),
    )
    .unwrap();
    let plans: Vec<MountPlanEntry> = masks
        .iter()
        .filter_map(|mask| mask.host_view_entry(mask.path.to_str()?))
        .collect();
    let view = HostView::new(&plans, Some(&data), &data);
    const STATE_GUEST: &str = "/var/lib/wefton-state";
    let state_bind = LinuxBind {
        source_identity: state.to_string_lossy().into_owned(),
        source: state.clone(),
        destination: PathBuf::from(STATE_GUEST),
        access: LinuxMountAccess::ReadWrite,
    };
    let payload_bind = LinuxBind {
        source_identity: prepared.source.to_string_lossy().into_owned(),
        source: prepared.source.clone(),
        destination: PathBuf::from(STATE_GUEST).join(&prepared.guest_suffix),
        access: LinuxMountAccess::ReadOnly,
    };
    let file = std::fs::File::open(&binary).unwrap();
    let held = inherit_without_cloexec(file.as_raw_fd()).unwrap();
    let exe_fd = held.as_raw_fd() as u32;
    let runtime_bind = LinuxBind {
        source_identity: format!("/proc/self/fd/{exe_fd}"),
        source: PathBuf::from(format!("/proc/self/fd/{exe_fd}")),
        destination: PathBuf::from("/opt/tool"),
        access: LinuxMountAccess::ReadOnly,
    };
    let mut mounts = scoped_mounts_with_network(
        &project,
        Some(view),
        &std::env::current_exe().unwrap(),
        false,
        &[&state_bind, &payload_bind, &runtime_bind],
        Path::new("/work"),
        Some("github.copilot"),
        false,
    )
    .unwrap();
    mounts.extend([
        "--setenv".into(),
        "HOME".into(),
        STATE_GUEST.into(),
        "--setenv".into(),
        "COPILOT_HOME".into(),
        format!("{STATE_GUEST}/.copilot"),
        "--setenv".into(),
        "PATH".into(),
        "/usr/bin:/bin".into(),
        "--chdir".into(),
        "/work".into(),
        "--".into(),
        "/opt/tool".into(),
        "agent".into(),
        "--no-leader".into(),
        "stdio".into(),
    ]);
    let mut child = Command::new("/usr/bin/bwrap")
        .args(&mounts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(held);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(INITIALIZE_LINE.as_bytes()).unwrap();
    stdin.write_all(SESSION_NEW_LINE.as_bytes()).unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{:?}", output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|value| value.get("id").and_then(serde_json::Value::as_u64) == Some(2))
        .unwrap_or_else(|| panic!("no session/new answer in stdout: {stdout}"));
    assert_eq!(reply["result"]["sessionId"], "copilot-standin");
}

#[test]
fn real_iso_grok_turn_launch_answers_initialize() {
    if !require_real_bwrap() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let binary = dir.path().join("grok-standin");
    std::fs::write(&binary, REALISTIC_STANDIN).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o500)).unwrap();
    let reply = run_turn_launch_initialize(&binary, "2.0.21-standin", "standin-turn");
    assert_eq!(reply["result"]["protocolVersion"], 1);
    assert_eq!(reply["result"]["_meta"]["agentVersion"], "2.0.21-standin");
}

#[test]
fn real_iso_grok_turn_launch_without_repair_fails_on_vendor_npmrc_cover() {
    if !require_real_bwrap() {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let binary = dir.path().join("grok-standin");
    std::fs::write(&binary, REALISTIC_STANDIN).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o500)).unwrap();
    let data = dir.path().join("data");
    let host_home = dir.path().join("host");
    let project = dir.path().join("project");
    let state = dir.path().join("seat-state");
    std::fs::create_dir_all(&host_home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let bwrap = Path::new("/usr/bin/bwrap");
    let prepared = match ensure_prepared(
        &data,
        "xai.grok",
        "2.0.21-standin",
        "regression",
        &binary,
        bwrap,
    )
    .unwrap()
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    let file = std::fs::File::open(&binary).unwrap();
    let held = inherit_without_cloexec(file.as_raw_fd()).unwrap();
    let exe_fd = held.as_raw_fd() as u32;
    let mut mounts = grok_turn_mounts(&host_home, &data, &project, &state, &prepared, exe_fd);
    let guest_npmrc = PathBuf::from("/var/lib/wefton-state")
        .join(&prepared.guest_suffix)
        .join("cursor-worker/.npmrc");
    let cover = [
        "--ro-bind".to_string(),
        "/dev/null".to_string(),
        guest_npmrc.to_string_lossy().into_owned(),
    ];
    let pos = mounts
        .iter()
        .position(|arg| arg == "--")
        .expect("bwrap argv separator");
    mounts.splice(pos..pos, cover);
    let mut child = Command::new(bwrap)
        .args(&mounts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(held);
    child
        .stdin
        .take()
        .unwrap()
        .write_all(INITIALIZE_LINE.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        !output.status.success(),
        "simulated pre-repair npmrc cover must block initialize: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("busy") || stderr.contains("Resource"),
        "stderr={stderr}"
    );
}

#[test]
fn real_iso_grok_standin_prepares_and_answers_initialize() {
    use std::os::unix::fs::PermissionsExt;
    let dir = wefton_testkit::ForceTempDir::new().unwrap();
    let binary = dir.path().join("grok-standin");
    std::fs::write(&binary, REALISTIC_STANDIN).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o500)).unwrap();
    let reply = run_prepare_then_initialize(&binary, "2.0.21-standin", "standin-id");
    assert_eq!(reply["result"]["protocolVersion"], 1);
    assert_eq!(reply["result"]["_meta"]["agentVersion"], "2.0.21-standin");
}

#[test]
fn real_iso_grok_real_binary_prepares_and_answers_initialize() {
    let Some(path) = std::env::var_os("WEFTON_REAL_GROK_BINARY") else {
        eprintln!("skipped: WEFTON_REAL_GROK_BINARY is not set");
        return;
    };
    let binary = std::path::PathBuf::from(path);
    if !binary.is_file() {
        eprintln!(
            "skipped: WEFTON_REAL_GROK_BINARY does not exist: {}",
            binary.display()
        );
        return;
    }
    let reply = run_prepare_then_initialize(&binary, "2.0.21", "real-grok-2.0.21");
    assert_eq!(reply["result"]["protocolVersion"], 1);
    let version = reply["result"]["_meta"]["agentVersion"]
        .as_str()
        .unwrap_or("");
    assert!(!version.is_empty(), "missing agentVersion in {reply}");
}

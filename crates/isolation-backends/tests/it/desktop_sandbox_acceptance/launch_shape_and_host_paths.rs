//! Launch shape and host display path probes and tests.
use super::*;

/// Guest probe: the launch shape for desktop — binaries under every
/// system path, the read-only mode markers as mounts, the worker channel,
/// dirs, and a clean display environment. Writes `/work/probe.json`.
pub(super) const SHAPE_PROBE: &str = r#"
import json, os, stat, sys
out = {}
DEST = sys.argv[1] if len(sys.argv) > 1 else "/work/probe.json"
def mode(path):
    try:
        return oct(os.stat(path).st_mode & 0o7777)
    except OSError:
        return None
mounts = {}
try:
    for line in open("/proc/self/mountinfo"):
        parts = line.split()
        if len(parts) > 5:
            mounts[parts[4]] = parts[5].split(",")[0]
except OSError:
    pass
out["enabled_marker"] = mounts.get("/run/wefton-desktop/enabled")
out["refused_marker"] = mounts.get("/run/wefton-desktop/refused")
for name in ["Xvfb", "xwd", "xauth"]:
    for prefix in ["/usr/bin", "/bin"]:
        path = prefix + "/" + name
        out["exe:" + path] = os.path.isfile(path) and os.access(path, os.X_OK)
out["xvfb"] = out["exe:/usr/bin/Xvfb"]
out["xwd"] = out["exe:/usr/bin/xwd"]
out["xauth"] = out["exe:/usr/bin/xauth"]
try:
    out["xvfb_runs"] = os.spawnlp(os.P_WAIT, "/usr/bin/Xvfb", "Xvfb", "-help") == 0
except OSError:
    out["xvfb_runs"] = False
out["channel_socket"] = os.path.exists("/run/wefton-worker/cli.sock")
out["worker_cli"] = os.path.isfile("/run/wefton-worker/bin/wefton") and os.access("/run/wefton-worker/bin/wefton", os.X_OK)
out["x11_dir"] = os.path.isdir("/tmp/.X11-unix")
out["x11_mode"] = mode("/tmp/.X11-unix")
out["x11_writable"] = False
try:
    probe = "/tmp/.X11-unix/.probe-w"
    open(probe, "w").write("x")
    os.unlink(probe)
    out["x11_writable"] = True
except OSError:
    pass
out["runtime_dir"] = os.path.isdir("/tmp/wefton-desktop")
out["runtime_mode"] = mode("/tmp/wefton-desktop")
out["refused"] = os.path.isdir("/tmp/wefton-desktop/refused")
for name in ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS"]:
    out["env_" + name] = os.environ.get(name)
out["codex_home"] = os.environ.get("CODEX_HOME")
with open(DEST, "w") as handle:
    json.dump(out, handle)
"#;

/// Guest probe: every host display path from the task's self-check must be
/// unreachable. argv[1] is a host abstract-socket canary name the host
/// listens on. Connect failures record their errno, so the test tells the
/// mechanism apart: ECONNREFUSED on an isolated network (a fresh abstract
/// namespace holds no listener), EACCES or EPERM under the Landlock wrap
/// (the kernel refused the connect), a connect on the unscoped control.
pub(super) const HOST_PROBE: &str = r#"
import json, os, socket, subprocess
out = {}
canary = "\0" + __import__("sys").argv[1]
uid = os.getuid()
def try_connect(path):
    try:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(3)
        sock.connect(path)
        sock.close()
        return {"reachable": True, "errno": 0}
    except OSError as error:
        return {"reachable": False, "errno": error.errno}
# 1. Abstract sockets: the live host canary (and the host's own X entry).
out["abstract_canary"] = try_connect(canary)
out["abstract_x0"] = try_connect("\0/tmp/.X11-unix/X0")
# 2. Leaked environment: the run injects hostile display values on the
# host side, and none may arrive here.
for name in ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"]:
    out["env_" + name] = os.environ.get(name)
# 3. The private X11 dir must hold no host socket (X0 in particular).
try:
    out["x11_entries"] = sorted(os.listdir("/tmp/.X11-unix"))
except OSError as error:
    out["x11_entries"] = ["ERROR:" + str(error)]
# 4. Wayland: no runtime dir from the environment, and the fixed host
# paths stay unreachable (the user runtime, its host-view mirror, WSLg).
out["runtime_entries"] = []
runtime = os.environ.get("XDG_RUNTIME_DIR")
if runtime:
    try:
        out["runtime_entries"] = sorted(os.listdir(runtime))
    except OSError as error:
        out["runtime_entries"] = ["ERROR:" + str(error)]
out["user_runtime_dir"] = os.path.exists("/run/user/%d" % uid)
out["host_user_runtime_dir"] = os.path.exists("/host/run/user/%d" % uid)
# WSLg's folder is hidden by an empty overlay when a host view exists, so
# the seal is emptiness (or absence off WSL), never mere existence.
try:
    out["host_wslg_entries"] = sorted(os.listdir("/host/mnt/wslg"))
except OSError:
    out["host_wslg_entries"] = []
# 5. D-Bus: no session address, no user bus by fixed path, and no
# system bus socket either.
out["user_bus"] = os.path.exists("/run/user/%d/bus" % uid)
out["host_user_bus"] = os.path.exists("/host/run/user/%d/bus" % uid)
out["system_bus"] = os.path.exists("/run/dbus/system_bus_socket")
# 6. Clipboard: with no display there is no selection to paste from.
# A clipboard helper, if one is even installed, must fail against the
# host's display; its absence is reported, never a pass by itself.
out["clipboard"] = "missing-helper"
for helper in ["xclip", "xsel"]:
    path = "/usr/bin/" + helper
    if os.access(path, os.X_OK):
        try:
            done = subprocess.run(
                [path, "-o", "-display", ":0"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=10)
            out["clipboard"] = "exit-%d" % done.returncode
        except (OSError, subprocess.SubprocessError):
            out["clipboard"] = "failed"
        break
# 7. The host view shows no live host runtime: /host/run and /host/tmp are
# sealed, and no host X socket is visible by path.
out["host_run_sealed"] = not os.path.exists("/host/run/.X11-unix") and (
    not os.path.isdir("/host/run") or os.listdir("/host/run") == [])
out["host_tmp_sealed"] = not os.path.isdir("/host/tmp") or os.listdir("/host/tmp") == []
with open("/work/probe.json", "w") as handle:
    json.dump(out, handle)
"#;

/// Acceptance 1 (launch shape): a desktop space gets the display server
/// and helpers visible, a private writable X11 dir, the runtime dir, and
/// no display environment from the host.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_enabled_launch_shape() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch(
        "shape",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    session.write_probe("probe.py", SHAPE_PROBE);
    let code = session.exec("shape", vec!["/usr/bin/python3", "/work/probe.py"]);
    assert_eq!(code, 0, "shape probe: {}", session.read_probe());
    let found = session.read_probe();
    assert_eq!(found["xvfb"], true, "{found}");
    assert_eq!(found["xwd"], true, "{found}");
    assert_eq!(found["xauth"], true, "{found}");
    assert_eq!(found["xvfb_runs"], true, "{found}");
    assert_eq!(found["channel_socket"], true, "{found}");
    assert_eq!(found["worker_cli"], true, "{found}");
    assert_eq!(found["enabled_marker"], "ro", "{found}");
    assert_eq!(found["refused_marker"], Value::Null, "{found}");
    assert_eq!(found["x11_dir"], true, "{found}");
    assert_eq!(found["x11_mode"], "0o1777", "{found}");
    assert_eq!(found["x11_writable"], true, "{found}");
    assert_eq!(found["runtime_dir"], true, "{found}");
    assert_eq!(found["runtime_mode"], "0o700", "{found}");
    assert_eq!(found["refused"], false, "{found}");
    assert_private_display(&found);
    assert_eq!(found["codex_home"], "/var/lib/wefton-state", "{found}");
    session.close();
}

fn assert_private_display(found: &Value) {
    assert_eq!(found["env_DISPLAY"], ":10", "{found}");
    assert_eq!(
        found["env_XAUTHORITY"], "/tmp/wefton-desktop/Xauthority",
        "{found}"
    );
    assert_eq!(
        found["env_DBUS_SESSION_BUS_ADDRESS"], "unix:path=/tmp/wefton-desktop/run/bus.sock",
        "{found}"
    );
    assert_eq!(found["env_WAYLAND_DISPLAY"], Value::Null, "{found}");
}

/// Acceptance 1 (disabled): a reviewer has a worker channel but no display.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_disabled_launch_shape() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch_as(
        "plain",
        "plain",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
        "reviewer",
    );
    session.write_probe("probe.py", SHAPE_PROBE);
    // The reviewer has a read-only work directory.
    let code = session.exec(
        "plain-shape",
        vec![
            "/usr/bin/python3",
            "/work/probe.py",
            "/var/lib/wefton-state/shape.json",
        ],
    );
    assert_eq!(code, 0);
    let found: Value =
        serde_json::from_slice(&std::fs::read(session.agent_leaf.join("shape.json")).unwrap())
            .unwrap();
    assert_eq!(found["xvfb"], true, "{found}");
    assert_eq!(found["channel_socket"], true, "{found}");
    assert_eq!(found["worker_cli"], true, "{found}");
    assert_eq!(found["enabled_marker"], Value::Null, "{found}");
    assert_eq!(found["refused_marker"], Value::Null, "{found}");
    assert_eq!(found["runtime_dir"], false, "{found}");
    assert_eq!(found["refused"], false, "{found}");
    session.close();
}

/// Acceptance 1 (role): a read-only role with a worker CLI still gets no
/// display: no marker and no folder.
/// (The researcher holds a channel endpoint, so the channel rides along —
/// only the display rule refuses it.)
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_researcher_role_gets_no_display() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut session = Session::launch_as(
        "role",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
        "researcher",
    );
    session.write_probe("probe.py", SHAPE_PROBE);
    // Read-only role: the work dir may be read-only, so the probe reports
    // through the always-writable state bind.
    let code = session.exec(
        "role-shape",
        vec![
            "/usr/bin/python3",
            "/work/probe.py",
            "/var/lib/wefton-state/shape.json",
        ],
    );
    let leaf = session.agent_leaf.clone();
    let found: Value = serde_json::from_str(
        &std::fs::read_to_string(leaf.join("shape.json"))
            .unwrap_or_else(|_| panic!("shape probe exit {code}; leaf: {}", leaf.display())),
    )
    .unwrap();
    assert_eq!(code, 0, "shape probe: {found}");
    assert_eq!(found["channel_socket"], true, "{found}");
    assert_eq!(found["worker_cli"], true, "{found}");
    assert_eq!(found["enabled_marker"], Value::Null, "{found}");
    assert_eq!(found["refused_marker"], Value::Null, "{found}");
    assert_eq!(found["runtime_dir"], false, "{found}");
    assert_eq!(found["refused"], false, "{found}");
    session.close();
}

/// Acceptance 2 and the task's self-check on an isolated network:
/// abstract sockets (a live host canary plus the host's own X entry),
/// leaked environment, the private X11 dir, Wayland paths, the D-Bus user
/// and system buses, the clipboard, and the host view of the live runtime
/// are all unreachable from the sandbox. The errno pins the mechanism:
/// ECONNREFUSED out of a fresh abstract namespace (no listener there),
/// never a silent socket failure.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_host_display_paths_unreachable() {
    use std::os::linux::net::SocketAddrExt as _;
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    // A host service on an abstract socket: the backlog takes the connect,
    // so only the sandbox boundary can refuse the guest.
    let canary = format!("wefton-abstract-{}", std::process::id());
    let address = std::os::unix::net::SocketAddr::from_abstract_name(canary.as_bytes()).unwrap();
    let _host_service = std::os::unix::net::UnixListener::bind_addr(&address).unwrap();
    let mut session = Session::launch(
        "hostprobe",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    session.write_probe("probe.py", HOST_PROBE);
    let code = session.exec(
        "host-probe",
        vec!["/usr/bin/python3", "/work/probe.py", canary.as_str()],
    );
    assert_eq!(code, 0, "host probe: {}", session.read_probe());
    let found = session.read_probe();
    assert_host_probe_unreachable(&found, &[libc::ECONNREFUSED]);
    session.close();
}

/// The shared unreachable-shape asserts for the host probe: no abstract
/// connect (with one of the mechanism's errnos — never an absence errno
/// where a refusal belongs), only private display variables, no host sockets by
/// path, no bus, no clipboard, a sealed host view.
pub(super) fn assert_host_probe_unreachable(found: &Value, errnos: &[i32]) {
    assert_eq!(found["abstract_canary"]["reachable"], false, "{found}");
    let errno = found["abstract_canary"]["errno"].as_i64();
    assert!(
        errnos.iter().any(|want| Some(i64::from(*want)) == errno),
        "canary errno {errno:?} is not among {errnos:?}: {found}"
    );
    assert_eq!(found["abstract_x0"]["reachable"], false, "{found}");
    assert_private_display(found);
    assert_eq!(found["env_XDG_RUNTIME_DIR"], Value::Null, "{found}");
    assert_eq!(found["x11_entries"], json!([]), "{found}");
    assert_eq!(found["runtime_entries"], json!([]), "{found}");
    assert_eq!(found["user_runtime_dir"], false, "{found}");
    assert_eq!(found["host_user_runtime_dir"], false, "{found}");
    assert_eq!(found["host_wslg_entries"], json!([]), "{found}");
    assert_eq!(found["user_bus"], false, "{found}");
    assert_eq!(found["host_user_bus"], false, "{found}");
    assert_eq!(found["system_bus"], false, "{found}");
    assert_ne!(found["clipboard"], "exit-0", "{found}");
    assert_eq!(found["host_run_sealed"], true, "{found}");
    assert_eq!(found["host_tmp_sealed"], true, "{found}");
}

/// Guest probe: the top-level names of `/etc`, whether the office folder
/// and the never-shown secrets are there, and whether the session holds
/// a display. Writes `argv[1]` (or `/work/probe.json`).
pub(super) const ETC_PROBE: &str = r#"
import json, os, sys
DEST = sys.argv[1] if len(sys.argv) > 1 else "/work/probe.json"
out = {}
try:
    out["etc_entries"] = sorted(os.listdir("/etc"))
except OSError as error:
    out["etc_entries"] = ["ERROR:" + str(error)]
out["libreoffice_dir"] = os.path.isdir("/etc/libreoffice")
out["libreoffice_writable"] = False
if out["libreoffice_dir"]:
    try:
        with open("/etc/libreoffice/.wefton-write-probe", "w") as handle:
            handle.write("x")
        out["libreoffice_writable"] = True
    except OSError:
        out["libreoffice_writable"] = False
out["var_libreoffice"] = os.path.exists("/var/lib/libreoffice") or os.path.exists("/var/spool/libreoffice")
out["passwd"] = os.path.isfile("/etc/passwd")
out["shadow"] = os.path.exists("/etc/shadow")
out["ssh"] = os.path.exists("/etc/ssh")
out["runtime_dir"] = os.path.isdir("/tmp/wefton-desktop")
with open(DEST, "w") as handle:
    json.dump(out, handle)
"#;

/// Acceptance (desktop /etc): a desktop turn shows exactly the review
/// turn's `/etc` plus LibreOffice's config folder when the host carries
/// a usable one — no other file of `/etc`, no `/var` office dir, and no
/// write access.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_desktop_etc_shows_only_libreoffice_besides_plain() {
    if !require_real_bwrap() {
        return;
    }
    // Whole-body hold: leftover scans assume no sibling session runs.
    let _held = DesktopLock::acquire();
    let mut review_session = Session::launch_as(
        "review-etc",
        "plain",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
        "reviewer",
    );
    review_session.write_probe("probe.py", ETC_PROBE);
    let review_code = review_session.exec(
        "review-etc",
        vec![
            "/usr/bin/python3",
            "/work/probe.py",
            "/var/lib/wefton-state/probe.json",
        ],
    );
    let review_leaf = review_session.agent_leaf.clone();
    let review: Value = serde_json::from_slice(
        &std::fs::read(review_leaf.join("probe.json")).expect("review probe output"),
    )
    .expect("review probe json");
    assert_eq!(review_code, 0, "review-etc etc probe: {review}");
    review_session.close();
    assert_eq!(review["runtime_dir"], false, "{review}");
    assert_eq!(review["libreoffice_dir"], false, "{review}");
    let mut session = Session::launch(
        "desktop-etc",
        "desktop",
        NetworkMode::None,
        LinuxNetworkControl::Isolated,
    );
    session.write_probe("probe.py", ETC_PROBE);
    let code = session.exec("desktop-etc", vec!["/usr/bin/python3", "/work/probe.py"]);
    assert_eq!(code, 0, "desktop-etc etc probe: {}", session.read_probe());
    let found = session.read_probe();
    session.close();
    assert_eq!(found["runtime_dir"], true, "{found}");
    let names = |value: &Value| -> std::collections::BTreeSet<String> {
        value["etc_entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect()
    };
    let review_names = names(&review);
    let desktop_names = names(&found);
    let extra: Vec<&String> = desktop_names.difference(&review_names).collect();
    assert!(
        extra.iter().all(|name| name.as_str() == "libreoffice"),
        "no other file of /etc became visible: {extra:?} (review: {review_names:?}, desktop: {desktop_names:?})"
    );
    // The folder shows exactly when the host carries a usable one: a
    // real root-owned directory no other user may write (the launch
    // contract, read here from the host side).
    let host_usable = std::fs::symlink_metadata("/etc/libreoffice")
        .is_ok_and(|meta| meta.is_dir() && meta.uid() == 0 && meta.mode() & 0o002 == 0);
    assert_eq!(found["libreoffice_dir"], host_usable, "{found}");
    assert_eq!(found["libreoffice_writable"], false, "{found}");
    assert_eq!(found["var_libreoffice"], false, "{found}");
    assert_eq!(found["passwd"], true, "{found}");
    assert_eq!(found["shadow"], false, "{found}");
    assert_eq!(found["ssh"], false, "{found}");
}

/// Acceptance (desktop /etc/libreoffice bind): with the exact same
/// `--ro-bind-try` splice ahead of `--remount-ro /etc`, a bound folder
/// is read-only and symlinks inside it leading outside stay unreadable.
#[test]
#[ignore = "needs real bubblewrap; with WEFTON_REQUIRE_REAL_BWRAP=1 a launch failure fails the test"]
fn accept_desktop_libreoffice_bind_is_ro_and_links_stay_unreadable() {
    if !require_real_bwrap() {
        return;
    }
    struct Guard(PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Guard(scratch_dir("lo-ro-links"));
    let work = root.0.join("work");
    let fake_lo = root.0.join("fake_lo");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&fake_lo).unwrap();
    let secret = root.0.join("secret.txt");
    std::fs::write(&secret, b"SECRET").unwrap();
    std::fs::write(fake_lo.join("main.xcd"), b"ok").unwrap();
    std::os::unix::fs::symlink("/etc/shadow", fake_lo.join("link_shadow")).unwrap();
    std::os::unix::fs::symlink("/etc/hostname", fake_lo.join("link_etc_other")).unwrap();
    std::os::unix::fs::symlink(&secret, fake_lo.join("link_outside")).unwrap();

    let mut plan = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        &work,
        None,
        &std::env::current_exe().unwrap(),
        true,
        &[],
        &work,
        None,
        true,
    )
    .expect("turn mounts");
    wefton_isolation_backends::bwrap_launch::seal_outer_mounts(&mut plan);
    let at = plan
        .windows(2)
        .position(|w| w[0] == "--remount-ro" && w[1] == "/etc")
        .expect("missing --remount-ro /etc anchor");
    plan.splice(
        at..at,
        [
            "--ro-bind-try".to_owned(),
            fake_lo.to_str().unwrap().to_owned(),
            "/etc/libreoffice".to_owned(),
        ],
    );
    let script = r#"
import errno, json, os
out = {}
out["main"] = open("/etc/libreoffice/main.xcd").read()
def err(fn):
    try:
        fn()
        return {"ok": True}
    except OSError as e:
        return {"ok": False, "errno": e.errno}
out["write_lo"] = err(lambda: open("/etc/libreoffice/new", "w").write("x"))
out["unlink_lo"] = err(lambda: os.unlink("/etc/libreoffice/main.xcd"))
out["write_etc"] = err(lambda: open("/etc/new", "w").write("x"))
for name in ["link_shadow", "link_etc_other", "link_outside"]:
    out[name] = err(lambda n=name: open("/etc/libreoffice/" + n).read())
print(json.dumps(out))
"#;
    let output = std::process::Command::new("/usr/bin/bwrap")
        .args(&plan)
        .args([
            "--chdir",
            work.to_str().unwrap(),
            "--",
            "/usr/bin/python3",
            "-c",
            script,
        ])
        .output()
        .expect("run bwrap");
    assert!(
        output.status.success(),
        "bwrap probe failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let found: Value = serde_json::from_slice(&output.stdout).expect("probe json");
    assert_eq!(found["main"], "ok", "{found}");
    for write_op in ["write_lo", "unlink_lo", "write_etc"] {
        assert_eq!(found[write_op]["ok"], false, "{write_op}: {found}");
        assert_eq!(
            found[write_op]["errno"],
            i64::from(libc::EROFS),
            "{write_op}: {found}"
        );
    }
    for link in ["link_shadow", "link_etc_other", "link_outside"] {
        assert_eq!(found[link]["ok"], false, "{link}: {found}");
        assert_eq!(
            found[link]["errno"],
            i64::from(libc::ENOENT),
            "{link}: {found}"
        );
    }
    assert!(
        !found.to_string().contains("SECRET"),
        "symlink escape leaked secret: {found}"
    );
}

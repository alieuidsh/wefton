//! The desktop is there when the machine has its programs: no variant to
//! choose, and `doctor` says ready or names the missing package. What the
//! display does inside an agent's sandbox is covered by the desktop
//! sandbox suite.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::Output;

fn wefton(dir: &Path, args: &[&str]) -> Output {
    crate::harness::ext::wefton_command()
        .args(args)
        .arg("--data-dir")
        .arg(dir)
        .env_remove("WEFTON_ACTOR")
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn context(dir: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(dir.join("context.json")).unwrap()).unwrap()
}

fn committed(dir: &Path) -> serde_json::Value {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let context = serde_json::json!({
        "installed_command": "/usr/bin/wefton",
        "dataDir": dir,
        "answers": {"runtime": "openai.codex", "variant": "plain", "review": "on"},
    });
    std::fs::write(dir.join("context.json"), context.to_string()).unwrap();
    context
}

fn doctor_state(dir: &Path) -> String {
    let output = wefton(dir, &["doctor", "--no-canary"]);
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().last().unwrap_or_default();
    let summary: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
    let missing = wefton_desktop::packages::missing_packages();
    let desktop = &summary["desktop"];
    assert_eq!(desktop["missingPackages"], serde_json::json!(missing));
    assert_eq!(
        desktop["state"],
        if missing.is_empty() {
            "ready"
        } else {
            "missing"
        }
    );
    for package in missing {
        assert!(desktop["message"].as_str().unwrap().contains(package));
    }
    summary["desktop"]["state"]
        .as_str()
        .unwrap_or_else(|| panic!("doctor has no desktop line: {}", said(&output)))
        .to_owned()
}

#[test]
fn desktop_availability_comes_from_the_machine_not_a_stored_variant() {
    let dir = tempfile::tempdir().unwrap();
    let before = committed(dir.path());

    // No variant to choose: the state is ready or missing on any stored
    // variant, never off.
    let state = doctor_state(dir.path());
    assert!(state == "ready" || state == "missing", "{state}");

    let output = wefton(dir.path(), &["status", "--json"]);
    let status: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", said(&output)));
    assert_eq!(status["desktop"]["state"], state);
    assert_eq!(status["desktop"]["display"], state);

    // The refusal names no variant switch.
    let refused = wefton(dir.path(), &["desktop", "start"]);
    assert!(!refused.status.success(), "{}", said(&refused));
    assert!(!said(&refused).contains("--variant"), "{}", said(&refused));

    for flag in ["--variant=plain", "--variant=browser", "--variant=desktop"] {
        let output = wefton(dir.path(), &["setup", flag, "--confirm"]);
        assert!(output.status.success(), "{}", said(&output));
        let line: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(line["applied"], false);
        assert_eq!(context(dir.path()), before);
    }
    for args in [
        vec!["--help"],
        vec!["setup", "--help"],
        vec!["desktop", "start", "--help"],
    ] {
        let output = crate::harness::ext::wefton_command()
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", said(&output));
        assert!(!said(&output).contains("variant"), "{}", said(&output));
    }
    assert_eq!(doctor_state(dir.path()), state);
}

#[test]
fn without_confirm_nothing_changes_and_a_wrong_value_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let before = committed(dir.path());
    let asked = wefton(dir.path(), &["setup", "--variant", "desktop"]);
    assert!(asked.status.success(), "{}", said(&asked));
    assert!(!said(&asked).contains("--confirm"), "{}", said(&asked));
    let wrong = wefton(dir.path(), &["setup", "--variant", "tablet", "--confirm"]);
    assert!(!wrong.status.success());
    assert!(
        said(&wrong).contains("plain, browser or desktop"),
        "{}",
        said(&wrong)
    );
    assert_eq!(context(dir.path()), before);
}

#[test]
fn setup_recovers_without_touching_a_lookalike_context_stage() {
    let dir = tempfile::tempdir().unwrap();
    let before = committed(dir.path());
    let stage = dir.path().join(".context.json.setup-tmp");
    std::fs::write(&stage, b"interrupted").unwrap();
    let mut command = wefton_testkit::command_from("/bin/sh");
    command
        .args(["-c", r#"umask 0002; exec "$@""#, "setup-test"])
        .arg(env!("CARGO_BIN_EXE_wefton"))
        .args(["setup", "--variant", "browser", "--confirm", "--data-dir"])
        .arg(dir.path())
        .env_remove("WEFTON_ACTOR");
    let output =
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(20))
            .unwrap();
    assert!(output.status.success(), "{}", said(&output));
    assert_eq!(std::fs::read(&stage).unwrap(), b"interrupted");
    let expected = before;
    assert_eq!(context(dir.path()), expected);
    let retry = wefton(dir.path(), &["setup", "--variant", "browser", "--confirm"]);
    assert!(retry.status.success(), "{}", said(&retry));
    assert_eq!(context(dir.path()), expected);
}

#[test]
fn interrupted_setup_writer_child() {
    let Ok(operation) = std::env::var("PARKED_SETUP_OPERATION") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let data = std::env::current_dir().unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.clone(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    let stop: usize = std::env::var("PARKED_SETUP_STOP").unwrap().parse().unwrap();
    if stop != 0 {
        wefton_state_ports::filesystem::SETUP_WRITE
            .set(|| {
                use std::sync::atomic::{AtomicUsize, Ordering};
                static STEP: AtomicUsize = AtomicUsize::new(0);
                let stop: usize = std::env::var("PARKED_SETUP_STOP").unwrap().parse().unwrap();
                if STEP.fetch_add(1, Ordering::SeqCst) + 1 == stop {
                    assert!(std::process::id() > 1);
                    // SAFETY: the test subprocess can only signal itself.
                    #[allow(unsafe_code)]
                    unsafe {
                        libc::raise(libc::SIGKILL);
                    }
                    unreachable!();
                }
            })
            .unwrap();
    }
    let mut out = Vec::new();
    if operation == "sandbox" {
        wefton::n01_commands::sandbox(&["sandbox".into(), "init".into()], &context, &mut out)
            .unwrap();
    } else if operation == "context" {
        // The retired option no longer writes. Exercise the same publisher
        // directly with a real change to the context instead.
        let boundary = wefton::context_command::boundary_for(&data).unwrap();
        let path = Path::new("context.json");
        let identity = boundary.stat(path).unwrap().unwrap();
        let mut target = boundary
            .acquire_owned(path, &identity, "setup-context")
            .unwrap();
        let mut document: serde_json::Value =
            serde_json::from_slice(&target.read_bounded(65536).unwrap()).unwrap();
        document["answers"]["review"] = "off".into();
        wefton_state_ports::filesystem::publish_setup(
            boundary.as_ref(),
            Path::new(""),
            document.to_string().as_bytes(),
            target.as_mut(),
        )
        .unwrap();
    } else {
        let args: Vec<String> = match operation.as_str() {
            "skills" => vec![
                "setup".into(),
                "--operation=skills-copy".into(),
                "--target".into(),
                data.join("skills").display().to_string(),
                "--confirmed".into(),
            ],
            _ => unreachable!(),
        };
        let (_, handler) = wefton::n01_commands::handlers()
            .into_iter()
            .find(|(name, _)| *name == "setup")
            .unwrap();
        handler(&args, &context, &mut out).unwrap();
    }
    assert_eq!(
        stop,
        0,
        "write point never reached: {}",
        String::from_utf8_lossy(&out)
    );
}

#[test]
fn real_iso_setup_restarts_after_each_interrupted_write() {
    use std::os::unix::process::ExitStatusExt;
    use std::time::Duration;
    if crate::harness::sandbox_skip::skip_unmapped_root() {
        return;
    }
    // Partial file, whole file, flush and rename for each write, then the
    // directory rename for skills. Each file is published to cache and destination.
    let scratch = crate::disk_scratch::data_dir();
    let files = 4 + wefton_feature_ports::commands::guide::PAGES.len();
    let cache_points = 4 * (1 + files); // pending record, then each source file
    let cache = scratch.path().join("completed-cache");
    let check = |op: &str, points: usize, cuts: std::ops::RangeInclusive<usize>| {
        for point in cuts {
            let tmp = tempfile::tempdir_in(scratch.path()).unwrap();
            let dir = tmp.path();
            let before = committed(dir);
            // Cross the cache/install boundary cold. After that first
            // destination cut, reuse just the verified source tree. The
            // target, data store, killed writer and retry are always fresh.
            let cached = op == "skills" && point > cache_points + 1;
            if op == "skills" {
                if cached {
                    std::fs::rename(&cache, dir.join("skill-source")).unwrap();
                }
                std::fs::create_dir(dir.join("skills")).unwrap();
                super::wire_setup_skills_acceptance::wire_setup_skills_support::sandbox_done(dir);
            }
            let sentinel = dir.join("keep");
            std::fs::write(&sentinel, b"mine").unwrap();
            std::os::unix::fs::symlink(&sentinel, dir.join(".context.json.setup-tmp")).unwrap();
            let run = |step: usize| {
                let mut child = wefton_testkit::command_from(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "desktop_switch_acceptance::interrupted_setup_writer_child",
                        "--nocapture",
                    ])
                    .current_dir(dir)
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", dir)
                    .env("WEFTON_SKILLS_DIR", dir.join("skills"))
                    .env("PARKED_SETUP_OPERATION", op)
                    .env("PARKED_SETUP_STOP", step.to_string());
                crate::harness::ext::run_command_timeout(&mut child, Duration::from_secs(20))
                    .unwrap()
            };
            let killed = run(if cached { point - cache_points } else { point });
            assert_eq!(
                killed.status.signal(),
                Some(libc::SIGKILL),
                "{op} {point}: {}",
                said(&killed)
            );
            let verify = |done| {
                let mut expected = before.clone();
                if op == "context" && (done || point == points) {
                    expected["answers"]["review"] = "off".into();
                }
                assert_eq!(context(dir), expected);
                assert_eq!(std::fs::read(&sentinel).unwrap(), b"mine");
                assert!(dir.join(".context.json.setup-tmp").is_symlink());
                if op == "sandbox" {
                    for name in [
                        "sandbox.json",
                        "sandbox/authority.json",
                        "sandbox/approved-roots.json",
                        "sandbox/git-metadata.json",
                    ] {
                        let file = dir.join(name);
                        if done || file.exists() {
                            assert!(
                                serde_json::from_slice::<serde_json::Value>(
                                    &std::fs::read(file).unwrap()
                                )
                                .unwrap()
                                .is_object()
                            );
                        }
                    }
                }
                if op == "skills" {
                    let skills = dir.join("skills");
                    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/skills");
                    assert_eq!(skills.join("wefton").exists(), done || point == points);
                    for tier in [
                        "wefton",
                        "wefton-leader",
                        "wefton-handover",
                        "wefton-dispatch",
                    ] {
                        let skill = skills.join(tier);
                        if done || skill.exists() {
                            let entry = Path::new(tier).join("SKILL.md");
                            assert_eq!(
                                std::fs::read(skills.join(&entry)).unwrap(),
                                std::fs::read(assets.join(entry)).unwrap()
                            );
                            if tier == "wefton-leader" {
                                for page in wefton_feature_ports::commands::guide::PAGES {
                                    let path = skill.join("references").join(page.file);
                                    assert_eq!(
                                        std::fs::read(path).unwrap(),
                                        page.english.as_bytes()
                                    );
                                }
                            }
                        }
                    }
                }
            };
            verify(false);
            let retry = run(0);
            assert!(retry.status.success(), "{op} {point}: {}", said(&retry));
            verify(true);
            if op == "skills" && point > cache_points && point < points {
                std::fs::rename(dir.join("skill-source"), &cache).unwrap();
            }
        }
    };
    check("context", 4, 1..=4);
    check("sandbox", 16, 1..=16);
    let points = cache_points + 4 * files + 4;
    // Independent cuts, with at most two children running. Only the
    // destination series ever touches the complete cache above.
    std::thread::scope(|scope| {
        scope.spawn(|| check("skills", points, 1..=cache_points));
        check("skills", points, cache_points + 1..=points);
    });
}

/// The worker adopts and ends even detached grandchildren of each command.
/// Both turns must have their own GTK window open before either types.
#[test]
fn real_iso_desktop_survives_command_cleanup() {
    if !Path::new("/usr/bin/bwrap").exists() {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref(),
            Ok("1"),
            "bubblewrap required"
        );
        eprintln!("SKIP: bubblewrap missing");
        return;
    }
    // The packages of the private desktop are a choice of the person, so a
    // host without them is a good host; WEFTON_REQUIRE_DESKTOP=1 insists.
    let missing = wefton_desktop::packages::missing_packages();
    if !missing.is_empty() {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_DESKTOP").as_deref(),
            Ok("1"),
            "desktop packages required: {missing:?}"
        );
        eprintln!("SKIP: desktop packages missing: {missing:?}");
        return;
    }
    let out = wefton_testkit::command_from("/usr/bin/python3")
        .args(["-c", DESKTOP_TURNS, env!("CARGO_BIN_EXE_wefton")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", said(&out));
}

const DESKTOP_TURNS: &str = r#"
import os, subprocess, sys, tempfile, socket, time, select
from pathlib import Path
panel = '''
import ctypes as c, sys
gtk = c.CDLL("libgtk-3.so.0")
P,S = c.c_void_p,c.c_char_p
def call(name, result, *args):
    f = getattr(gtk, "gtk_" + name)
    f.restype, f.argtypes = result, [type(a) for a in args]
    return f(*args)
call("init", None, P(), P())
win = P(call("window_new", P, c.c_int(0)))
box = P(call("box_new", P, c.c_int(1), c.c_int(4)))
entry = P(call("entry_new", P))
button = P(call("button_new_with_label", P, S(sys.argv[1].encode())))
def save(widget, data):
    with open("saved.txt","ab") as f:
        f.write(call("entry_get_text", S, entry))
cb = c.CFUNCTYPE(None,P,P)(save)
gtk.g_signal_connect_data(button,S(b"clicked"),cb,P(),P(),0)
call("container_add",None,win,box)
for child in (entry,button): call("container_add",None,box,child)
call("widget_show_all",None,win)
call("main",None)
'''
worker = '''
import os, ctypes, subprocess, sys, signal, time, socket, itertools
from pathlib import Path
assert ctypes.CDLL(None).prctl(36,1,0,0,0) == 0
def command(*args, expected=0):
    done = subprocess.run(["wefton","desktop",*args], start_new_session=True,
                          capture_output=True, text=True, timeout=25)
    # After each generation exits the subreaper owns the next generation.
    for _ in range(64):
        children = Path("/proc/thread-self/children").read_text().split()
        if not children: break
        for pid in map(int, children):
            assert pid > 1
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid,0)
    else: raise AssertionError("children remained")
    assert done.returncode == expected, (args,done.stdout,done.stderr)
    return done.stdout if expected == 0 else done.stderr
mine, other = sys.argv[1:]
os.umask(0o002)
if mine == "Amber": os.environ.pop("WEFTON_TURN_DOOR", None)
command("start","--display","42","--app","exec python3 panel.py "+mine)
for _ in range(60):
    view = command("tree")
    if mine in view: break
    time.sleep(.1)
assert mine in view and other not in view, view
assert "desktop_already_running" in command("start",expected=1)
Path("ready").touch()
for _ in range(300):
    if Path("go").exists(): break
    time.sleep(.05)
assert Path("go").exists()
def ref(word):
    return next(line.split()[0] for line in view.splitlines() if word in line)
command("act",ref("type"),"type",mine+" value")
command("act",ref(mine),"click")
assert mine+" value" in command("tree")
assert Path("saved.txt").read_text() == mine+" value"
# Hand the harness kernel handles for all live turn processes, including
# the bus and app. Leave the display running at agent exit.
fds = []
for entry in itertools.islice(Path("/proc").iterdir(), 512):
    if entry.name.isdigit() and int(entry.name) > 1:
        try: fds.append(os.pidfd_open(int(entry.name)))
        except ProcessLookupError: pass
assert 5 <= len(fds) <= 64
with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as report:
    report.connect("/run/wefton-worker/cli.sock")
    socket.send_fds(report, [mine.encode()], fds)
'''
with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
    root = Path(tmp)
    channel = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    channel.settimeout(3)
    channel.bind(str(root/"cli.sock"))
    turns = []
    for mine, other in [("Amber","Violet"),("Violet","Amber")]:
        work = root/mine
        work.mkdir()
        (work/"panel.py").write_text(panel)
        turns.append(subprocess.Popen([
            "bwrap","--unshare-all","--die-with-parent","--clearenv",
            "--ro-bind","/usr","/usr","--ro-bind","/etc","/etc",
            "--symlink","usr/bin","/bin","--symlink","usr/lib","/lib",
            "--symlink","usr/lib64","/lib64","--proc","/proc","--dev","/dev",
            "--tmpfs","/tmp","--dir","/tmp/wefton-desktop",
            "--ro-bind","/dev/null","/run/wefton-desktop/enabled",
            "--ro-bind",str(root/"cli.sock"),"/run/wefton-worker/cli.sock",
            "--ro-bind",sys.argv[1],"/run/wefton-worker/bin/wefton",
            "--bind",str(work),"/work","--chdir","/work",
            "--setenv","PATH","/run/wefton-worker/bin:/usr/bin",
            "--setenv","HOME","/tmp","--setenv","LANG","C.UTF-8",
            "wefton","--wefton-turn-supervise","--turn-dir","/run/wefton-turn/wefton-turn-browser",
            "--","python3","-c",worker,mine,other]))
    for _ in range(600):
        if any(p.poll() is not None for p in turns): break
        if all((root/name/"ready").exists() for name in ("Amber","Violet")): break
        time.sleep(.05)
    ready = all((root/name/"ready").exists() for name in ("Amber","Violet"))
    for name in ("Amber","Violet"): (root/name/"go").touch()
    assert [p.wait(timeout=45) for p in turns] == [0,0] and ready
    for _ in turns:
        name, fds, flags, addr = socket.recv_fds(channel, 32, 64)
        assert len(fds) >= 5 and not flags & socket.MSG_CTRUNC
        for fd in fds:
            assert select.select([fd],[],[],2)[0], (name, "turn process still alive")
            os.close(fd)
"#;

#[test]
fn setup_and_doctor_name_the_same_ubuntu_command_without_curl() {
    use std::os::unix::fs::PermissionsExt;
    for args in [
        ["setup", "--no-project", "--json"],
        ["doctor", "--no-canary", "--json"],
    ] {
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = crate::harness::ext::wefton_command();
        command
            .current_dir(home.path())
            .args(args)
            .arg("--data-dir")
            .arg(home.path().join("data"))
            .env_remove("WEFTON_ACTOR")
            .env("HOME", home.path())
            .env("PATH", home.path());
        let output = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(90),
        )
        .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let report: serde_json::Value =
            serde_json::from_str(text.lines().last().unwrap_or_default())
                .unwrap_or_else(|_| panic!("{}", said(&output)));
        assert_eq!(
            report["ubuntuInstall"],
            "sudo apt update && sudo apt install git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core",
            "{}",
            said(&output)
        );
    }
}

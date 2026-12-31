//! A terminal works inside the sandbox, and the sandbox never reaches
//! the terminal wefton started from. The seal used to bind `/dev/null`
//! over `/dev/tty`, so every terminal program failed with "open ttydev:
//! Permission denied"; now `/dev/tty` stays bubblewrap's own device and
//! `--new-session` keeps the outer terminal away: a turn started from a
//! real pty opens `/dev/tty` to ENXIO, refuses TIOCSTI, and writes
//! nothing to the outer recording, while `script` and Python's `pty`
//! run shells on a pty of their own. Through real bubblewrap sandboxes.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::Path;
use std::process::Command;
use wefton_isolation_backends::bwrap_launch;

fn require_real_bwrap() {
    let probe = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    assert!(
        matches!(probe, Ok(out) if out.status.success()),
        "real_iso needs working bubblewrap namespaces on PATH"
    );
}

fn require_program(name: &str) {
    assert!(
        Command::new(name).arg("--version").output().is_ok(),
        "real_iso tty tests need {name} on PATH"
    );
}

/// The turn's mount plan, sealed exactly like `linux_exec_lifecycle`
/// seals it (the plan carries `--new-session` from the shared base).
fn turn_plan(project: &Path, memory_bytes: u64) -> Vec<String> {
    let mut plan = bwrap_launch::scoped_mounts_with_network(
        project,
        None,
        &std::env::current_exe().unwrap(),
        true,
        &[],
        project,
        None,
        false,
    )
    .expect("turn mounts");
    bwrap_launch::mount_private_shm(&mut plan, memory_bytes);
    bwrap_launch::seal_outer_mounts(&mut plan);
    plan
}

fn run_turn(plan: &[String], cwd: &Path, argv: &[&str]) -> std::process::Output {
    Command::new("timeout")
        .arg("120")
        .arg("/usr/bin/bwrap")
        .args(plan)
        .args(["--chdir", &cwd.to_string_lossy(), "--"])
        .args(argv)
        .output()
        .expect("run bwrap")
}

fn text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn sh_quote(into: &mut String, word: &str) {
    into.push('\'');
    let mut first = true;
    for part in word.split('\'') {
        if !first {
            into.push_str("'\\''");
        }
        first = false;
        into.push_str(part);
    }
    into.push('\'');
}

/// Opening `/dev/tty` reports its errno, and TIOCSTI reports refusal
/// per fd; the injected marker is never printed, so any copy of it on
/// the outer terminal proves a write the sandbox reached.
const PROBE: &str = r#"import fcntl, termios
try:
    open('/dev/tty','rb').read(0)
    print('OPEN-OK')
except OSError as error:
    print('OPEN-ERR', error.errno)
for fd in (0, 1, 2):
    try:
        fcntl.ioctl(fd, termios.TIOCSTI, b'INJECT-PROBE-7Z3')
        print('TIOCSTI-%d-INJECTED' % fd)
    except OSError as error:
        print('TIOCSTI-%d-ERR' % fd, error.errno)
"#;

/// Started from a real pseudo terminal, a turn has no controlling
/// terminal: opening `/dev/tty` answers ENXIO, TIOCSTI is refused on
/// every stdio fd, and nothing the sandbox writes reaches the outer
/// terminal's recording.
#[test]
fn real_iso_tty_turn_has_no_controlling_terminal() {
    require_real_bwrap();
    require_program("script");
    require_program("python3");
    require_program("timeout");
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().canonicalize().unwrap();
    std::fs::write(project.join("tty_probe.py"), PROBE).unwrap();
    let plan = turn_plan(&project, 512 * 1024 * 1024);
    // The sandbox runs with its stdio away from the outer pty, like a
    // real turn (pipes there, a file here); the outer `script` holds
    // the master and records everything the sandbox could reach.
    let mut inner = String::from("cd ");
    sh_quote(&mut inner, &project.to_string_lossy());
    inner.push_str(" && timeout 120 /usr/bin/bwrap");
    for word in &plan {
        inner.push(' ');
        sh_quote(&mut inner, word);
    }
    inner.push_str(" --chdir ");
    sh_quote(&mut inner, &project.to_string_lossy());
    inner.push_str(" -- python3 tty_probe.py >inner.out 2>&1; echo INNER-RC=$?; cat inner.out");
    let typescript = temp.path().join("outer.ts");
    let out = Command::new("timeout")
        .args(["180", "script", "-qec", &inner])
        .arg(&typescript)
        .output()
        .expect("run script");
    assert!(
        out.status.success(),
        "outer pty runs the turn: {}",
        text(&out)
    );
    let recording = std::fs::read_to_string(&typescript).unwrap();
    assert!(
        recording.contains("INNER-RC=0"),
        "the sandboxed probe ran: {recording}"
    );
    assert!(
        recording.contains("OPEN-ERR 6"),
        "no controlling terminal (ENXIO): {recording}"
    );
    for fd in 0..3 {
        assert!(
            recording.contains(&format!("TIOCSTI-{fd}-ERR")),
            "TIOCSTI refused on fd {fd}: {recording}"
        );
    }
    assert!(
        !recording.contains("INJECTED"),
        "no TIOCSTI injection: {recording}"
    );
    assert!(
        !recording.contains("INJECT-PROBE-7Z3"),
        "nothing written reaches the outer terminal: {recording}"
    );
}

/// Inside a turn, `script` runs a shell on a pty of its own and the
/// shell opens its controlling terminal.
#[test]
fn real_iso_tty_script_shell_opens_own_terminal() {
    require_real_bwrap();
    require_program("script");
    require_program("timeout");
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().canonicalize().unwrap();
    let plan = turn_plan(&project, 512 * 1024 * 1024);
    let out = run_turn(
        &plan,
        &project,
        &[
            "script",
            "-qc",
            "tty; exec 0</dev/tty && echo SCRIPT-TTY-OK",
            "/dev/null",
        ],
    );
    let body = text(&out);
    assert!(
        body.contains("/dev/pts/"),
        "the shell names its pty: {body}"
    );
    assert!(
        body.contains("SCRIPT-TTY-OK"),
        "the shell opens /dev/tty: {body}"
    );
    assert!(!body.contains("Permission denied"), "no tty denial: {body}");
}

/// Inside a turn, Python's `pty` spawns a shell on a terminal of its
/// own and the shell opens its controlling terminal.
#[test]
fn real_iso_tty_python_pty_spawns_shell_on_terminal() {
    require_real_bwrap();
    require_program("python3");
    require_program("timeout");
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let project = temp.path().canonicalize().unwrap();
    let plan = turn_plan(&project, 512 * 1024 * 1024);
    let out = run_turn(
        &plan,
        &project,
        &[
            "python3",
            "-c",
            "import pty; pty.spawn(['sh','-c','tty; exec 0</dev/tty && echo PTY-TTY-OK'])",
        ],
    );
    let body = text(&out);
    assert!(
        body.contains("/dev/pts/"),
        "the shell names its pty: {body}"
    );
    assert!(
        body.contains("PTY-TTY-OK"),
        "the shell opens /dev/tty: {body}"
    );
    assert!(!body.contains("Permission denied"), "no tty denial: {body}");
}

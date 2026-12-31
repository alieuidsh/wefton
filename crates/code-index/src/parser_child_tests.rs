use super::*;
use std::os::unix::fs::PermissionsExt;

fn run_stub(script: &str, timeout: Duration, input: &[u8]) -> String {
    let root = crate::scratch::ScratchDir::new("parser");
    let exe = root.path.join("stub.py");
    std::fs::write(
        &exe,
        format!(
            r#"#!/usr/bin/python3
import sys
assert sys.stdin.readline().strip() == '{{"op":"ready"}}'
print('{{"status":"ready"}}', flush=True)
{script}"#
        ),
    )
    .unwrap();
    let mut p = std::fs::metadata(&exe).unwrap().permissions();
    p.set_mode(0o755);
    std::fs::set_permissions(&exe, p).unwrap();
    let sess = IsolatedParserSession {
        child_exe: exe,
        isolate_network: true,
        per_file_timeout: timeout,
        child_mem_bytes: 256 * 1024 * 1024,
        max_nesting: 512,
        grammar_version: "t".into(),
        active: Mutex::new(None),
    };
    // Separate launcher readiness from the file budget. A zero budget
    // expires on the first receive after the large payload was queued.
    let mut deadline = ParserDeadline::new(Instant::now(), WATCHDOG, None).unwrap();
    let active = sess.spawn_batch_child(&mut deadline).unwrap();
    let pid = active.child.id_for_words();
    *sess.active.lock().unwrap() = Some(active);
    let out = sess.extract("src/a.rs", input);
    assert_eq!(sess.child_pid(), None);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    match out {
        ExtractionOutcome::ParserFailed { reason } => reason,
        x => panic!("unexpected parser result {x:?}"),
    }
}

const WATCHDOG: Duration = Duration::from_secs(30);

#[test]
fn real_iso_batch_session_timeout_and_stdout_cap() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let r = run_stub(
        "import signal; signal.pause()\n",
        Duration::ZERO,
        &vec![b'a'; 512 * 1024],
    );
    assert_eq!(r, "parser_timeout");
    let r = run_stub(
        "import sys; sys.stdin.readline(); print('x'*5242880)\n",
        WATCHDOG,
        b"fn a(){}",
    );
    assert_eq!(r, "child_response_too_large");

    // An exit while processing the first file is still a per-file crash.
    let r = run_stub("sys.stdin.readline(); sys.exit(1)\n", WATCHDOG, b"fn a(){}");
    assert_eq!(r, "child_unexpected_eof");
}

#[test]
fn batch_exit_before_startup_is_a_containment_error() {
    // Stand in for a launcher that execs successfully but exits before the parser starts.
    let mut session =
        IsolatedParserSession::for_wefton_binary("/bin/false".into(), &IndexBounds::default());
    session.isolate_network = false;
    let out = session.extract("src/a.rs", b"fn a() {}");
    assert!(
        matches!(&out, ExtractionOutcome::ParserFailed { reason } if reason.starts_with("containment_unavailable:")),
        "{out:?}"
    );
    assert_eq!(session.child_pid(), None);
}

// Model a launcher caught between fork and installing its parent-death
// signal. Its child inherits stdout, so the runner must close the whole
// group before joining the pipe readers.
#[test]
fn timeout_during_launcher_startup_stops_the_pipe_holder() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let name = format!("wefton-parser-ready-{}", std::process::id());
    let addr = SocketAddr::from_abstract_name(&name).unwrap();
    let ready = UnixDatagram::bind_addr(&addr).unwrap();
    ready.set_read_timeout(Some(WATCHDOG)).unwrap();
    let root = crate::scratch::ScratchDir::new("parser-startup");
    let survived = root.path.join("survived");
    let script = r#"
import os, signal, socket, sys
reader, writer = os.pipe()
if os.fork():
    signal.pause()
else:
    os.close(writer)
    s = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    s.sendto(b'R', '\0' + sys.argv[1])
    os.read(reader, 1)
    open(sys.argv[2], 'w').close()
"#;
    let mut runner =
        ChildParserRunner::for_wefton_binary("python3".into(), &IndexBounds::default());
    runner.isolate_network = false;
    runner.child_args = vec![
        "-c".into(),
        script.into(),
        name,
        survived.to_str().unwrap().into(),
    ];
    let start = Instant::now();
    let mut started = false;
    let mut message = [0];
    let outcome = runner.parse_with_clock(
        "a.rs",
        b"fn a() {}",
        (Path::new("unused"), Path::new("unused")),
        None,
        || {
            if !started {
                started = true;
                return start;
            }
            // Even a failed handshake must reach the normal cleanup path.
            let _ = ready.recv(&mut message);
            start + runner.per_file_timeout
        },
    );
    assert!(
        matches!(outcome, ExtractionOutcome::ParserFailed { reason } if reason == "parser_timeout")
    );
    assert_eq!(message, *b"R", "grandchild failed to report readiness");
    assert!(!survived.exists(), "launcher child survived the timeout");
}

/// (adapted to the kernel-sign design: the user
/// namespace is a fakeable file and no longer a sign; the seccomp
/// sweep proves the kernel signs at runtime): the parser child is a
/// sandbox that runs the wefton binary on untrusted input, so its
/// bwrap words must carry wefton's mark. A parser compromise
/// (tree-sitter on hostile source) otherwise runs attacker code with
/// a clean readable mount table that the wall serves as a person.
/// Fails while the builder carries no mark.
#[cfg(target_os = "linux")]
#[test]
fn brk_parser_child_carries_mark() {
    // The parser runs in a scope with the fixed small helper budget, so
    // the builder needs a user scope even for argv inspection. Loud when
    // the REAL-BWRAP job requires it; otherwise skip where none exists.
    if wefton_isolation_backends::bwrap_launch::Scope::detect(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
        std::time::Duration::from_secs(5),
    )
    .is_err()
    {
        if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
            panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but no systemd user scope");
        }
        eprintln!("SKIP REAL-ISO: no systemd user scope for the parser mark test");
        return;
    }
    // Any existing file stands in for bwrap: the builder only checks
    // `is_file` and never runs it here.
    let cmd = build_isolated_command(
        &wefton_isolation_backends::launch_table::Launch::parser_child(),
        Path::new("/usr/bin/wefton"),
        &["--wefton-code-parse-child".to_owned()],
        true,
        0,
        Path::new("/bin/sh"),
        Path::new("/bin/sh"),
    )
    .expect("parser command builds");
    // The built start is the scope-wrapped command; the mark is read
    // from its words, like the launch list reads them.
    let args: Vec<String> = cmd
        .command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mark: Vec<String> = wefton_contracts::sandbox_role::sandbox_mark_argv()
        .into_iter()
        .collect();
    assert!(
        args.windows(mark.len())
            .any(|window| window == mark.as_slice()),
        "the parser sandbox must carry the mark: {args:?}"
    );
}

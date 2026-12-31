//! Tests for the one reviewed sandbox builder: the verified
//! wrapper, the held descriptor inherited on purpose, the network
//! files, the staged sign-in.

use std::path::PathBuf;

use super::bwrap_launch::{Scope, ScopeLimits};
use super::reviewed_sandbox::{ReviewedLaunch, ScopedReviewedCommand, command_scoped};

/// A user scope for the spawn tests. Loud when the REAL-BWRAP job
/// requires it; otherwise the real_iso_ routing keeps these tests on
/// hosts with a user manager.
fn require_user_scope_or_skip() -> Option<Scope> {
    match Scope::detect(ScopeLimits::probe(), std::time::Duration::from_secs(5)) {
        Ok(scope) => Some(scope),
        Err(_) => {
            if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
                panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but no systemd user scope");
            }
            eprintln!("SKIP REAL-ISO: no systemd user scope for the reviewed sandbox");
            None
        }
    }
}

/// The stand-in takes the place of the user scope systemd would
/// confirm: argv-shape tests need no scope to build.
fn stand_in() -> Scope {
    Scope::stand_in("wefton-reviewed-test", ScopeLimits::probe())
}

fn scratch(test: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("wefton-sandbox-test-{}-{test}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::create_dir_all(dir.join("work")).unwrap();
    dir
}

fn launch<'a>(
    home: &'a std::path::Path,
    work: &'a std::path::Path,
    binary: &'a std::path::Path,
    argv: &'a [&'a str],
) -> ReviewedLaunch<'a> {
    launch_networked(home, work, binary, argv, false)
}

fn launch_networked<'a>(
    home: &'a std::path::Path,
    work: &'a std::path::Path,
    binary: &'a std::path::Path,
    argv: &'a [&'a str],
    networked: bool,
) -> ReviewedLaunch<'a> {
    ReviewedLaunch {
        bwrap: std::path::Path::new("/usr/bin/bwrap"),
        binary,
        guest_exe: "/opt/tool",
        argv,
        env: &[],
        home_src: Some(home),
        home_guest: "/home/u",
        work_src: Some(work),
        chdir: "/work",
        payload: None,
        networked,
    }
}

macro_rules! run {
    ($scope:expr, $dir:expr, $binary:expr, $argv:expr) => {{
        let home = $dir.join("home");
        let work = $dir.join("work");
        let guard =
            crate::run_lease_sync::start_installed(&crate::run_lease_sync::InstalledStart {
                data_dir: $dir.clone(),
                runtime: "test.runtime".into(),
                install: "host-fixture".into(),
            })
            .unwrap();
        command_scoped(&launch(&home, &work, $binary, $argv), $scope, &guard)
    }};
    ($scope:expr, $dir:expr, $binary:expr, $argv:expr, $networked:expr) => {{
        let home = $dir.join("home");
        let work = $dir.join("work");
        let guard =
            crate::run_lease_sync::start_installed(&crate::run_lease_sync::InstalledStart {
                data_dir: $dir.clone(),
                runtime: "test.runtime".into(),
                install: "host-fixture".into(),
            })
            .unwrap();
        command_scoped(
            &launch_networked(&home, &work, $binary, $argv, $networked),
            $scope,
            &guard,
        )
    }};
}

#[test]
fn builder_uses_the_verified_wrapper_and_inherits_the_binary() {
    let dir = scratch("program");
    let binary = dir.join("candidate");
    std::fs::write(&binary, b"fake").unwrap();
    let scope = stand_in();
    let scoped: ScopedReviewedCommand = run!(&scope, dir, &binary, &[]).unwrap();
    assert_eq!(scoped.sealed_program(), "/usr/bin/bwrap");
    let args: Vec<_> = scoped
        .sealed_args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    // The binary is opened and held close-on-exec in the fd
    // registry: the sandbox arg names a live /proc/self/fd number,
    // never the raw path (which may itself be a close-on-exec
    // /proc/self/fd/N), and the spawn clears close-on-exec on it.
    let fd = args
        .iter()
        .find(|arg| arg.starts_with("/proc/self/fd/"))
        .expect("inherited descriptor");
    assert!(std::fs::metadata(fd).is_ok(), "live while guarded");
    assert!(!args.iter().any(|arg| arg == binary.to_str().unwrap()));
    // The scope wrap put the user bus address around the sealed argv;
    // the guest still sees the minimal path only.
    let outer: Vec<_> = scoped
        .as_scoped_command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        outer.iter().any(|arg| arg == "--scope"),
        "scoped: {outer:?}"
    );
    drop(scoped);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_held_close_on_exec_descriptor_runs_in_the_sandbox() {
    // The executable owner holds the binary behind a
    // close-on-exec /proc/self/fd/N. The builder re-opens and
    // inherits it, so the sandbox still runs.
    let dir = scratch("held");
    let script = dir.join("tool.sh");
    std::fs::write(&script, "#!/bin/sh\necho held-ran\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let held = std::fs::File::open(&script).unwrap();
    use std::os::fd::AsRawFd;
    let fd_path = format!("/proc/self/fd/{}", held.as_raw_fd());
    // Close-on-exec, like the owner's registry holds it.
    #[allow(unsafe_code)]
    {
        let flags = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
    }
    let Some(scope) = require_user_scope_or_skip() else {
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    };
    let mut scoped = run!(&scope, dir, std::path::Path::new(&fd_path), &[]).unwrap();
    scoped
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = scoped.spawn().unwrap();
    let mut out = String::new();
    use std::io::Read;
    child
        .take_stdout()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(out.trim(), "held-ran");
    drop(held);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[allow(unsafe_code)]
fn real_iso_guest_reads_dns_and_certificates_like_the_session() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "real_iso_guest_reads_dns_and_certificates_like_the_session",
    ) {
        return;
    }
    // The guest sees the host's resolver and
    // trust bundle, like a session does.
    // No scoping here: this unit binary owns no re-entry dispatch
    // (the border test pins the scoped shape with the real helper).
    // SAFETY: this test runs in a process of its own (see above).
    unsafe {
        std::env::set_var(super::desktop_launch::FORCE_NO_LANDLOCK_ENV, "1");
    }
    let dir = scratch("network-files");
    let script = dir.join("tool.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\ncat /etc/resolv.conf; echo ---; ls /etc/ssl/certs/ca-certificates.crt\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let expected = std::fs::read_to_string("/etc/resolv.conf").unwrap();
    let Some(scope) = require_user_scope_or_skip() else {
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    };
    let mut scoped = run!(&scope, dir, &script, &[], true).unwrap();
    scoped
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = scoped.spawn().unwrap();
    let mut out = String::new();
    use std::io::Read;
    child
        .take_stdout()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert!(
        out.starts_with(&expected),
        "guest resolv.conf matches the host's: guest={out:?} host={expected:?}"
    );
    assert!(out.contains("ca-certificates.crt"), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();
    unsafe {
        std::env::remove_var(super::desktop_launch::FORCE_NO_LANDLOCK_ENV);
    }
}

#[test]
fn isolated_preparation_carries_no_resolver_socket() {
    // The preparation shares no network namespace, so the resolver
    // socket folder stays out: a Unix socket reached by path would
    // cross the namespace and resolve through the host.
    let dir = scratch("isolated");
    let binary = dir.join("candidate");
    std::fs::write(&binary, b"fake").unwrap();
    let scope = stand_in();
    let scoped = run!(&scope, dir, &binary, &[]).unwrap();
    let args: Vec<_> = scoped
        .sealed_args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(args.iter().any(|arg| arg == "--unshare-net"));
    assert!(
        !args
            .iter()
            .any(|arg| arg.starts_with("/run/systemd/resolve")),
        "no resolver socket without network: {args:?}"
    );
    drop(scoped);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `command_scoped` must not hand out a spawnable plain command.
/// The reviewed start below the scope stays inside the returned
/// value; callers start through the scoped command plus the named
/// methods only. Red while the plain field is public (the
/// compile-fail doctest on the type pins the same rule at compile
/// time).
#[test]
fn scoped_reviewed_hides_plain_command() {
    // Behavioral half: the handed-out start is the scope-wrapped one
    // (systemd scope prefix), and what it wraps is bubblewrap.
    let dir = scratch("hide-plain");
    let binary = dir.join("candidate");
    std::fs::write(&binary, b"fake").unwrap();
    let scope = stand_in();
    let scoped = run!(&scope, dir, &binary, &[]).unwrap();
    let inner_program = scoped.sealed_program().to_string_lossy().into_owned();
    let outer_program = scoped
        .as_scoped_command()
        .get_program()
        .to_string_lossy()
        .into_owned();
    assert_eq!(inner_program, "/usr/bin/bwrap");
    assert!(
        outer_program.contains("systemd-run"),
        "outer runs in a scope: {outer_program}"
    );
    // Static half: the plain field must not be public. While it is,
    // any caller holds an unscoped start.
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/reviewed_sandbox.rs"),
    )
    .unwrap();
    assert!(
        !src.contains("pub sealed: SealedCommand"),
        "ScopedReviewedCommand.sealed is public and spawnable via DerefMut; \
         keep the plain form private (expose scoped command + controls only)"
    );
    assert!(
        !src.contains("pub command: std::process::Command"),
        "ScopedReviewedCommand.command is public; settings go through named methods"
    );
    drop(scoped);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reviewed_command_carries_the_sandbox_mark_and_admits() {
    // The sweep and the launch list both key on the sandbox mark: a
    // reviewed start carries it like every other sandbox, and the
    // launch list admits the marked argv.
    let dir = scratch("mark");
    let binary = dir.join("candidate");
    std::fs::write(&binary, b"fake").unwrap();
    let scope = stand_in();
    let scoped = run!(&scope, dir, &binary, &[]).unwrap();
    let args: Vec<_> = scoped
        .sealed_args()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mark = [
        "--tmpfs",
        "/run/wefton-sandbox",
        "--remount-ro",
        "/run/wefton-sandbox",
    ];
    assert!(
        mark.iter().all(|want| args.iter().any(|arg| arg == want)),
        "sandbox mark in argv: {args:?}"
    );
    scoped
        .admit(&super::launch_table::Launch::runtime_isolated())
        .unwrap();
    drop(scoped);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stand_in_scope_builds_but_never_spawns() {
    // A stand-in reserves no unit name with systemd: argv inspection
    // works, but the launch refuses to start.
    let dir = scratch("stand-in-refusal");
    let binary = dir.join("candidate");
    std::fs::write(&binary, b"fake").unwrap();
    let scope = stand_in();
    let mut scoped = run!(&scope, dir, &binary, &[]).unwrap();
    let err = scoped.spawn().unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    drop(scoped);
    std::fs::remove_dir_all(&dir).unwrap();
}

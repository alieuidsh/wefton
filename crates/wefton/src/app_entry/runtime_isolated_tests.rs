use super::*;
#[cfg(target_os = "linux")]
use std::process::Command;

fn start_guard(data: &tempfile::TempDir) -> wefton_isolation_backends::run_lease_sync::StartGuard {
    wefton_isolation_backends::run_lease_sync::start_installed(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data.path().to_path_buf(),
            runtime: "test.runtime".into(),
            install: "host-fixture".into(),
        },
    )
    .unwrap()
}

fn candidate(launch: &str) -> super::super::host_admission::AdmittedCandidate {
    super::super::host_admission::AdmittedCandidate::new(
        std::path::PathBuf::from(launch),
        launch.to_owned(),
        String::new(),
        None,
    )
}

fn assert_community_refused(
    built: Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError>,
) {
    let Err(error) = built else {
        panic!("a community launch off Linux is refused");
    };
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert_eq!(error.message, COMMUNITY_NEEDS_LINUX);
    assert!(error.details.is_empty(), "{:?}", error.details);
}

#[cfg(target_os = "linux")]
#[test]
fn offline_probe_command_is_fallible() {
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    if !cfg!(target_os = "linux") {
        return;
    }
    // A seal that fails is a failed probe with its cause, never a panic.
    // The stand-in takes the place of the user scope systemd would
    // confirm, so the seal needs no scope to succeed.
    let unsealed = launch
        .probe_command_unsealed(GUEST, None, None, &["--version"], None, false)
        .expect("a probe command builds without a scope");
    match BubblewrapRuntimeLaunch::seal_probe_command_in(unsealed, &probe_stand_in()) {
        Ok(_) => {}
        Err(error) => panic!("a stand-in seal never fails: {error:?}"),
    }
}

#[test]
fn community_command_has_isolation_and_pinned_bind() {
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    let data = tempfile::tempdir().unwrap();
    let guard = start_guard(&data);
    #[cfg(not(target_os = "linux"))]
    let built = launch.community_command(
        Path::new("/proc/123/fd/9"),
        &["extra.bundle".into()],
        &Default::default(),
        &["--version".into()],
        &guard,
    );
    // The stand-in takes the place of the user scope systemd would
    // confirm: the sealed shape is asserted without needing one.
    #[cfg(target_os = "linux")]
    let built = launch
        .community_invocation_command(
            Path::new("/proc/123/fd/9"),
            &["extra.bundle".into()],
            &Default::default(),
            &["--version".into()],
            None,
            &guard,
        )
        .and_then(|command| {
            BubblewrapRuntimeLaunch::seal_probe_command_in(command, &probe_stand_in())
        });
    if !cfg!(target_os = "linux") {
        // Without bubblewrap there is no isolation to put the runtime in.
        assert_community_refused(built);
        return;
    }
    let sealed = built.unwrap();
    let args: Vec<_> = sealed
        .as_scoped_command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    for flag in ["--unshare-net", "--unshare-pid", "--clearenv"] {
        assert!(args.iter().any(|arg| arg == flag));
    }
    // The seal names the lent filter file
    #[cfg(target_os = "linux")]
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--seccomp" && w[1] != "-1" && w[1].parse::<u32>().is_ok()),
        "{args:?}"
    );
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", "/proc/123/fd/9", GUEST])
    );
    assert!(args.windows(3).any(|w| w
        == [
            "--ro-bind",
            "/proc/123/fd/extra.bundle",
            "/opt/wefton/runtime/extra.bundle"
        ]));
    // The scope wrap adds exactly the user bus address; the guest still
    // sees the minimal path only. Exact equality: no other variable may
    // leak into the probe environment.
    let mut envs: Vec<_> = sealed
        .as_scoped_command()
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.map(|value| value.to_owned())))
        .collect();
    envs.sort();
    // The stand-in pins the runtime dir: without a user scope there is
    // no live euid to address, so the sealed shape is hermetic.
    let expected = vec![
        (
            std::ffi::OsString::from("PATH"),
            Some(std::ffi::OsString::from("/usr/bin:/bin")),
        ),
        (
            std::ffi::OsString::from("XDG_RUNTIME_DIR"),
            Some(std::ffi::OsString::from("/run/user/1000")),
        ),
    ];
    assert_eq!(envs, expected);
}

#[test]
fn reviewed_probe_command_stages_sign_in_and_payload() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    std::fs::create_dir_all(home.join(".copilot")).unwrap();
    std::fs::write(home.join(".copilot/config.json"), "{\"seed\":true}").unwrap();
    let binary = scratch.path().join("candidate");
    std::fs::write(&binary, b"fake").unwrap();
    let payload = scratch.path().join("payload");
    std::fs::create_dir_all(&payload).unwrap();
    let launch =
        BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), scratch.path().join("stage"));
    let data = tempfile::tempdir().unwrap();
    let guard = start_guard(&data);
    // The stand-in takes the place of the user scope systemd would
    // confirm: the scoped shape is asserted without needing one.
    #[cfg(target_os = "linux")]
    let built = launch.reviewed_probe_command_in(
        &binary,
        &Default::default(),
        &["--acp".into()],
        &home,
        Some((&payload, Path::new(".cache/copilot/pkg"))),
        &probe_stand_in(),
        &guard,
    );
    #[cfg(not(target_os = "linux"))]
    let built = launch.reviewed_probe_command(
        &binary,
        &Default::default(),
        &["--acp".into()],
        &home,
        Some((&payload, Path::new(".cache/copilot/pkg"))),
        &guard,
    );
    if !cfg!(target_os = "linux") {
        assert_community_refused(built);
        return;
    }
    let sealed = built.unwrap();
    // The probe runs scoped: the outer command is the user scope, the
    // inner argv below names the sandbox.
    let outer: Vec<_> = sealed
        .as_scoped_command()
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        outer.iter().any(|arg| arg == "--scope"),
        "scoped probe: {outer:?}"
    );
    // The inner argv below the scope prefix: everything after the
    // bubblewrap program in the scoped start.
    let at = outer
        .iter()
        .position(|arg| arg == "/usr/bin/bwrap")
        .expect("scoped probe wraps bubblewrap");
    let args = &outer[at + 1..];
    // Networked: the model list may come from the server.
    assert!(!args.iter().any(|arg| arg == "--unshare-net"));
    assert!(args.iter().any(|arg| arg == "--unshare-pid"));
    // The binary is inherited on purpose, never passed close-on-exec.
    assert!(
        args.iter().any(|arg| arg.starts_with("/proc/self/fd/")),
        "held descriptor handed over inherited: {args:?}"
    );
    // DNS and certificates like the session: /etc mounts (plain
    // resolvers travel over it) and the resolver socket folder mounts
    // for the networked probe. The behavioral proof (the guest reads
    // the host's resolv.conf) lives with the builder tests.
    assert!(
        args.iter().any(|arg| arg == "/etc/ssl/certs"),
        "/etc mounts: {args:?}"
    );
    if std::path::Path::new("/run/systemd/resolve").is_dir() {
        assert!(
            args.iter().any(|arg| arg == "/run/systemd/resolve"),
            "resolver socket folder for the networked probe: {args:?}"
        );
    }
    // The probe's home is the folder the caller seeds; the prepared payload
    // stays read-only. No sign-in file is bound.
    for window in [
        ["--bind", home.to_str().unwrap(), "/var/lib/wefton-state"],
        [
            "--ro-bind",
            payload.to_str().unwrap(),
            "/var/lib/wefton-state/.cache/copilot/pkg",
        ],
    ] {
        assert!(
            args.windows(window.len()).any(|w| w == window),
            "{window:?} in {args:?}"
        );
    }
    assert!(
        !args.iter().any(|arg| arg.ends_with("config.json")),
        "never the sign-in file: {args:?}"
    );
    // The networked probe scopes like a shared-network turn: the
    // helper bind plus the wrapped guest on a scoping kernel,
    // neither where the kernel cannot scope.
    let scoped = wefton_isolation_backends::desktop_launch::landlock_scoping_available();
    let helper = wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST;
    let flag = wefton_isolation_backends::desktop_launch::LANDLOCK_EXEC_FLAG;
    let end = args.iter().position(|arg| arg == "--").unwrap();
    let bound = args[..end]
        .windows(3)
        .any(|w| w[0] == "--ro-bind" && w[2] == helper);
    let guest = &args[end + 1..];
    assert_eq!(bound, scoped, "the helper bind follows scoping: {args:?}");
    assert_eq!(
        guest.first().map(String::as_str) == Some(helper)
            && guest.get(1).map(String::as_str) == Some(flag),
        scoped,
        "the guest wrap follows scoping: {args:?}"
    );
}

#[test]
fn community_refusal_is_one_bilingual_line_without_ids() {
    let (english, chinese) = COMMUNITY_NEEDS_LINUX
        .split_once(" / ")
        .expect("English / Chinese");
    assert!(!COMMUNITY_NEEDS_LINUX.contains('\n'));
    assert!(english.is_ascii() && english.starts_with("Community runtimes"));
    assert!(
        chinese
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    );
    assert!(!chinese.is_ascii() && !chinese.contains(" / "));
    for id in ["_", "bwrap", "/opt", "reason"] {
        assert!(!COMMUNITY_NEEDS_LINUX.contains(id), "{id}");
    }
}

#[test]
fn community_launch_is_never_built_off_linux() {
    // Every input shape a caller could pass: plain, pinned companions, a
    // login store, child environment, a native Windows path, and an invalid
    // pin. Off Linux none of them may yield a command; on Linux the valid
    // ones keep the full bubblewrap isolation.
    let store = std::env::temp_dir().join("wefton-community-store");
    let env: wefton_contracts::child_env::ChildEnvironment =
        [("DEMO_MODE".to_owned(), "1".to_owned())].into();
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    let data = tempfile::tempdir().unwrap();
    let guard = start_guard(&data);
    let cases: [(&str, &Path, Vec<String>, bool, bool); 5] = [
        ("plain", Path::new("/tmp/candidate"), vec![], false, true),
        (
            "pins",
            Path::new("/tmp/candidate"),
            vec!["demo.bundle".into()],
            false,
            true,
        ),
        ("login", Path::new("/tmp/candidate"), vec![], true, true),
        (
            "native path",
            Path::new(r"C:\runtimes\demo.exe"),
            vec![],
            true,
            true,
        ),
        (
            "bad pin",
            Path::new("/tmp/candidate"),
            vec!["../escape".into()],
            false,
            false,
        ),
    ];
    for (name, binary, pins, with_login, valid) in cases {
        let login = with_login.then_some((store.as_path(), ".demo"));
        #[cfg(not(target_os = "linux"))]
        let built =
            launch.community_invocation(binary, &pins, &env, &["--acp".into()], login, &guard);
        #[cfg(target_os = "linux")]
        let built = launch
            .community_invocation_command(binary, &pins, &env, &["--acp".into()], login, &guard)
            .and_then(|command| {
                BubblewrapRuntimeLaunch::seal_probe_command_in(command, &probe_stand_in())
            });
        if !cfg!(target_os = "linux") {
            assert_community_refused(built);
            continue;
        }
        if !valid {
            assert!(built.is_err(), "{name}");
            continue;
        }
        let sealed = built.unwrap_or_else(|error| panic!("{name}: {error:?}"));
        // Every community start runs in a scope : the program
        // is the scope launcher and bubblewrap rides inside it.
        assert_eq!(
            sealed.as_scoped_command().get_program(),
            std::ffi::OsStr::new("/usr/bin/systemd-run"),
            "{name}"
        );
        let args: Vec<_> = sealed
            .as_scoped_command()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        #[cfg(target_os = "linux")]
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--seccomp" && w[1] != "-1" && w[1].parse::<u32>().is_ok()),
            "{name}: {args:?}"
        );
        assert!(args.iter().any(|arg| arg == "/usr/bin/bwrap"), "{name}");
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("--unit=wefton-bwrap-")),
            "{name}: {args:?}"
        );
        for flag in ["--unshare-net", "--unshare-pid", "--clearenv"] {
            assert!(args.iter().any(|arg| arg == flag), "{name}: {flag}");
        }
    }
    assert!(
        !store.exists(),
        "building a command never creates the store"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn community_launch_goes_through_the_launch_list() {
    // A sign-in folder that is a turn's channel folder would hand another
    // agent's endpoint to the community command.
    let channel = tempfile::tempdir().unwrap();
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    let data = tempfile::tempdir().unwrap();
    let guard = start_guard(&data);
    #[cfg(not(target_os = "linux"))]
    let build = || {
        launch.community_invocation(
            Path::new("/tmp/candidate"),
            &[],
            &Default::default(),
            &["login".into()],
            Some((channel.path(), ".demo")),
            &guard,
        )
    };
    #[cfg(target_os = "linux")]
    let build = || {
        launch
            .community_invocation_command(
                Path::new("/tmp/candidate"),
                &[],
                &Default::default(),
                &["login".into()],
                Some((channel.path(), ".demo")),
                &guard,
            )
            .and_then(|command| {
                BubblewrapRuntimeLaunch::seal_probe_command_in(command, &probe_stand_in())
            })
    };
    assert!(build().is_ok(), "a plain sign-in folder is mounted");
    let _socket = std::os::unix::net::UnixListener::bind(channel.path().join("cli.sock")).unwrap();
    let Err(error) = build() else {
        panic!("a channel folder is refused");
    };
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
    assert!(error.message.contains("launch_table_endpoint_refused"));
}

#[cfg(unix)]
#[test]
fn pinned_fd_launch_binds_through_bubblewrap_own_stdin() {
    use std::os::fd::AsRawFd;
    let path = std::env::temp_dir().join(format!("wefton-bind-source-{}", std::process::id()));
    std::fs::write(&path, b"pinned").unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let launch = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
    let (source, inherited) = BubblewrapRuntimeLaunch::bind_source(&launch);
    assert_eq!(source, "/proc/self/fd/0");
    let inherited = inherited.expect("the pinned file is inherited");
    assert_eq!(
        inherited.metadata().unwrap().len(),
        file.metadata().unwrap().len()
    );
    let (plain, none) = BubblewrapRuntimeLaunch::bind_source("/opt/runtime/codex");
    assert_eq!(plain, "/opt/runtime/codex");
    assert!(none.is_none());
    let _ = std::fs::remove_file(&path);
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_lnx_d47_probe_child_env_has_no_api_key() {
    use super::super::runtime_test_support::{bwrap_path, bwrap_unavailable};
    use std::os::unix::fs::PermissionsExt;
    // This test needs META_API_KEY present in its own process
    // environment, so it re-executes itself with the variable set on
    // the child command instead of mutating the shared environment.
    const MARK: &str = "WEFTON_TEST_LNX_D47_PROBE_ENV";
    if std::env::var_os(MARK).is_none() {
        if bwrap_unavailable() {
            return;
        }
        let me = std::env::current_exe().unwrap();
        let status = wefton_testkit::command_from(me)
            .args([
                "real_iso_lnx_d47_probe_child_env_has_no_api_key",
                "--nocapture",
            ])
            .env("META_API_KEY", "test-only-parent-key")
            .env(MARK, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    if bwrap_unavailable() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("muse");
    std::fs::write(&fixture, b"#!/bin/sh\nenv\n").unwrap();
    std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launch = candidate(fixture.to_str().unwrap());
    let probe = BubblewrapRuntimeLaunch::new(bwrap_path(), dir.path().join("scratch"));
    let surface = probe
        .help_surface(&launch, Duration::from_secs(10))
        .expect("probe child runs under bubblewrap");
    let text = String::from_utf8_lossy(&surface);
    assert!(
        text.contains("PATH=/usr/bin:/bin"),
        "probe child runs with the production probe env: {text:?}"
    );
    assert!(
        text.contains("HOME=/tmp"),
        "probe child runs with the production probe env: {text:?}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("META_API_KEY=")),
        "probe child must not receive an API key: {text:?}"
    );
    let line = probe
        .version_line(&launch, Duration::from_secs(10))
        .expect("version probe runs under bubblewrap");
    assert!(
        !line.contains("META_API_KEY"),
        "version probe output must not carry an API key: {line:?}"
    );
}

/// Wrap a raw shell command for the timeout/kill tests of `run`: those
/// tests exercise the runner's kill behavior, not the sandbox seal, so
/// the seal half stays an empty unsandboxed command.
#[cfg(target_os = "linux")]
fn unsealed_for_timeout_test(command: Command) -> SealedProbeCommand {
    let sealed = wefton_isolation_backends::sealed_command::SealedCommand::unsandboxed(
        wefton_testkit::command_from(command.get_program()),
    );
    SealedProbeCommand {
        inner: ProbeInner::Community { command, sealed },
    }
}

#[cfg(target_os = "linux")]
#[test]
fn timeout_kills_grandchild() {
    assert_timeout_kills_grandchild("wait");
}

#[cfg(target_os = "linux")]
#[test]
fn pipe_timeout_kills_grandchild_after_root_exit() {
    assert_timeout_kills_grandchild("exit 0");
}

#[cfg(target_os = "linux")]
fn assert_timeout_kills_grandchild(tail: &str) {
    let dir = std::env::temp_dir().join(format!("wefton-isolated-{}-{tail}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grandchild");
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        &format!("sleep 5 & echo $! > '{}'; {tail}", file.display()),
    ]);
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let outcome = BubblewrapRuntimeLaunch::run(
        unsealed_for_timeout_test(command),
        None,
        Duration::from_millis(1200),
    );
    let pid: u32 = std::fs::read_to_string(&file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "grandchild {pid} survived"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(outcome, Err(VERSION_TIMEOUT));
}

#[cfg(target_os = "linux")]
#[test]
fn lingering_descendant_killed_and_run_succeeds() {
    let dir = std::env::temp_dir().join(format!("wefton-isolated-linger-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grandchild");
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        &format!(
            "sleep 30 >/dev/null 2>&1 & echo $! > '{}'; printf ok; exit 0",
            file.display()
        ),
    ]);
    let outcome = BubblewrapRuntimeLaunch::run(
        unsealed_for_timeout_test(command),
        None,
        Duration::from_secs(5),
    );
    assert_eq!(outcome, Ok((true, b"ok".to_vec())));
    let pid: u32 = std::fs::read_to_string(&file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "grandchild {pid} survived"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(not(windows))]
#[test]
fn windows_launch_refuses_off_windows() {
    let launch = WindowsMxcRuntimeLaunch::new(PathBuf::new());
    assert_eq!(
        launch.version_line(&candidate("/missing/codex.exe"), Duration::from_secs(1)),
        Err(VERSION_UNREADABLE)
    );
}

#[cfg(windows)]
#[test]
fn windows_launch_runs_a_system_version_probe() {
    let root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let candidates = [
        root.join(r"System32\curl.exe"),
        root.join(r"System32\tar.exe"),
    ];
    let program = candidates
        .iter()
        .find(|path| path.is_file())
        .expect("a System32 probe program must exist on the Windows host");
    let sandbox = Sandboxed::new("probe-rt");
    let launch = WindowsMxcRuntimeLaunch::new(sandbox.data.clone());
    let probe = candidate(&program.to_string_lossy());
    assert_eq!(
        launch.version_line(&probe, Duration::from_secs(30)),
        Err("sandbox_setup_required")
    );
    sandbox.setup();
    let digest = sha_hex(program);
    let hashed = super::super::host_admission::AdmittedCandidate::new(
        program.clone(),
        program.to_string_lossy().into_owned(),
        digest.clone(),
        None,
    );
    let staged = launch
        .version_line(&hashed, Duration::from_secs(30))
        .expect("the probe runs the verified cached copy");
    assert!(!staged.is_empty(), "version line must not be empty");
    let name = program.file_name().expect("program name");
    assert!(
        sandbox
            .data
            .join("image-cache")
            .join(&digest)
            .join(name)
            .is_file()
    );
    assert!(
        !sandbox.ledger_names(&root),
        "nothing outside the data folder"
    );
    let line = launch
        .version_line(&probe, Duration::from_secs(30))
        .expect("the restricted Windows probe must run the system program");
    assert!(!line.is_empty(), "version line must not be empty");
    assert!(
        sandbox.retired("runtime-probe"),
        "the probe identity is retired"
    );
}

#[cfg(windows)]
fn sha_hex(path: &std::path::Path) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(std::fs::read(path).expect("image"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(windows)]
struct Sandboxed {
    data: PathBuf,
    key: String,
    _serial: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl Sandboxed {
    fn new(tag: &str) -> Self {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let data = std::env::temp_dir().join(format!("wefton-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&data).expect("data folder");
        let key = format!("Software\\wefton-{tag}-{}", std::process::id());
        Self {
            data,
            key,
            _serial: serial,
        }
    }

    fn setup(&self) {
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: self.data.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "windows".into(),
        };
        let argv = ["sandbox", "setup", "--registry-key", &self.key].map(str::to_owned);
        crate::win_sandbox_command::sandbox(&argv, &context, &mut Vec::new()).expect("setup");
    }

    fn ledger_names(&self, root: &std::path::Path) -> bool {
        let ledger = self.data.join("control").join("acl-ledger");
        let text = std::fs::read_to_string(ledger).expect("ledger");
        let escaped = root.to_string_lossy().replace('\\', "\\\\");
        text.to_lowercase().contains(&escaped.to_lowercase())
    }

    fn retired(&self, tag: &str) -> bool {
        let record = self.data.join("control").join("acl-install.json");
        !std::fs::read_to_string(record)
            .expect("install record")
            .contains(tag)
    }
}

#[cfg(windows)]
impl Drop for Sandboxed {
    fn drop(&mut self) {
        let keys = std::slice::from_ref(&self.key);
        let _ = wefton_isolation_backends::win_rt_acl::ops::revoke_all(&self.data, keys);
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

#[cfg(windows)]
#[test]
fn windows_usage_query_writes_its_login_but_never_the_roots() {
    use wefton_execution_ports::isolation_backend::{IsolationBackend, UsageQueryLaunchRequest};
    use wefton_isolation_backends::win_launch::{WindowsDataBackend, WindowsMxcBackend};
    let root = wefton_process::win_process::windows_system_root()
        .unwrap_or_else(|| r"C:\Windows".to_owned());
    let sandbox = Sandboxed::new("usage-rt");
    let login = sandbox.data.join("login-fixture");
    std::fs::create_dir_all(&login).expect("login folder");
    std::fs::write(login.join("marker.txt"), "fixture-login-marker").expect("marker");
    let written = login.join("written.txt");
    let mut request = UsageQueryLaunchRequest {
        project_id: "proj".into(),
        runtime_id: "fixture".into(),
        launch_context_ref: "wefton-usage-launch:proj".into(),
        effective_os_identity: "fixture-user".into(),
        executable: format!(r"{root}\System32\cmd.exe"),
        args: ["/d", "/q", "/k"].map(str::to_owned).to_vec(),
        stdin: vec![
            format!(r#"type "{}\marker.txt""#, login.display()),
            r#"type "%SSL_CERT_FILE%""#.into(),
            format!(r#"(echo x> "{}") 2>nul"#, written.display()),
            r#"(echo x>> "%SSL_CERT_FILE%") 2>nul"#.into(),
            r#"echo {"id":2,"done":true}"#.into(),
        ],
        credential_reference: None,
        access_requirements: vec!["isolated-usage-query".into()],
        timeout_ms: 30_000,
        until: Some(r#""id":2"#.into()),
        executable_digest: Some(sha_hex(std::path::Path::new(&format!(
            r"{root}\System32\cmd.exe"
        )))),
        turn: None,
    };
    let reason = |error: wefton_foundation::core_error::WeftonError| {
        error
            .details
            .get("reason")
            .map(|reason| format!("{reason:?}"))
    };
    let bare = WindowsMxcBackend.run_usage_query(&request).unwrap_err();
    assert!(reason(bare).is_some_and(|r| r.contains("usage_scoped_launcher_unavailable")));
    let bound = WindowsDataBackend::new(sandbox.data.clone());
    let unset = bound.run_usage_query(&request).unwrap_err();
    assert!(reason(unset).is_some_and(|r| r.contains("sandbox_setup_required")));
    sandbox.setup();
    let unaudited = wefton_isolation_backends::win_usage_query::run_with_login(
        &sandbox.data,
        &request,
        Some(&login),
        None,
    )
    .unwrap_err();
    assert!(reason(unaudited).is_some_and(|r| r.contains("usage_audit_unavailable")));
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = events.clone();
    let audit: wefton_isolation_backends::win_launch::OneShotAudit =
        std::sync::Arc::new(move |event| {
            let line = format!("{} {} {}", event.action, event.identity, event.grants.len());
            seen.lock().unwrap().push(line);
            Ok(())
        });
    let taken = |prefix: &str| {
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.starts_with(prefix))
            .count()
    };
    let started = std::time::Instant::now();
    let text = wefton_isolation_backends::win_usage_query::run_with_login(
        &sandbox.data,
        &request,
        Some(&login),
        Some(&audit),
    )
    .expect("the restricted usage query runs");
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "stopped at the marker"
    );
    assert!(text.contains("fixture-login-marker"), "{text}");
    assert!(text.contains("-----END CERTIFICATE-----"), "roots readable");
    assert!(text.contains(r#"{"id":2,"done":true}"#), "{text}");
    assert!(
        written.exists(),
        "the login folder is writable for the query"
    );
    let roots = std::fs::read_dir(sandbox.data.join("tls-roots"))
        .expect("roots folder")
        .filter_map(Result::ok)
        .map(|entry| std::fs::read_to_string(entry.path()).expect("bundle"))
        .collect::<Vec<_>>();
    assert_eq!(roots.len(), 1);
    assert!(
        !roots[0].trim_end().ends_with('x'),
        "the roots bundle is read-only"
    );
    assert!(
        sandbox.retired("usage-query"),
        "the query identity is retired"
    );
    assert_eq!(
        (
            taken("sandbox.oneshot.granted usage-query-"),
            taken("sandbox.oneshot.revoked usage-query-")
        ),
        (1, 1)
    );
    let hung = UsageQueryLaunchRequest {
        stdin: vec!["echo waiting".into()],
        timeout_ms: 15_000,
        ..request.clone()
    };
    let timed = wefton_isolation_backends::win_usage_query::run_with_login(
        &sandbox.data,
        &hung,
        Some(&login),
        Some(&audit),
    )
    .unwrap_err();
    assert!(
        format!("{:?}", timed.details).contains("usage_source_timed_out"),
        "{timed:?}"
    );
    assert!(sandbox.retired("usage-query"), "a killed query is retired");
    assert_eq!(taken("sandbox.oneshot.revoked usage-query-"), 2);
    let leaked = "usage-query-00000000deadbeef";
    wefton_isolation_backends::win_rt_acl::ops::converge_launch(
        &sandbox.data,
        leaked,
        &[wefton_isolation_backends::win_rt_acl::ops::LaunchGrant {
            path: login.clone(),
            access: wefton_isolation_backends::win_rt_acl::ops::GrantAccess::Write,
        }],
        &[],
        &mut wefton_isolation_backends::win_rt_acl::ops::RowCounter::default(),
    )
    .expect("a leaked identity's grants");
    assert!(!sandbox.retired(leaked));
    let owners = sandbox.data.join("control").join("oneshot");
    std::fs::create_dir_all(&owners).expect("owners folder");
    std::fs::write(owners.join(format!("{leaked}.owner")), "4294967295 1").expect("owner");
    assert_eq!(
        wefton_isolation_backends::win_restricted_oneshot::sweep(&sandbox.data, Some(&audit)),
        1
    );
    assert!(!sandbox.ledger_names(std::path::Path::new(&root)));
    assert!(sandbox.retired(leaked), "a dead owner's identity is swept");
    assert_eq!(
        taken("sandbox.oneshot.swept usage-query-00000000deadbeef"),
        1
    );
    // A silent server exit must end the marker wait immediately.
    let started = Instant::now();
    request.stdin = vec!["exit /b 3".into()];
    let failed = bound.run_usage_query(&request).unwrap_err();
    assert!(reason(failed).is_some_and(|r| r.contains("usage_source_nonzero_exit")));
    assert!(started.elapsed() < Duration::from_secs(60));
    assert!(
        sandbox.retired("usage-query"),
        "a failed query is retired too"
    );
}

#[test]
fn win_mxc_error_preserves_deadline_and_cleanup_codes() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let with_reason = |reason: &str| WeftonError {
        code: ErrorCode::IoError,
        message: "test".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    };
    assert_eq!(
        super::map_win_mxc_error(&with_reason("deadline_exceeded")),
        VERSION_TIMEOUT
    );
    assert_eq!(
        super::map_win_mxc_error(&with_reason("profile_cleanup_failed")),
        "runtime_cleanup_unconfirmed"
    );
    assert_eq!(
        super::map_win_mxc_error(&with_reason("cleanup_unconfirmed")),
        "runtime_cleanup_unconfirmed"
    );
    assert_eq!(
        super::map_win_mxc_error(&with_reason("profile_create_failed")),
        VERSION_UNREADABLE
    );
}

#[test]
fn unavailable_isolation_refuses_both_operations() {
    let unavailable = NoIsolatedLaunch;
    assert_eq!(
        unavailable.version_line(&candidate("/proc/123/fd/9"), Duration::ZERO),
        Err(VERSION_UNREADABLE)
    );
    assert_eq!(
        unavailable.schema_files(&candidate("/proc/123/fd/9"), &[], Duration::ZERO),
        Err(VERSION_UNREADABLE)
    );
}

#[cfg(unix)]
#[test]
fn schema_file_read_rejects_links_fifo_escape_and_oversize() {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    std::fs::write(out.join("good.json"), b"{}").unwrap();
    assert_eq!(
        super::read_schema_file(&out, "good.json", end).as_deref(),
        Some(b"{}".as_slice())
    );
    assert!(super::read_schema_file(&out, "../escape.json", end).is_none());
    assert!(super::read_schema_file(&out, "/abs.json", end).is_none());
    assert!(super::read_schema_file(&out, "", end).is_none());
    std::fs::write(out.join("target.json"), b"{}").unwrap();
    std::os::unix::fs::symlink(out.join("target.json"), out.join("link.json")).unwrap();
    assert!(super::read_schema_file(&out, "link.json", end).is_none());
    assert!(
        std::process::Command::new("mkfifo")
            .arg(out.join("fifo.json"))
            .status()
            .unwrap()
            .success()
    );
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let out_clone = out.clone();
    std::thread::spawn(move || {
        let skipped = super::read_schema_file(&out_clone, "fifo.json", end).is_none();
        let _ = done_tx.send(skipped);
    });
    assert!(
        done_rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("FIFO schema file must not block")
    );
    let outside = root.path().join("outside.json");
    std::fs::write(&outside, b"{}").unwrap();
    assert!(super::read_schema_file(&out, "../outside.json", end).is_none());
}

#[test]
#[cfg(target_os = "linux")]
fn networked_login_probe_scopes_like_a_shared_network_turn() {
    // The Antigravity login probe shares the host network: on a
    // scoping kernel its guest runs behind the Landlock helper, on
    // an older kernel exactly as before.
    let scratch = tempfile::tempdir().unwrap();
    let launch_bin = scratch.path().join("vendor");
    std::fs::write(&launch_bin, b"#!/bin/sh\n").unwrap();
    let launch =
        BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), scratch.path().join("stage"));
    for networked in [false, true] {
        let unsealed = launch
            .probe_command_unsealed(
                launch_bin.to_str().unwrap(),
                None,
                None,
                &["login", "--status"],
                None,
                networked,
            )
            .expect("the probe words build");
        // The stand-in takes the place of the user scope systemd would
        // confirm: the argv is asserted without needing one.
        let command = BubblewrapRuntimeLaunch::seal_probe_command_in(unsealed, &probe_stand_in())
            .expect("a stand-in seal never fails");
        // The scoped start wraps the bubblewrap argv: the helper words
        // are read below the scope prefix, like the launch list reads them.
        let outer: Vec<_> = command
            .as_scoped_command()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let at = outer
            .iter()
            .position(|arg| arg == "/usr/bin/bwrap")
            .expect("the scoped start wraps bubblewrap");
        let args = &outer[at + 1..];
        let scoped =
            networked && wefton_isolation_backends::desktop_launch::landlock_scoping_available();
        let helper = wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST;
        let flag = wefton_isolation_backends::desktop_launch::LANDLOCK_EXEC_FLAG;
        let end = args.iter().position(|arg| arg == "--").unwrap();
        let bound = args[..end]
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[2] == helper);
        let guest = &args[end + 1..];
        assert_eq!(bound, scoped, "networked={networked}: {args:?}");
        assert_eq!(
            guest.first().map(String::as_str) == Some(helper)
                && guest.get(1).map(String::as_str) == Some(flag),
            scoped,
            "networked={networked}: {args:?}"
        );
    }
}

//! One test over every place that starts a sandbox: each builder's
//! real arguments must carry wefton's read-only mark at
//! [`wefton_contracts::sandbox_role::SANDBOX_MARK`]. The person-or-agent
//! wall believes only that mark, so a builder that forgets it silently
//! re-opens the gate. The match on [`LaunchPath`] is exhaustive on
//! purpose: a new launch path without an arm here fails to compile, so
//! a new place without the mark is red.
//!
//! Two builders stay mark-free on purpose, and this test pins them:
//! the host-root preflight probe and the confined git runner both run
//! a fixed program against the host root, where no mount point may be
//! created, so the test pins the fixed program instead of the mark.
//! (The code-index parser is the third of that kind; it builds its
//! words inline and has no builder to walk.)

use wefton_contracts::sandbox_role::sandbox_mark_argv;
use wefton_isolation_backends::launch_table::LaunchPath;

fn has_mark(words: &[String]) -> bool {
    let mark = sandbox_mark_argv();
    words.windows(mark.len()).any(|window| window == mark)
}

/// No builder may join another user namespace or only try for one:
/// every wefton sandbox runs in a child user namespace, which the
/// wall trusts as its second sign when the mount table cannot be read.
fn no_userns_escape(words: &[String], whose: &str) {
    for forbidden in ["--userns", "--userns2", "--unshare-user-try"] {
        assert!(
            !words.iter().any(|word| word == forbidden),
            "{whose} must not carry {forbidden}: {words:?}"
        );
    }
}

fn demand_mark(words: &[String], whose: &str) {
    assert!(has_mark(words), "{whose} carries the mark: {words:?}");
    // The mark is a mount control: past `--` it would be guest argv
    // and mount nothing. Fragments without `--` skip this.
    if let Some(separator) = words.iter().position(|word| word == "--") {
        let mark = sandbox_mark_argv();
        let at = words
            .windows(mark.len())
            .position(|window| window == mark)
            .expect("the mark found above");
        assert!(
            at + mark.len() <= separator,
            "{whose} mounts the mark before `--`: {words:?}"
        );
    }
    no_userns_escape(words, whose);
}

fn scratch_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wefton-marktest-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir.canonicalize().expect("scratch dir canonical")
}

/// One launch-table row: build its real arguments and demand the mark.
/// Exhaustive on purpose (see the module docs).
fn check_launch_path(path: LaunchPath) {
    let workspace = std::path::Path::new("/work/project");
    let helper = std::path::Path::new("/bin/wefton");
    match path {
        // Production agent turns (worker, engineer, researcher,
        // dispatcher, integrator) and the reviewer turn: the shared
        // mount builder in both shapes.
        LaunchPath::LinuxAgent => {
            for (writable, reviewer, whose) in [
                (true, false, "the bubblewrap turn"),
                (false, true, "the reviewer turn"),
            ] {
                let mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
                    workspace,
                    None,
                    helper,
                    writable,
                    &[],
                    workspace,
                    None,
                    reviewer,
                )
                .expect("turn mounts build");
                demand_mark(&mounts, whose);
            }
        }
        // Browser sandboxes go through the same shared builder (the
        // browser only adds same-path binds after it).
        LaunchPath::Browser => {
            let mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
                workspace,
                None,
                helper,
                true,
                &[],
                workspace,
                None,
                true,
            )
            .expect("browser mounts build");
            demand_mark(&mounts, "the browser sandbox");
        }
        // The outer-visibility probe builds its mounts with the shared
        // builder under a data-root host view, like production.
        LaunchPath::Canary => {
            let root = scratch_dir("canary-root");
            let view =
                wefton_isolation_backends::bwrap_launch::HostView::new(&[], Some(&root), &root);
            let mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
                workspace,
                Some(view),
                helper,
                true,
                &[],
                workspace,
                None,
                false,
            )
            .expect("canary mounts build");
            demand_mark(&mounts, "the canary probe");
            let _ = std::fs::remove_dir_all(&root);
        }
        // The code-index parser runs a fixed parser binary against the
        // host root (no new root, so no mark is possible), never an
        // agent, vendor, or runtime program, and serves no person.
        LaunchPath::ParserChild => {}
        // Usage-source queries run the runtime's own usage executable.
        LaunchPath::UsageQuery => {
            let request = usage_request();
            for login in [
                None,
                Some(&["--setenv".to_owned(), "A".to_owned(), "b".to_owned()][..]),
            ] {
                let argv =
                    wefton_isolation_backends::linux_bubblewrap::usage_query_argv(&request, login);
                demand_mark(&argv, "the usage query");
            }
        }
        // Isolated runtimes: the probe base plus the reviewed builder
        // the reviewed probe and the preparation both use.
        LaunchPath::RuntimeIsolated => {
            let launch = super::runtime_isolated::BubblewrapRuntimeLaunch::new(
                "/usr/bin/bwrap".into(),
                "/tmp/wefton-marktest-scratch".into(),
            );
            for networked in [false, true] {
                let command = launch.base("/proc/self/fd/9", networked);
                let argv: Vec<String> = command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect();
                demand_mark(&argv, "the isolated runtime base");
            }
            let dir = scratch_dir("reviewed");
            let binary = dir.join("runtime");
            std::fs::write(&binary, b"probe").expect("reviewed binary");
            let lock = wefton_isolation_backends::run_lease_sync::start_installed(
                &wefton_isolation_backends::run_lease_sync::InstalledStart {
                    data_dir: dir.clone(),
                    runtime: "test.runtime".into(),
                    install: "host-fixture".into(),
                },
            )
            .expect("the install's shared lock");
            // The stand-in takes the place of the user scope systemd would
            // confirm: argv inspection needs no scope.
            let scope = wefton_isolation_backends::bwrap_launch::Scope::stand_in(
                "wefton-mark-test",
                wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
            );
            for networked in [false, true] {
                let scoped = wefton_isolation_backends::reviewed_sandbox::command_scoped(
                    &wefton_isolation_backends::reviewed_sandbox::ReviewedLaunch {
                        bwrap: std::path::Path::new("/usr/bin/bwrap"),
                        binary: &binary,
                        guest_exe: "/opt/tool",
                        argv: &[],
                        env: &[],
                        home_src: None,
                        home_guest: "/tmp/guest-home",
                        work_src: None,
                        chdir: "/tmp",
                        payload: None,
                        networked,
                    },
                    &scope,
                    &lock,
                )
                .expect("reviewed command builds");
                // The scoped start wraps the bubblewrap argv: the mark is
                // read below the scope prefix, like the launch list reads it.
                let outer: Vec<String> = scoped
                    .as_scoped_command()
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect();
                let at = outer
                    .iter()
                    .position(|arg| arg == "/usr/bin/bwrap")
                    .expect("the scoped start wraps bubblewrap");
                demand_mark(&outer[at + 1..], "the reviewed sandbox");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
        // Tier-2 model sandboxes wrap the vendor executable.
        LaunchPath::Tier2Process => {
            let data = scratch_dir("tier2-data");
            let argv = super::tier2_runtime::wrap_request_for_mark_test(
                "/host/runtime".into(),
                "/guest/runtime".into(),
                "/mosaic".into(),
                data.clone(),
            );
            demand_mark(&argv, "the tier-2 sandbox");
            let _ = std::fs::remove_dir_all(&data);
        }
        // The check runner.
        LaunchPath::CheckLaunch => {
            let plan = wefton_isolation_backends::check_launch_linux::build(
                &check_request(),
                (format!("sha256:{}", "a".repeat(64)), "/image".into()),
                wefton_isolation_backends::linux_bubblewrap::CheckLimits::default(),
                None,
                None,
            )
            .expect("check plan builds");
            let argv: Vec<String> = plan
                .argv
                .iter()
                .map(|arg| arg.to_str().expect("check plan words are text").to_owned())
                .collect();
            demand_mark(&argv, "the check runner");
        }
        // The relay: the approved tool server beside the agent.
        LaunchPath::ToolServer => {
            let relay = wefton_isolation_backends::tool_server::tool_server_args(
                &wefton_isolation_backends::tool_server::ToolServerView {
                    program: "/srv/tool".into(),
                    program_at: "/srv/tool".into(),
                    args: Vec::new(),
                    network: false,
                    project: None,
                },
            )
            .expect("relay args build");
            demand_mark(&relay, "the relay");
        }
        // Windows sandboxes hold no bubblewrap and no mount table; the
        // wall reads neither there.
        LaunchPath::WinAgent => {}
    }
}

#[test]
fn sandbox_mark_on_every_builder() {
    let mark = sandbox_mark_argv();
    assert_eq!(
        mark[1],
        wefton_contracts::sandbox_role::SANDBOX_MARK,
        "the mark lives at wefton's fixed path"
    );
    for path in [
        LaunchPath::LinuxAgent,
        LaunchPath::Browser,
        LaunchPath::Canary,
        LaunchPath::ParserChild,
        LaunchPath::UsageQuery,
        LaunchPath::RuntimeIsolated,
        LaunchPath::Tier2Process,
        LaunchPath::CheckLaunch,
        LaunchPath::ToolServer,
        LaunchPath::WinAgent,
    ] {
        check_launch_path(path);
    }
    // The login-health probe runs the runtime's own binary with its
    // sign-in file bound beside it. No launch-table row; walked here.
    let login = super::n01_login::login_probe_argv(
        3,
        4,
        "/tmp/.codex",
        "/tmp/.codex/auth.json",
        Some(("CODEX_HOME", "/tmp/.codex")),
        &["app-server"],
    );
    demand_mark(&login, "the login probe");
    #[cfg(target_arch = "x86_64")]
    check_check_image_probes();
    // The host-root preflight probe execs only /usr/bin/true, so no
    // person can act inside it and there is no sandbox to mark (its
    // root is the host's, where no mount point may be created). It must
    // stay mark-free so it never touches the host's /run.
    for isolated in [false, true] {
        let probe = wefton_isolation_backends::linux_probe::probe_argv(isolated);
        assert!(
            !has_mark(&probe),
            "the host preflight probe must not touch the host root: {probe:?}"
        );
        assert!(
            probe.last().map(String::as_str) == Some("/usr/bin/true"),
            "the host preflight probe execs nothing but true: {probe:?}"
        );
    }
    check_confined_git();
}

/// The check-image probes verify a check image with `/bin/sh -n`
/// (parse only, nothing executes) and carry the mark like every other
/// sandbox with its own root.
#[cfg(target_arch = "x86_64")]
fn check_check_image_probes() {
    let probe = super::n01_check_profile::check_image_probe_argv("/image");
    demand_mark(&probe, "the check image probe");
    assert!(
        probe.ends_with(&["--".to_owned(), "/bin/sh".to_owned(), "-n".to_owned()][..]),
        "the check image probe parses but never executes: {probe:?}"
    );
}

/// Confined git runs the fixed git program against the host root (no
/// new root), but its mount namespace is always new, so a tmpfs mark
/// stays private to it and every hook sees it. It must carry the mark
/// and run nothing but git after its limit wrapper.
fn check_confined_git() {
    // Where bubblewrap cannot sandbox, host git runs directly by
    // design (neutered, unconfined): there is no confined git here,
    // so the mark below is vacuous and only checked where git
    // confines.
    if !wefton_process::host_git::bubblewrap_usable() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let data = scratch_dir("git-data");
    std::fs::write(
        data.join(wefton_foundation::data_folder::DATA_STORE_FILE),
        b"",
    )
    .expect("store file");
    let copy = data.join("worktrees/p/w");
    std::fs::create_dir_all(copy.join(".git")).expect("repo dir");
    let env = std::collections::BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let prepared = wefton_process::host_git::host_git(&copy, ["status"], &env, &fresh)
        .expect("confined git builds");
    assert!(prepared.confined, "a data-folder repo is confined");
    let args: Vec<String> = prepared
        .args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        args.iter().any(|arg| arg == "--unshare-all"),
        "the confined run is sandboxed: {args:?}"
    );
    assert!(
        has_mark(&args),
        "confined git runs repository-named programs, so it carries the mark: {args:?}"
    );
    assert!(
        !args
            .windows(2)
            .any(|pair| pair[0] == "--tmpfs" && pair[1] == "/"),
        "confined git keeps the host root: {args:?}"
    );
    let command_at = args
        .iter()
        .rposition(|arg| arg == "--")
        .expect("a command separator");
    let word = args
        .get(command_at + 1)
        .map(String::as_str)
        .unwrap_or_default();
    assert!(
        word == "git"
            || (std::path::Path::new(word).is_absolute()
                && std::path::Path::new(word)
                    .file_name()
                    .is_some_and(|name| name == "git")),
        "confined git runs nothing but git (the caller's own, by absolute path): {args:?}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

fn usage_request() -> wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest {
    wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest {
        project_id: "project-fixture".into(),
        runtime_id: "runtime-fixture".into(),
        launch_context_ref: "wefton-usage-launch:fixture".into(),
        effective_os_identity: "fixture".into(),
        executable: "/bin/tool".into(),
        args: Vec::new(),
        stdin: Vec::new(),
        credential_reference: None,
        access_requirements: Vec::new(),
        timeout_ms: 1000,
        until: None,
        executable_digest: None,
        turn: None,
    }
}

// NOTE: the breaker's `brk_every_builder_requests_child_userns`
// stood here and was removed by design, not by accident. It
// trusted a narrow uid map as its second sign, which needs every sandbox
// in a child user namespace. Asks the kernel instead
// (no-new-privs plus a seccomp filter): `uid_map` is a file, and every
// sign read from a file can be hidden or faked. The seccomp sweep test
// (`real_iso_redteam_seccomp_sweep_every_launch_is_filtered`) proves the
// kernel signs at runtime for every launch instead.

/// Confined git must carry the mark. It runs `git`
/// with an agent-written repository, and git starts programs the
/// repository names (hooks, filters, diff drivers), so arbitrary
/// agent-controlled code runs in this sandbox. Its mount table reads
/// clean with no mark, and the wall serves whoever runs there as a
/// person. A `--tmpfs` mark in a host-root sandbox stays private to
/// the mount namespace (it never touches the host's /run), so the
/// carve-out's justification does not hold. Fails while the confined
/// arguments carry no mark.
#[test]
fn brk_confined_git_carries_mark() {
    // Where bubblewrap cannot sandbox, host git runs directly by
    // design (neutered, unconfined): there is no confined git here,
    // so the mark below is vacuous and only checked where git
    // confines.
    if !wefton_process::host_git::bubblewrap_usable() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let data = scratch_dir("brk-git-data");
    std::fs::write(
        data.join(wefton_foundation::data_folder::DATA_STORE_FILE),
        b"",
    )
    .expect("store file");
    let copy = data.join("worktrees/p/w");
    std::fs::create_dir_all(copy.join(".git")).expect("repo dir");
    let env = std::collections::BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let prepared = wefton_process::host_git::host_git(&copy, ["status"], &env, &fresh)
        .expect("confined git builds");
    assert!(prepared.confined, "a data-folder repo is confined");
    let args: Vec<String> = prepared
        .args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        has_mark(&args),
        "confined git runs agent-named programs, so it must carry the mark: {args:?}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// The launch table must refuse mounts at wefton's
/// own mark, like it refuses them at the channel. Today only the
/// channel dir is protected; a bind or tmpfs at `/run/wefton-sandbox`
/// passes `admit`, so any future builder that adds caller-controlled
/// mounts after its mark can be made to hide it. Fails while `admit`
/// accepts these.
#[test]
fn brk_launch_table_refuses_mark_binds() {
    use wefton_isolation_backends::launch_table::Launch;
    let mark = wefton_contracts::sandbox_role::SANDBOX_MARK;
    for options in [
        vec!["--ro-bind", "/tmp/x", mark, "--", "/bin/true"],
        vec!["--bind", "/tmp/x", mark, "--", "/bin/true"],
        vec!["--tmpfs", mark, "--", "/bin/true"],
    ] {
        let launch = Launch::linux_agent("worker");
        assert!(
            launch.admit(&options).is_err(),
            "admit must refuse a mount at the mark: {options:?}"
        );
    }
}

fn check_request() -> wefton_execution_ports::isolation_backend::CheckExecutionRequest {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::isolation_backend::CheckSandboxKind;
    use wefton_foundation::core_error::JsonValue;
    wefton_execution_ports::isolation_backend::CheckExecutionRequest {
        check_limits: None,
        project_id: "project-fixture".into(),
        space_id: "space-fixture".into(),
        task_id: "task-fixture".into(),
        run_id: "run-fixture".into(),
        limits: None,
        kind: CheckSandboxKind::Native,
        sandbox: JsonValue::Null,
        copy_path: "/copy".into(),
        cwd: "sub".into(),
        argv: vec!["tool".into()],
        work_read_write: false,
        deadline: PlatformDeadline {
            operation_id: "id".into(),
            phase: "verify".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: None,
        output_cap_bytes: 100,
        cancel_slice_ms: 50,
        cleanup_timeout: std::time::Duration::from_secs(1),
    }
}

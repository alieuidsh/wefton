#![cfg(target_os = "linux")]
#![allow(clippy::result_large_err)]
use crate::common::{Executable, Script, spawn_request};

use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
#[cfg(target_os = "linux")]
use wefton_isolation_backends::bwrap_launch;
use wefton_isolation_backends::linux_bubblewrap::{BubblewrapBackend, with_launch_inputs};
use wefton_isolation_backends::linux_exec;

struct Process {
    spawns: AtomicUsize,
    cancels: AtomicUsize,
    cancel_at: usize,
}
#[rustfmt::skip]
impl ProcessPort for Process {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_owned_scoped(&self, _: &ProcessSpawnRequest, _: &WorkIdentity, _: &str) -> SpawnOutcome { self.spawns.fetch_add(1, Ordering::SeqCst); unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn cancellation_requested(&self, _: &str) -> Result<bool, wefton_foundation::core_error::WeftonError> { Ok(self.cancels.fetch_add(1, Ordering::SeqCst) + 1 == self.cancel_at) }
}
fn harness(
    fail: usize,
    class: PlatformErrorClass,
    reason: &'static str,
    cancel_at: usize,
) -> (BubblewrapBackend, Arc<Process>, Arc<Script>) {
    let script = Arc::new(Script {
        calls: Arc::new(AtomicUsize::new(0)),
        drops: Arc::new(AtomicUsize::new(0)),
        budget: Arc::new(AtomicU64::new(10_000)),
        fail,
        class,
        reason,
        retained: None,
        strict_sign_in: true,
    });
    let process = Arc::new(Process {
        spawns: AtomicUsize::new(0),
        cancels: AtomicUsize::new(0),
        cancel_at,
    });
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: Default::default(),
            profiles: script.clone(),
            executables: script.clone(),
            authorization: script.clone(),
            stdio: script.clone(),
        },
        None,
    )
    .with_scope_limits(bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap())
    .with_work_ref("w");
    (backend, process, script)
}
/// Point every scope of a spawn request at a real data folder: a turn
/// takes its install's shared lock before its first look at the
/// program's files, and a missing data folder refuses the start.
fn with_data_dir(mut request: BackendSpawnRequest, data: &std::path::Path) -> BackendSpawnRequest {
    let data: String = data.to_str().unwrap().into();
    request.scope.data_dir_identity = data.clone();
    request.work.scope.data_dir_identity = data.clone();
    request.policy.scope.data_dir_identity = data.clone();
    request.version.scope.data_dir_identity = data.clone();
    request.lease.scope.data_dir_identity = data;
    request
}

fn refused(
    backend: &BubblewrapBackend,
    process: &Process,
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
) -> PlatformError {
    let BackendLaunchResult::Refused(err) = backend.spawn(request) else {
        panic!("expected refusal")
    };
    assert_eq!(err.class, class);
    assert_eq!(err.reason_code, reason);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    *err
}

struct ExecutableVariant {
    script: Arc<Script>,
    helper: &'static str,
    runtime: &'static str,
}
impl LinuxExecutablePort for ExecutableVariant {
    fn acquire_executable(
        &self,
        request: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        self.script.call(request, 2)?;
        Ok(Box::new(Executable(
            self.script.as_ref().clone(),
            LinuxExecutableValues {
                bubblewrap_host_executable: self.helper.into(),
                runtime_guest_executable: self.runtime.into(),
                runtime_executable_identity: "opaque executable".into(),
                installation_mounts: vec![],
            },
        )))
    }
}
fn variant_backend(
    helper: &'static str,
    runtime: &'static str,
) -> (BubblewrapBackend, Arc<Process>, Arc<Script>) {
    let (_, process, script) = harness(
        0,
        PlatformErrorClass::Unsupported,
        "linux_launch_input_unavailable",
        0,
    );
    let inputs = LinuxLaunchInputs {
        admissions: Default::default(),
        profiles: script.clone(),
        executables: Arc::new(ExecutableVariant {
            script: script.clone(),
            helper,
            runtime,
        }),
        authorization: script.clone(),
        stdio: script.clone(),
    };
    (
        with_launch_inputs(process.clone(), inputs, None)
            .with_scope_limits(bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap())
            .with_work_ref("w"),
        process,
        script,
    )
}
#[test]
fn runtime_argv_preserves_exact_strings_and_excludes_prompt() {
    let (_, process, script) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let mut request = spawn_request(vec!["root".into()]);
    let profile = script
        .acquire_profile(&request)
        .unwrap_or_else(|_| panic!("profile"));
    let executable = LinuxExecutableValues {
        bubblewrap_host_executable: "/opt/測試 bwrap".into(),
        runtime_guest_executable: "/opt/工具/runtime app".into(),
        runtime_executable_identity: "opaque".into(),
        installation_mounts: vec![],
    };
    let (command, argv) = linux_exec::runtime_argv(&executable, profile.values(), None, None)
        .unwrap_or_else(|_| panic!("argv"));
    assert_eq!(command, "/opt/測試 bwrap");
    assert_eq!(
        argv,
        [
            "/opt/工具/runtime app",
            "-c",
            "cli_auth_credentials_store=file",
            "app-server"
        ]
    );
    request.transient_input_ref = "P".repeat(1_048_576);
    let (_, after) = linux_exec::runtime_argv(&executable, profile.values(), None, None)
        .unwrap_or_else(|_| panic!("argv"));
    assert_eq!(argv, after);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn read_only_roles_cannot_force_writable_bubblewrap_mounts() {
    for role in [
        "reviewer",
        "researcher",
        "dispatcher",
        "integrator",
        "leader",
    ] {
        let (backend, process, _) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
        let data = wefton_testkit::TempDir::new("wefton-exec-data");
        let mut request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
        request.policy.role = role.into();
        request.policy.work_access = "rw".into();
        refused(
            &backend,
            &process,
            &request,
            PlatformErrorClass::PolicyDenied,
            "linux_launch_input_denied",
        );
    }
}
#[test]
fn read_only_roles_pass_the_role_gate_read_only() {
    // Each read-only agent role, the integrator included, gets past the role
    // gate with read-only work access and stops only at the runtime path
    // check further on; the leader never launches.
    for (role, class, reason) in [
        (
            "reviewer",
            PlatformErrorClass::Unsupported,
            "linux_launch_input_unavailable",
        ),
        (
            "researcher",
            PlatformErrorClass::Unsupported,
            "linux_launch_input_unavailable",
        ),
        (
            "dispatcher",
            PlatformErrorClass::Unsupported,
            "linux_launch_input_unavailable",
        ),
        (
            "integrator",
            PlatformErrorClass::Unsupported,
            "linux_launch_input_unavailable",
        ),
        (
            "leader",
            PlatformErrorClass::PolicyDenied,
            "linux_launch_input_denied",
        ),
    ] {
        let (backend, process, _) = variant_backend("/bin/bwrap", "/opt/codex");
        let data = wefton_testkit::TempDir::new("wefton-exec-data");
        let mut request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
        request.policy.role = role.into();
        request.policy.work_access = "ro".into();
        refused(&backend, &process, &request, class, reason);
    }
}
#[test]
#[rustfmt::skip]
fn helper_and_runtime_path_fail_closed() {
    for (helper, runtime, class, reason) in [
        ("", "/opt/codex", PlatformErrorClass::MissingComponent, "linux_launch_component_missing",),
        ("bwrap", "/opt/codex", PlatformErrorClass::PolicyDenied, "linux_launch_input_denied",),
        ("/bin/bwrap", "../codex", PlatformErrorClass::PolicyDenied, "linux_launch_input_denied",),
        ("/bin/bwrap", "/opt/../codex", PlatformErrorClass::PolicyDenied, "linux_launch_input_denied",),
        ("/bin/bwrap", "/opt/codex", PlatformErrorClass::Unsupported, "linux_launch_input_unavailable",),
    ] {
        let (backend, process, script) = variant_backend(helper, runtime);
        let data = wefton_testkit::TempDir::new("wefton-exec-data");
        let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
        let error = refused(&backend, &process, &request, class, reason);
        if reason == "linux_launch_input_unavailable" { assert_eq!(error.phase, "linux_authorization"); }
        assert_eq!(script.calls.load(Ordering::SeqCst), 7);
        assert_eq!(process.cancels.load(Ordering::SeqCst), 8);
        assert_eq!(script.drops.load(Ordering::SeqCst), 3);
    }
}
#[cfg(target_os = "linux")]
#[test]
#[allow(unsafe_code)]
fn full_network_with_unusable_helper_refuses_before_any_spawn() {
    // Where the kernel can scope, a shared-network turn
    // whose helper path cannot travel as argv (a non-UTF8 install dir) is
    // refused with its reason before anything starts — never unscoped.
    // The override constant exists only with `test-runtime`, so this
    // suite names the variable itself and skips without the feature.
    if !cfg!(feature = "test-runtime") {
        eprintln!(
            "SKIP full_network_with_unusable_helper_refuses_before_any_spawn: rerun with --features test-runtime (the helper override is compiled out otherwise)"
        );
        return;
    }
    if !wefton_isolation_backends::desktop_launch::landlock_scoping_available() {
        eprintln!("SKIP: kernel lacks Landlock scoping");
        return; // Old kernel: no scope to require.
    }
    if crate::run_alone(
        "u_n01_linux_exec_assembly::full_network_with_unusable_helper_refuses_before_any_spawn",
        "WEFTON_IT_ALONE_LINUX_EXEC_ASSEMBLY",
    ) {
        return;
    }
    use std::os::unix::ffi::OsStrExt;
    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    // A real file with a non-UTF8 name: the override only answers for a
    // file that exists.
    let dir = RemoveOnDrop(
        std::env::temp_dir().join(format!("wefton-redfull-r2-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    let helper = dir
        .0
        .join(std::ffi::OsStr::from_bytes(b"wefton-\xff-helper"));
    std::fs::write(&helper, b"#!/bin/sh\nexit 0\n").unwrap();
    // SAFETY: this test runs in a child process of its own (see above).
    unsafe {
        std::env::set_var("WEFTON_TEST_SELF_EXECUTABLE", &helper);
    }
    let (backend, process, _) = variant_backend("/bin/bwrap", "/opt/codex");
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let mut request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
    request.policy.network.mode = wefton_contracts::platform_policy_records::NetworkMode::Full;
    // Two fail-closed barriers stand in front of the spawn: the mount
    // builder (non-UTF8 mounts are refused) and the scope wrap (an
    // unusable helper is refused with its reason). This pins the
    // property, not the barrier order: refused, nothing started.
    let BackendLaunchResult::Refused(error) = backend.spawn(&request) else {
        panic!("a shared-network turn with an unusable helper must be refused");
    };
    unsafe {
        std::env::remove_var("WEFTON_TEST_SELF_EXECUTABLE");
    }
    assert_eq!(error.class, PlatformErrorClass::PolicyDenied);
    assert!(
        [
            "linux_launch_input_denied",
            "linux_shared_network_scoping_denied"
        ]
        .contains(&error.reason_code.as_str()),
        "refused with a reason, got {}",
        error.reason_code
    );
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
#[rustfmt::skip]
fn acquisition_and_authorization_refusals_do_not_spawn() {
    for (stage, class, reason) in [
        (2, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable",),
        (2, PlatformErrorClass::PolicyDenied, "linux_launch_input_denied",),
        (2, PlatformErrorClass::IntegrityFailed, "linux_launch_integrity_failed",),
        (2, PlatformErrorClass::MissingComponent, "linux_launch_component_missing",),
        (3, PlatformErrorClass::PolicyDenied, "linux_launch_input_denied",),
        (3, PlatformErrorClass::Unconfirmed, "linux_launch_input_unconfirmed",),
    ] {
        let (backend, process, script) = harness(stage, class.clone(), reason, 0);
        let data = wefton_testkit::TempDir::new("wefton-exec-data");
        let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
        refused(&backend, &process, &request, class, reason);
        assert_eq!(script.calls.load(Ordering::SeqCst), stage);
    }
}
#[test]
fn legacy_constructor_refuses_with_original_reason() {
    let (_, process, _) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let backend = BubblewrapBackend::new(process.clone());
    let request = spawn_request(vec![]);
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::PolicyDenied,
        "reason-spawn-1",
    );
    let request = spawn_request(vec!["root".into()]);
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::Unsupported,
        "reason-spawn-1",
    );
}

#[test]
#[rustfmt::skip]
fn unregistered_store_key_is_denied_by_authorization_owner() {
    let (backend, process, script) = harness(0, PlatformErrorClass::PolicyDenied, "linux_launch_input_denied", 0);
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let mut request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
    request.policy.sign_in_store_access_ref = "/opaque/other-store".into();
    refused(&backend, &process, &request, PlatformErrorClass::PolicyDenied, "linux_launch_input_denied");
    assert_eq!(script.calls.load(Ordering::SeqCst), 3);
}

/// The tool servers belong to the program's own arguments, not to the options
/// of the sandbox, which no longer hold the program.
#[test]
fn codex_gets_its_tool_servers_and_others_do_not() {
    let program = || vec!["/opt/codex".to_owned(), "app-server".to_owned()];
    let servers = ["tickets".to_owned()];
    let codex = linux_exec::program_args(program(), "openai.codex", Some(&servers));
    assert!(
        codex
            .iter()
            .any(|arg| arg.starts_with("mcp_servers.tickets.command="))
    );
    assert_eq!(codex.last().map(String::as_str), Some("app-server"));
    assert_eq!(
        linux_exec::program_args(program(), "pi.pi", Some(&servers)),
        program()
    );
    assert_eq!(
        linux_exec::program_args(program(), "openai.codex", None),
        program()
    );
}

#[test]
#[rustfmt::skip]
fn admitted_mount_and_network_reach_argv() {
    let mounts = vec![LinuxBind { source_identity: "source".into(), source: "/source".into(), destination: "/dest".into(), access: LinuxMountAccess::ReadOnly }];
    let mut options = vec!["--clearenv".into()];
    linux_exec::push_controls(&mut options, &mounts, &LinuxNetworkControl::Isolated, &[]).unwrap();
    assert_eq!(options, ["--clearenv", "--ro-bind", "/source", "/dest", "--unshare-net"]);
}

#[cfg(target_os = "linux")]
#[test]
fn full_network_preserves_read_only_system_mounts_without_rebinding_over_symlinks() {
    let mut argv = guest_base(None).unwrap();
    for path in ["/etc/resolv.conf", "/etc/ssl/certs/ca-certificates.crt"] {
        let target = std::path::Path::new(path).canonicalize().unwrap();
        assert!(
            argv.windows(3).any(|args| args[0].starts_with("--ro-bind")
                && args[1] == args[2]
                && target.starts_with(&args[2])),
            "{path}"
        );
    }
    let original = argv.clone();
    linux_exec::push_controls(&mut argv, &[], &LinuxNetworkControl::Full, &[]).unwrap();
    assert_eq!(argv, original);
}

#[test]
#[rustfmt::skip]
fn admitted_fd_purposes_reach_argv() {
    let fds = [
        InheritedFd { target: 3, source: ControlFdRef(1), purpose: ControlFdPurpose::BwrapInfo },
        InheritedFd { target: 4, source: ControlFdRef(2), purpose: ControlFdPurpose::BwrapBlockFd },
        InheritedFd { target: 5, source: ControlFdRef(3), purpose: ControlFdPurpose::SeccompFilter },
    ];
    let mut options: Vec<String> = vec![];
    linux_exec::push_controls(&mut options, &[], &LinuxNetworkControl::Isolated, &fds).unwrap();
    assert_eq!(options, ["--unshare-net", "--info-fd", "3", "--block-fd", "4", "--seccomp", "5"]);
}

#[cfg(target_os = "linux")]
fn guest_base(masks: Option<&[linux_exec::HostMask]>) -> Result<Vec<String>, ()> {
    let plans = masks
        .map(|masks| {
            masks
                .iter()
                .map(|mask| {
                    let path = mask.path.to_str().ok_or(())?;
                    if !path.starts_with('/')
                        || path == "/"
                        || path.split('/').any(|p| p == "." || p == "..")
                    {
                        return Err(());
                    }
                    if !mask.path.exists() {
                        return Ok(None);
                    }
                    Ok(mask.host_view_entry(path))
                })
                .collect::<Result<Vec<_>, ()>>()
                .map(|p| p.into_iter().flatten().collect::<Vec<_>>())
        })
        .transpose()?;
    let data = std::env::temp_dir();
    let view = plans
        .as_deref()
        .map(|plans| bwrap_launch::HostView::new(plans, None, &data));
    bwrap_launch::scoped_mounts(
        std::path::Path::new("/tmp"),
        view,
        &std::env::current_exe().unwrap(),
        true,
        &[],
        std::path::Path::new("/tmp"),
    )
    .map_err(|_| ())
}

#[cfg(target_os = "linux")]
#[test]
fn guest_host_view_is_read_only_with_every_mask_applied() {
    let dir = std::env::temp_dir().join(format!("r7-masks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("login")).unwrap();
    std::fs::write(dir.join("token"), b"x").unwrap();
    let mask = |name: &str, directory| linux_exec::HostMask {
        path: dir.join(name),
        directory,
        from: None,
    };
    let masks = [
        mask("login", true),
        mask("token", false),
        mask("absent", true),
    ];
    // The project is /tmp, so its covers stand there; /host shows only the opened
    // folder, with the same covers in it.
    let shown = linux_exec::HostMask {
        path: dir.clone(),
        directory: true,
        from: Some(dir.clone()),
    };
    let masks: Vec<_> = masks.into_iter().chain([shown]).collect();
    let argv = guest_base(Some(&masks)).unwrap();
    let view = argv
        .windows(2)
        .position(|a| a == ["--tmpfs", "/host"])
        .expect("the read-only host folder");
    let own = dir.display().to_string();
    let login = format!("/host{own}/login");
    let token = format!("/host{own}/token");
    assert_eq!(
        argv[view + 2..view + 13],
        [
            "--ro-bind",
            &own,
            &format!("/host{own}"),
            "--tmpfs",
            &login,
            "--ro-bind",
            "/dev/null",
            &token,
            "--remount-ro",
            &login,
            "--remount-ro",
        ]
    );
    assert_eq!(argv[view + 13], "/host");
    assert!(!argv.iter().any(|arg| arg.ends_with("/absent")));
    assert!(!guest_base(None).unwrap().iter().any(|a| a == "/host"));
    for bad in ["relative", "/a/../b", "/"] {
        let masks = [linux_exec::HostMask {
            path: bad.into(),
            directory: true,
            from: None,
        }];
        assert!(guest_base(Some(&masks)).is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a sandbox that really started wrote.
#[cfg(target_os = "linux")]
fn sandbox_output(out: std::process::Output) -> std::process::Output {
    wefton_testkit::started(wefton_testkit::output_streams, out)
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_guest_runs_a_real_binary_under_bubblewrap() {
    if std::env::var_os("WEFTON_TEST_BWRAP").is_none() {
        eprintln!("skipping real bubblewrap test: set WEFTON_TEST_BWRAP to enable");
        return;
    }
    let Some(binary) = ["/usr/bin/python3", "/usr/bin/git", "/usr/bin/node"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
    else {
        panic!("WEFTON_TEST_BWRAP requires a guest binary");
    };
    let bwrap = std::path::Path::new("/usr/bin/bwrap");
    assert!(bwrap.exists(), "WEFTON_TEST_BWRAP requires /usr/bin/bwrap");
    let bwrap_version = std::process::Command::new(bwrap)
        .arg("--version")
        .output()
        .unwrap();
    assert!(bwrap_version.status.success());
    eprintln!(
        "bubblewrap version: {}",
        String::from_utf8_lossy(&bwrap_version.stdout).trim()
    );
    let view = wefton_testkit::InView::new();
    let dir = view.path().to_owned();
    std::fs::create_dir_all(dir.join("login")).unwrap();
    std::fs::create_dir_all(dir.join("work")).unwrap();
    std::fs::write(dir.join("login/auth"), b"secret").unwrap();
    std::fs::write(dir.join("token"), b"secret").unwrap();
    let masks = [
        linux_exec::HostMask {
            path: dir.join("login"),
            directory: true,
            from: None,
        },
        linux_exec::HostMask {
            path: dir.join("token"),
            directory: false,
            from: None,
        },
        linux_exec::HostMask {
            path: dir.clone(),
            directory: true,
            from: Some(dir.clone()),
        },
    ];
    // The guest says its word, then becomes the command.
    let once = |command: &[&str]| {
        let mut argv = guest_base(Some(&masks)).unwrap();
        argv.extend([
            "--bind".into(),
            dir.join("work").display().to_string(),
            "/work".into(),
            "--clearenv".into(),
            "--chdir".into(),
            "/work".into(),
            "--".into(),
        ]);
        argv.extend(["/bin/sh".into(), "-c".into()]);
        argv.push(view.script("exec \"$@\""));
        argv.push("sh".into());
        argv.extend(command.iter().map(|s| s.to_string()));
        std::process::Command::new(bwrap)
            .args(&argv)
            .output()
            .unwrap()
    };
    let run = |command: &[&str]| sandbox_output(once(command));
    let version = run(&[binary, "--version"]);
    assert!(
        version.status.success(),
        "{}",
        String::from_utf8_lossy(&version.stderr)
    );
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&version.stdout),
        String::from_utf8_lossy(&version.stderr)
    );
    assert_ne!(shown.trim(), wefton_testkit::sandbox_start::GUEST_WORD);
    eprintln!("guest {binary} --version: {}", shown.trim());
    let check = format!(
        "test \"$(pwd)\" = /work && test ! -s /host{token} && test -z \"$(ls -A /host{login})\" && test ! -e /host/etc && ! touch /host/r7-write 2>/dev/null",
        token = dir.join("token").display(),
        login = dir.join("login").display()
    );
    let masked = run(&["/bin/sh", "-c", &check]);
    assert!(
        masked.status.success(),
        "{}",
        String::from_utf8_lossy(&masked.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_bwrap_full_network_https_and_isolated_block() {
    if std::env::var_os("WEFTON_TEST_BWRAP").is_none() {
        eprintln!("skipping bubblewrap egress proof: set WEFTON_TEST_BWRAP to enable");
        return;
    }
    let script = r#"import urllib.request, urllib.error
try:
    r=urllib.request.urlopen('https://api.openai.com/v1/models', timeout=12)
    print('TLS_REACHED HTTP', r.status)
except urllib.error.HTTPError as e:
    print('TLS_REACHED HTTP', e.code)
except Exception as e:
    print('CONNECT_FAILED', type(e).__name__, str(e))
    raise SystemExit(7)
"#;
    let run = |mode: LinuxNetworkControl| {
        let mut options = guest_base(None).unwrap();
        options.push("--clearenv".into());
        linux_exec::push_controls(&mut options, &[], &mode, &[]).unwrap();
        let mut argv = options;
        argv.extend([
            "--".into(),
            "/usr/bin/python3".into(),
            "-c".into(),
            script.into(),
        ]);
        std::process::Command::new("/usr/bin/bwrap")
            .args(argv)
            .output()
            .unwrap()
    };
    let full = run(LinuxNetworkControl::Full);
    eprintln!(
        "EGRESS_FULL status={} stdout={} stderr={}",
        full.status,
        String::from_utf8_lossy(&full.stdout).trim(),
        String::from_utf8_lossy(&full.stderr).trim()
    );
    assert!(
        full.status.success() && String::from_utf8_lossy(&full.stdout).contains("TLS_REACHED HTTP")
    );
    let isolated = run(LinuxNetworkControl::Isolated);
    eprintln!(
        "EGRESS_ISOLATED status={} stdout={} stderr={}",
        isolated.status,
        String::from_utf8_lossy(&isolated.stdout).trim(),
        String::from_utf8_lossy(&isolated.stderr).trim()
    );
    assert_eq!(isolated.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&isolated.stdout).contains("CONNECT_FAILED"));
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_user_red_entry_hides_project_dir_inside_real_bubblewrap() {
    let required = std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1");
    let probe = std::process::Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    match probe {
        Ok(output) if output.status.success() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !required => {
            eprintln!("SKIP REAL-ISO: bwrap unavailable");
            return;
        }
        result => {
            if !required {
                eprintln!("SKIP REAL-ISO: bwrap namespaces unavailable: {result:?}");
                return;
            }
            panic!("REAL-ISO bubblewrap probe failed: {result:?}");
        }
    }
    let outcome = real_iso_user_red_entry_round_trip();
    eprintln!("{outcome}");
}

#[cfg(target_os = "linux")]
fn real_iso_user_red_entry_round_trip() -> String {
    let base = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("user-red-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let data = base.join("data");
    let project_b = base.join("projB");
    let work = base.join("work");
    for dir in [&data, &project_b, &work] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(project_b.join("notes.txt"), b"fixture").unwrap();
    // Canonicalize once: the scanner canonicalizes the data dir, so the
    // stored entry must use the same spelling when TMPDIR has a symlink.
    let canonical = std::fs::canonicalize(&base).unwrap_or(base.clone());
    let entry = format!("{}/projB/**", canonical.display());
    let cleanup = || {
        let _ = std::fs::remove_dir_all(&base);
    };
    let start_guest = |masks: &[linux_exec::HostMask], script: &str| {
        let mut argv = guest_base(Some(masks)).expect("masks apply to the guest argv");
        argv.extend([
            "--bind".into(),
            work.display().to_string(),
            "/work".into(),
            "--clearenv".into(),
            "--chdir".into(),
            "/work".into(),
            "--".into(),
            "/bin/sh".into(),
            "-c".into(),
            wefton_testkit::guest_script(script),
        ]);
        std::process::Command::new("bwrap")
            .args(&argv)
            .output()
            .unwrap()
    };
    let masks_now = || {
        wefton_isolation_backends::host_inventory::catalogue_masks(
            &[],
            &data,
            std::slice::from_ref(&base.display().to_string()),
        )
        .map(|mut masks| {
            masks.push(linux_exec::HostMask {
                path: canonical.clone(),
                directory: true,
                from: Some(canonical.clone()),
            });
            masks
        })
    };
    let hidden_script = format!(
        "test ! -e /host{base}/projB/notes.txt && test -z \"$(ls -A /host{base}/projB)\"",
        base = canonical.display(),
    );
    let visible_script = format!(
        "test -s /host{base}/projB/notes.txt && test -n \"$(ls -A /host{base}/projB)\"",
        base = canonical.display(),
    );
    let report = (|| -> Result<String, String> {
        std::fs::write(data.join("red-list.txt"), format!("{entry}\n")).unwrap();
        let masks = masks_now().map_err(|error| format!("masks with user entry: {error:?}"))?;
        if !masks
            .iter()
            .any(|mask| mask.path == canonical.join("projB"))
        {
            return Err(format!("user entry must mask projB, masks={masks:?}"));
        }
        let with_entry = masks.len();
        let hidden = sandbox_output(start_guest(&masks_now().unwrap(), &hidden_script));
        if !hidden.status.success() {
            return Err(format!(
                "projB must be invisible with the entry, stderr={}",
                String::from_utf8_lossy(&hidden.stderr)
            ));
        }
        std::fs::write(data.join("red-list.txt"), "# no entries\n").unwrap();
        let masks = masks_now().map_err(|error| format!("masks after remove: {error:?}"))?;
        if masks
            .iter()
            .any(|mask| mask.path == canonical.join("projB"))
        {
            return Err(format!("removed entry must unmask projB, masks={masks:?}"));
        }
        let shown = sandbox_output(start_guest(&masks_now().unwrap(), &visible_script));
        if !shown.status.success() {
            return Err(format!(
                "projB must be visible after remove, stderr={}",
                String::from_utf8_lossy(&shown.stderr)
            ));
        }
        Ok(format!(
            "user entry masked projB ({with_entry} masks with entry, {} after remove)",
            masks.len()
        ))
    })();
    cleanup();
    report.unwrap_or_else(|detail| panic!("{detail}"))
}

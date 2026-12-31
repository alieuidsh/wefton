#![cfg(target_os = "linux")]
#![allow(clippy::result_large_err)]
use crate::common::{Script, spawn_request, tree};

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_isolation_backends::linux_bubblewrap::{BubblewrapBackend, with_launch_inputs};

struct Process {
    spawns: AtomicUsize,
    cancels: AtomicUsize,
    cancel_at: usize,
    command: Mutex<Option<ProcessSpawnRequest>>,
}
#[rustfmt::skip]
impl ProcessPort for Process {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> { unreachable!("the unscoped spawn registers nothing") }
    fn spawn_owned_scoped(&self, command: &ProcessSpawnRequest, work: &WorkIdentity, _: &str) -> SpawnOutcome { self.spawns.fetch_add(1, Ordering::SeqCst); *self.command.lock().unwrap() = Some(command.clone()); let mut tree = tree(); tree.scope = work.scope.clone(); SpawnOutcome::Started(ChildHandle { tree, stdin: Box::new(std::io::sink()), stdout: Box::new(std::io::empty()), stderr: Box::new(std::io::empty()) }) }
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
    harness_admissions(fail, class, reason, cancel_at, Default::default())
}
#[rustfmt::skip]
fn harness_admissions(
    fail: usize, class: PlatformErrorClass, reason: &'static str, cancel_at: usize,
    admissions: LinuxControlAdmissions,
) -> (BubblewrapBackend, Arc<Process>, Arc<Script>) {
    let script = Arc::new(Script {
        calls: Arc::new(AtomicUsize::new(0)),
        drops: Arc::new(AtomicUsize::new(0)),
        budget: Arc::new(AtomicU64::new(10_000)),
        fail,
        class,
        reason,
        retained: Some(Default::default()),
        strict_sign_in: false,
    });
    let process = Arc::new(Process {
        spawns: AtomicUsize::new(0),
        cancels: AtomicUsize::new(0),
        cancel_at,
        command: Default::default(),
    });
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions,
            profiles: script.clone(),
            executables: script.clone(),
            authorization: script.clone(),
            stdio: script.clone(),
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
            .unwrap(),
    )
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
) {
    let BackendLaunchResult::Refused(err) = backend.spawn(request) else {
        panic!("expected refusal")
    };
    assert_eq!(err.class, class);
    assert_eq!(err.reason_code, reason);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}
struct CargoWorkspace {
    work: std::path::PathBuf,
    script: Arc<Script>,
}

impl LinuxAuthorizationPort for CargoWorkspace {
    fn acquire_authorized_values(
        &self,
        request: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
        _: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        self.script.authorize_at(request, self.work.clone())
    }
}

#[test]
fn d39_worker_cargo_toolchain_argv_is_read_only_and_offline() {
    cargo_toolchain_argv(
        "d39_worker_cargo_toolchain_argv_is_read_only_and_offline",
        "worker",
    );
}

/// RU3: a review turn gets the same read-only toolchain view a worker gets.
#[test]
fn ru3_reviewer_cargo_toolchain_argv_is_read_only_and_offline() {
    cargo_toolchain_argv(
        "ru3_reviewer_cargo_toolchain_argv_is_read_only_and_offline",
        "reviewer",
    );
}

fn cargo_toolchain_argv(name: &str, role: &str) {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    let marker = "WEFTON_D39_TOOLCHAIN_FIXTURE";
    let (root, work) = if let Some(root) = std::env::var_os(marker) {
        let root = PathBuf::from(root);
        let work = root.join("work");
        (root, work)
    } else {
        let mut base = std::env::current_exe().expect("test executable path");
        base.pop();
        if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
            base.pop();
            base.pop();
        }
        let root = base.join(format!("wefton-d39-{role}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let work = root.join("work");
        let home = root.join("home");
        let sysroot = home.join(".rustup/toolchains/stable-test");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(sysroot.join("bin")).unwrap();
        std::fs::create_dir_all(sysroot.join("lib/rustlib")).unwrap();
        std::fs::write(
            home.join(".rustup/settings.toml"),
            "default_toolchain = \"stable-test\"",
        )
        .unwrap();
        for tool in ["cargo", "rustc"] {
            let path = sysroot.join("bin").join(tool);
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir(home.join(".cargo")).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("u_n01_linux_exec::{name}"),
                "--nocapture",
            ])
            .env(marker, &root)
            .env("CARGO_HOME", home.join(".cargo"))
            .env("HOME", home)
            .status()
            .unwrap();
        let ran = root.join("verified").is_file();
        std::fs::remove_dir_all(root).unwrap();
        assert!(status.success() && ran);
        return;
    };
    let home = root.join("home");
    let data = root.join("data");
    let credentials = home.join(".cargo/credentials.toml");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(&credentials, b"fixture").unwrap();
    for name in ["config", "credentials.backup"] {
        std::fs::write(home.join(".cargo").join(name), b"fixture").unwrap();
    }
    let registry = home.join(".cargo/registry");
    let index = "index.crates.io-1949cf8c6b5b557f";
    let archive = registry.join("cache").join(index);
    let sparse = registry.join("index").join(index).join(".cache");
    for path in [&archive, &sparse] {
        std::fs::create_dir_all(path).unwrap();
    }
    let config = sparse.parent().unwrap().join("config.json");
    std::fs::write(
        &config,
        r#"{"dl":"https://static.crates.io/crates","api":"https://crates.io"}"#,
    )
    .unwrap();
    // A red-list entry inside a candidate projection still refuses the bind.
    let unsafe_index = "index.crates.io-6f17d22bba15001f";
    let refused_archive = registry.join("cache").join(unsafe_index);
    std::fs::create_dir_all(&refused_archive).unwrap();
    std::fs::create_dir_all(registry.join("index").join(unsafe_index).join(".cache")).unwrap();
    std::fs::write(refused_archive.join("credentials.json"), b"fixture").unwrap();
    std::fs::copy(
        &config,
        registry
            .join("index")
            .join(unsafe_index)
            .join("config.json"),
    )
    .unwrap();
    let workspace = work.to_str().unwrap().to_owned();
    let mut request = spawn_request(vec![workspace.clone()]);
    if role == "reviewer" {
        // The review launch shape: copy and scratch roots, copy approved.
        request.policy.role = "reviewer".into();
        request.policy.work_access = "rw".into();
        request.policy.review_roots = vec![
            workspace.clone(),
            root.join("scratch").to_str().unwrap().into(),
        ];
    }
    request.scope.data_dir_identity = data.to_str().unwrap().into();
    request.work.scope = request.scope.clone();
    request.policy.scope = request.scope.clone();
    request.version.scope = request.scope.clone();
    request.lease.scope = request.scope.clone();
    let plan = move |request: &BackendSpawnRequest| {
        let mut masks = wefton_isolation_backends::host_inventory::catalogue_masks(
            &[home.to_str().unwrap().into()],
            &data,
            std::slice::from_ref(&workspace),
        )?;
        if matches!(request.policy.role.as_str(), "worker" | "engineer") {
            masks.push(wefton_isolation_backends::linux_bubblewrap::HostMask {
                path: data.clone(),
                directory: true,
                from: None,
            });
        }
        for name in ["config", "credentials.toml", "credentials.backup"] {
            assert!(
                masks
                    .iter()
                    .any(|mask| mask.path == home.join(".cargo").join(name))
            );
        }
        masks.retain(|mask| !mask.path.starts_with(home.join(".cargo")));
        for name in [".cargo", ".rustup"] {
            masks.push(wefton_isolation_backends::linux_bubblewrap::HostMask {
                path: home.join(name),
                directory: true,
                from: None,
            });
        }
        Ok(masks)
    };
    let (_, process, script) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let mut controls = admissions(&request);
    controls.mount.as_mut().unwrap().control.clear();
    controls.resource.as_mut().unwrap().control.cgroup.clear();
    controls
        .native_control
        .as_mut()
        .unwrap()
        .control
        .inherited_fds
        .clear();
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: controls,
            profiles: script.clone(),
            executables: script.clone(),
            authorization: Arc::new(CargoWorkspace {
                work,
                script: script.clone(),
            }),
            stdio: script,
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w")
    .with_host_masks(Arc::new(plan));
    assert!(matches!(
        backend.spawn(&request),
        BackendLaunchResult::Started(_)
    ));
    let command = process.command.lock().unwrap();
    let argv = &command.as_ref().unwrap().argv;
    let sysroot = root.join("home/.rustup/toolchains/stable-test");
    assert!(
        argv.windows(3)
            .any(|args| args == ["--ro-bind", sysroot.to_str().unwrap(), "/opt/wefton/rust"])
    );
    assert!(argv.windows(3).any(|args| args
        == [
            "--setenv",
            "PATH",
            "/opt/wefton/codex-path:/opt/wefton/rust/bin:/usr/bin:/bin"
        ]));
    assert!(
        argv.windows(3)
            .any(|args| args == ["--setenv", "CARGO_HOME", "/tmp/wefton-cargo/home"])
    );
    assert!(
        argv.windows(3)
            .any(|args| args == ["--setenv", "CARGO_TARGET_DIR", "/tmp/wefton-cargo/target"])
    );
    assert!(
        argv.windows(3)
            .any(|args| args == ["--setenv", "CARGO_NET_OFFLINE", "true"])
    );
    assert!(
        argv.windows(3)
            .any(|args| args == ["--setenv", "TMPDIR", "/tmp/wefton-cargo"])
    );
    assert!(argv.iter().any(|arg| arg == "--unshare-net"));
    // The scratch folder is on the disk, of this start alone.
    let scratch = argv
        .windows(3)
        .find(|args| args[0] == "--bind" && args[2] == "/tmp/wefton-cargo")
        .expect("the scratch folder is bound");
    assert!(std::path::Path::new(&scratch[1]).starts_with(root.join("data").join("scratch")));
    assert!(
        !argv
            .windows(2)
            .any(|args| args == ["--tmpfs", "/tmp/wefton-cargo"])
    );
    for key in ["CARGO_BUILD_JOBS", "RAYON_NUM_THREADS"] {
        assert!(!argv.windows(3).any(|args| args == ["--setenv", key, "1"]));
    }
    let target_bind = argv.windows(5).find(|args| {
        args[0] == "--bind" && args[2] == "/tmp/wefton-cargo/target" && args[3] == "--sync-fd"
    });
    if role == "worker" {
        let bind = target_bind.expect("worker binds private on-disk Cargo target");
        let target_path = std::path::Path::new(&bind[1]);
        assert!(target_path.starts_with(root.join("data").join("cargo-targets")));
        assert!(target_path.is_dir());
        let fd: u32 = bind[4].parse().expect("sync-fd is numeric");
        assert!(
            command
                .as_ref()
                .unwrap()
                .controls
                .inherited_fds
                .iter()
                .any(|item| item.target == fd && item.purpose == ControlFdPurpose::MountSource)
        );
    } else {
        assert!(target_bind.is_none());
    }
    for source in [&archive, &sparse, &config] {
        let relative = source.strip_prefix(registry.parent().unwrap()).unwrap();
        let target = std::path::Path::new("/tmp/wefton-cargo/home").join(relative);
        assert!(argv.windows(3).any(|args| args
            == [
                "--ro-bind",
                source.to_str().unwrap(),
                target.to_str().unwrap()
            ]));
    }
    for name in [".rustup", ".cargo"] {
        let hidden = format!("/host{}", root.join("home").join(name).display());
        assert!(!argv.iter().any(|arg| arg.starts_with(&hidden)));
    }
    let cargo = registry.parent().unwrap();
    assert!(!argv.windows(3).any(|args| {
        args[0] == "--ro-bind"
            && std::path::Path::new(&args[1]).starts_with(cargo)
            && args[1] != archive.to_str().unwrap()
            && args[1] != sparse.to_str().unwrap()
            && args[1] != config.to_str().unwrap()
    }));
    std::fs::write(root.join("verified"), "").unwrap();
}

#[test]
fn home_tools_argv_worker_brings_guest_places_and_private_bin() {
    home_tools_argv(
        "home_tools_argv_worker_brings_guest_places_and_private_bin",
        "worker",
    );
}

#[test]
fn home_tools_argv_reviewer_matches_worker() {
    home_tools_argv("home_tools_argv_reviewer_matches_worker", "reviewer");
}

/// Home tools mount at the one guest place of wefton with a private bin
/// folder on PATH after the vendor's and the projected toolchain; a reviewer
/// gets exactly what the worker gets.
fn home_tools_argv(name: &str, role: &str) {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    let marker = "WEFTON_HOME_TOOLS_FIXTURE";
    let (root, work) = if let Some(root) = std::env::var_os(marker) {
        let root = PathBuf::from(root);
        let work = root.join("work");
        (root, work)
    } else {
        let mut base = std::env::current_exe().expect("test executable path");
        base.pop();
        if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
            base.pop();
            base.pop();
        }
        let root = base.join(format!("wefton-hometools-{role}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let work = root.join("work");
        let home = root.join("home");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("Cargo.toml"), "").unwrap();
        std::fs::write(work.join("package.json"), "{}").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mytool = home.join(".local/bin/mytool2");
        std::fs::create_dir_all(mytool.parent().unwrap()).unwrap();
        std::fs::write(&mytool, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&mytool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let solo = home.join("solo-tool");
        std::fs::write(&solo, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&solo, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::os::unix::fs::symlink(&solo, home.join("bin/solo")).unwrap();
        let sysroot = home.join(".rustup/toolchains/stable-test");
        std::fs::create_dir_all(sysroot.join("bin")).unwrap();
        std::fs::create_dir_all(sysroot.join("lib/rustlib")).unwrap();
        std::fs::write(
            home.join(".rustup/settings.toml"),
            "default_toolchain = \"stable-test\"",
        )
        .unwrap();
        for tool in ["cargo", "rustc"] {
            let path = sysroot.join("bin").join(tool);
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir(home.join(".cargo")).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("u_n01_linux_exec::{name}"),
                "--nocapture",
            ])
            .env(marker, &root)
            .env("CARGO_HOME", home.join(".cargo"))
            .env("HOME", home)
            .status()
            .unwrap();
        let ran = root.join("verified").is_file();
        // Judged copies are read-only; the write bit first, then the tree.
        wefton_isolation_backends::home_view::remove_copy_tree(&root);
        assert!(!root.exists());
        assert!(status.success() && ran);
        return;
    };
    let home = root.join("home");
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let workspace = work.to_str().unwrap().to_owned();
    let mut request = spawn_request(vec![workspace.clone()]);
    if role == "reviewer" {
        request.policy.role = "reviewer".into();
        request.policy.work_access = "rw".into();
        request.policy.review_roots = vec![
            workspace.clone(),
            root.join("scratch").to_str().unwrap().into(),
        ];
    }
    request.scope.data_dir_identity = data.to_str().unwrap().into();
    request.work.scope = request.scope.clone();
    request.policy.scope = request.scope.clone();
    request.version.scope = request.scope.clone();
    request.lease.scope = request.scope.clone();
    let masked_home = home.clone();
    let plan = move |request: &BackendSpawnRequest| {
        let mut masks = wefton_isolation_backends::host_inventory::catalogue_masks(
            &[masked_home.to_str().unwrap().into()],
            &data,
            std::slice::from_ref(&workspace),
        )?;
        if matches!(request.policy.role.as_str(), "worker" | "engineer") {
            masks.push(wefton_isolation_backends::linux_bubblewrap::HostMask {
                path: data.clone(),
                directory: true,
                from: None,
            });
        }
        Ok(masks)
    };
    let (_, process, script) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let mut controls = admissions(&request);
    controls.mount.as_mut().unwrap().control.clear();
    controls.resource.as_mut().unwrap().control.cgroup.clear();
    controls
        .native_control
        .as_mut()
        .unwrap()
        .control
        .inherited_fds
        .clear();
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: controls,
            profiles: script.clone(),
            executables: script.clone(),
            authorization: Arc::new(CargoWorkspace {
                work,
                script: script.clone(),
            }),
            stdio: script,
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w")
    .with_host_masks(Arc::new(plan));
    assert!(matches!(
        backend.spawn(&request),
        BackendLaunchResult::Started(_)
    ));
    let command = process.command.lock().unwrap();
    let argv = &command.as_ref().unwrap().argv;
    // The row's judged copy mounts read-only at its guest place, never the
    // home folder and never under /host.
    assert!(argv.windows(3).any(|args| {
        args[0] == "--ro-bind"
            && args[1].starts_with(
                root.join("data")
                    .join("home-tools")
                    .join("nvm")
                    .to_str()
                    .unwrap(),
            )
            && args[2] == "/opt/wefton/tools/nvm"
    }));
    assert!(!argv.windows(3).any(|args| {
        args[0] == "--ro-bind"
            && args[1].starts_with(home.join(".nvm").to_str().unwrap())
            && (args[2].starts_with("/host") || args[2].starts_with("/opt/wefton/tools"))
    }));
    // The private bin folder: one entry per program, pointing at the guest
    // places, so the absolute link works.
    assert!(argv.windows(3).any(|args| args
        == [
            "--symlink",
            "/opt/wefton/tools/nvm/.nvm/versions/node/v20.0.0/bin/node",
            "/opt/wefton/tools/bin/node"
        ]));
    for (name, guest) in [
        ("mytool2", "/opt/wefton/tools/localbin/.local/bin/mytool2"),
        ("solo", "/opt/wefton/tools/localbin/bin/solo"),
    ] {
        assert!(
            argv.windows(3).any(|args| args[0] == "--symlink"
                && args[1] == guest
                && args[2] == format!("/opt/wefton/tools/bin/{name}")),
            "{name} points at its copied file: {argv:?}"
        );
    }
    assert!(
        argv.windows(2)
            .any(|args| args == ["--tmpfs", "/opt/wefton/tools/bin"])
    );
    assert!(
        argv.windows(2)
            .any(|args| args == ["--remount-ro", "/opt/wefton/tools/bin"])
    );
    // PATH order: wefton's own, the vendor's, the projected toolchain, then
    // the tools of the home. A tool of the home never hides one of wefton.
    assert!(argv.windows(3).any(|args| args
        == [
            "--setenv",
            "PATH",
            "/opt/wefton/codex-path:/opt/wefton/rust/bin:/opt/wefton/tools/bin:/usr/bin:/bin"
        ]));
    std::fs::write(root.join("verified"), "").unwrap();
}

/// The dispatcher gets no home tools: no mounts, no bin folder, no PATH
/// change. It has no host view.
#[test]
fn home_tools_argv_dispatcher_gets_none() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    let marker = "WEFTON_HOME_TOOLS_DISPATCHER_FIXTURE";
    let (root, work) = if let Some(root) = std::env::var_os(marker) {
        let root = PathBuf::from(root);
        let work = root.join("work");
        (root, work)
    } else {
        let mut base = std::env::current_exe().expect("test executable path");
        base.pop();
        if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
            base.pop();
            base.pop();
        }
        let root = base.join(format!(
            "wefton-hometools-dispatcher-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::write(root.join("work/package.json"), "{}").unwrap();
        let node = home.join(".nvm/versions/node/v20.0.0/bin/node");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "u_n01_linux_exec::home_tools_argv_dispatcher_gets_none",
                "--nocapture",
            ])
            .env(marker, &root)
            .env("HOME", home)
            .status()
            .unwrap();
        let ran = root.join("verified").is_file();
        std::fs::remove_dir_all(root).unwrap();
        assert!(status.success() && ran);
        return;
    };
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let workspace = work.to_str().unwrap().to_owned();
    let mut request = spawn_request(vec![workspace]);
    request.policy.role = "dispatcher".into();
    request.policy.work_access = "ro".into();
    request.scope.data_dir_identity = data.to_str().unwrap().into();
    request.work.scope = request.scope.clone();
    request.policy.scope = request.scope.clone();
    request.version.scope = request.scope.clone();
    request.lease.scope = request.scope.clone();
    let (_, process, script) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let mut controls = admissions(&request);
    controls.mount.as_mut().unwrap().control.clear();
    controls.resource.as_mut().unwrap().control.cgroup.clear();
    controls
        .native_control
        .as_mut()
        .unwrap()
        .control
        .inherited_fds
        .clear();
    // Like production: the dispatcher gets no host masks at all.
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: controls,
            profiles: script.clone(),
            executables: script.clone(),
            authorization: Arc::new(CargoWorkspace {
                work,
                script: script.clone(),
            }),
            stdio: script,
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w");
    assert!(matches!(
        backend.spawn(&request),
        BackendLaunchResult::Started(_)
    ));
    let command = process.command.lock().unwrap();
    let argv = &command.as_ref().unwrap().argv;
    assert!(
        !argv.iter().any(|arg| arg.contains("/opt/wefton/tools")),
        "the dispatcher mounts no tools: {argv:?}"
    );
    let paths: Vec<&String> = argv
        .windows(3)
        .filter(|args| args[0] == "--setenv" && args[1] == "PATH")
        .map(|args| &args[2])
        .collect();
    assert_eq!(paths.len(), 1, "one PATH: {argv:?}");
    assert!(
        !paths[0].contains("/opt/wefton/tools/bin"),
        "no bin folder on PATH: {argv:?}"
    );
    std::fs::write(root.join("verified"), "").unwrap();
}

#[test]
fn failures_at_each_acquisition_and_lease_stop_without_spawn() {
    #[rustfmt::skip]
    let cases = [
        (1, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable"), (1, PlatformErrorClass::InvalidInput, "linux_launch_input_invalid"),
        (2, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable"), (2, PlatformErrorClass::PolicyDenied, "linux_launch_input_denied"),
        (2, PlatformErrorClass::IntegrityFailed, "linux_launch_integrity_failed"),
        (3, PlatformErrorClass::PolicyDenied, "linux_launch_input_denied"),
        (3, PlatformErrorClass::Unconfirmed, "linux_launch_input_unconfirmed"),
        (4, PlatformErrorClass::Conflict, "linux_launch_binding_changed"), (5, PlatformErrorClass::Conflict, "linux_launch_binding_changed"),
        (6, PlatformErrorClass::Conflict, "linux_launch_binding_changed"),
        (7, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable"),
    ];
    for (stage, class, reason) in cases {
        let (backend, process, script) = harness(stage, class.clone(), reason, 0);
        assert_eq!(script.calls.load(Ordering::SeqCst), 0);
        let data = wefton_testkit::TempDir::new("wefton-exec-data");
        let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
        refused(&backend, &process, &request, class, reason);
        assert_eq!(script.calls.load(Ordering::SeqCst), stage);
        assert_eq!(
            script.drops.load(Ordering::SeqCst),
            stage.saturating_sub(1).min(3)
        );
    }
}
#[test]
fn successful_acquisitions_still_refuse_at_assembly_boundary() {
    let (backend, process, script) = harness(
        0,
        PlatformErrorClass::Unsupported,
        "linux_launch_input_unavailable",
        0,
    );
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let request = with_data_dir(spawn_request(vec!["/opaque/root".into()]), data.as_ref());
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::Unsupported,
        "linux_launch_input_unavailable",
    );
    assert_eq!(script.calls.load(Ordering::SeqCst), 7);
    assert_eq!(script.drops.load(Ordering::SeqCst), 3);
    assert_eq!(process.cancels.load(Ordering::SeqCst), 8);
    started_with_controls(&request);
}
#[test]
fn cancellation_at_every_boundary_and_expired_deadlines_refuse() {
    for stage in 1..=8 {
        let (backend, process, script) =
            harness(0, PlatformErrorClass::Unsupported, "unused", stage);
        let data = wefton_testkit::TempDir::new("wefton-exec-data");
        let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
        refused(
            &backend,
            &process,
            &request,
            PlatformErrorClass::Cancelled,
            "linux_launch_cancelled",
        );
        assert_eq!(script.calls.load(Ordering::SeqCst), stage - 1);
    }
    let (backend, process, script) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let mut request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
    request.deadline.remaining_ms = 0;
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::Deadline,
        "linux_launch_deadline",
    );
    assert_eq!(script.calls.load(Ordering::SeqCst), 0);
}
#[test]
fn invalid_request_and_unauthorized_roots_refuse_before_acquisition() {
    let (backend, process, script) = harness(0, PlatformErrorClass::Unsupported, "unused", 0);
    let mut request = spawn_request(vec!["root".into()]);
    request.profile_ref.clear();
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::InvalidInput,
        "linux_launch_input_invalid",
    );
    request.profile_ref = "profile".into();
    request.policy.approved_root_identities.clear();
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::PolicyDenied,
        "linux_launch_input_denied",
    );
    request.policy.approved_root_identities.push("root".into());
    request.version.install_id = "different".into();
    refused(
        &backend,
        &process,
        &request,
        PlatformErrorClass::Conflict,
        "linux_launch_binding_changed",
    );
    assert_eq!(script.calls.load(Ordering::SeqCst), 0);
}
#[test]
#[rustfmt::skip]
fn profile_keys_are_looked_up_as_opaque_values() {
    let check = |request: &BackendSpawnRequest| {
        let (backend, process, _) = harness(0, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable", 0);
        refused(&backend, &process, request, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable");
    };
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let mut request = with_data_dir(spawn_request(vec!["/opaque/root".into()]), data.as_ref());
    request.argv_template_ref = "/opaque/missing".into();
    check(&request);
    request.argv_template_ref = "argv-fixture".into();
    request.profile_ref = "/opaque/missing".into();
    check(&request);
    request.profile_ref = "profile-fixture".into(); request.scope.os = "windows".into();
    request.work.scope = request.scope.clone(); request.version.scope = request.scope.clone(); request.lease.scope = request.scope.clone(); request.policy.scope = request.scope.clone();
    check(&request);
}

#[rustfmt::skip]
fn admissions(r: &BackendSpawnRequest) -> LinuxControlAdmissions {
    fn record<T>(r: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
        LinuxAdmission { binding: LinuxAdmissionBinding { scope: r.scope.clone(), request_id: r.request_id.clone(), attempt_id: r.work.attempt_id.clone(), policy_revision: r.policy.policy_revision, runtime_id: r.runtime_id.clone(), mode: r.mode.clone(), install_id: r.version.install_id.clone() }, admitted: true, control }
    }
    LinuxControlAdmissions {
        mount: Some(record(r, vec![LinuxBind { source_identity: "root".into(), source: "/source".into(), destination: "/dest".into(), access: LinuxMountAccess::ReadOnly }])),
        network: Some(record(r, LinuxNetworkControl::Isolated)),
        resource: Some(record(r, LinuxResourceControl { cgroup: "/cgroup/test".into() })),
        native_control: Some(record(r, LinuxNativeControl { inherited_fds: vec![LinuxControlFd { source: ControlFdRef(u64::MAX), purpose: ControlFdPurpose::BwrapInfo }] })),
    }
}
#[test]
#[rustfmt::skip]
fn control_admissions_fail_closed() {
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
    for mechanism in 0..4 {
        for scenario in 0..10 {
            let mut controls = admissions(&request);
            macro_rules! alter { ($field:ident) => {{
                let entry = controls.$field.as_mut().unwrap();
                match scenario {
                    0 => controls.$field = None,
                    1 => entry.admitted = false,
                    2 => entry.binding.scope.os = "other".into(),
                    3 => entry.binding.request_id = "other".into(),
                    4 => entry.binding.attempt_id = "other".into(),
                    5 => entry.binding.policy_revision += 1,
                    6 => entry.binding.runtime_id = "other".into(),
                    7 => entry.binding.mode = "other".into(),
                    8 => entry.binding.install_id = "other".into(),
                    _ => (),
                }
            }} }
            match mechanism { 0 => alter!(mount), 1 => alter!(network), 2 => alter!(resource), _ => alter!(native_control) }
            let (backend, process, _) = harness_admissions(0, PlatformErrorClass::Unsupported, "unused", 0, controls);
            let BackendLaunchResult::Refused(err) = backend.spawn(&request) else { panic!("expected refusal") };
            assert_eq!(err.class, PlatformErrorClass::Unsupported);
            assert_eq!(err.reason_code, "linux_launch_input_unavailable");
            assert_eq!(err.phase, "linux_authorization");
            assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
            if scenario == 9 { assert!(err.message_key.contains("native-controls")); }
            else { assert!(err.message_key.is_empty()); }
        }
    }
}

#[cfg(target_os = "linux")]
#[rustfmt::skip]
fn started_with_controls(request: &BackendSpawnRequest) {
    use wefton_process::process_group::controls::{register, unregister, fd_number};
    let dir = wefton_testkit::TempDir::new("wefton-native-controls");
    std::fs::write(dir.join("cgroup.procs"), b"").unwrap();
    let fd = register(std::fs::File::open("/dev/null").unwrap().into()).unwrap();
    let number = fd_number(&fd).unwrap();
    let mut controls = admissions(request);
    controls.resource.as_mut().unwrap().control.cgroup = dir.to_path_buf();
    controls.native_control.as_mut().unwrap().control.inherited_fds = vec![LinuxControlFd { source: fd.clone(), purpose: ControlFdPurpose::BwrapInfo }];
    let (backend, process, script) = harness_admissions(0, PlatformErrorClass::Unsupported, "unused", 0, controls);
    assert!(matches!(backend.spawn(request), BackendLaunchResult::Started(_)));
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    let command = process.command.lock().unwrap();
    let command = command.as_ref().unwrap();
    let argv = &command.argv;
    // The seal runs first: every launch takes a new session plus the
    // seccomp filter before any namespacing flag.
    assert_eq!(argv[..2], ["--new-session", "--seccomp"]);
    assert!(argv[3..].starts_with(&wefton_contracts::sandbox_role::sandbox_base(false, None)));
    assert!(!argv.windows(3).any(|w| w == ["--ro-bind", "/", "/host"]), "no host view without a mask planner");
    let tail = argv.windows(3).position(|args| args == ["--bind", "/host", "/work"]).expect("the work bind");
    let block = command.controls.inherited_fds.iter().find(|fd| fd.purpose == ControlFdPurpose::BwrapBlockFd).expect("block gate").target;
    let filter = command.controls.inherited_fds.iter().find(|fd| fd.purpose == ControlFdPurpose::SeccompFilter).expect("seccomp filter").target;
    // The seal lends the admitted filter first, so no second seal rides
    // in the middle of the launch.
    assert_eq!(argv[2], filter.to_string());
    // The fixture data dir holds no launch record: no display marker or folder.
    let mut expected = vec!["--bind".to_owned(), "/host".to_owned(), "/work".to_owned()];
    expected.extend(
        [
            // The memory folder of the turn supervisor.
            "--tmpfs",
            "/run/wefton-turn",
            "--clearenv",
            "--chdir",
            "/work",
            "--setenv",
            "WEFTON_AGENT_PROFILE",
            "worker",
            "--setenv",
            "PYTHONDONTWRITEBYTECODE",
            "1",
            "--setenv",
            "PATH",
            "/opt/wefton/codex-path:/usr/bin:/bin",
            "--ro-bind",
            "/source",
            "/dest",
            "--unshare-net",
            "--info-fd",
            &number.to_string(),
            "--block-fd",
            &block.to_string(),
            "--",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    // Every agent starts below the turn supervisor: the helper with the
    // launcher-made turn arguments, then the agent. In this suite the
    // helper is the test binary itself; the turn folder is the fixed path
    // (no TMPDIR in the authorized environment); the worker budget is the
    // harness scope (6 GiB) in MB; the idle time is the turn standard.
    let helper = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    expected.extend(
        [
            helper.as_str(),
            "--wefton-bwrap-exec",
            "none",
            "--wefton-turn-supervise",
            "--turn-dir",
            "/run/wefton-turn/wefton-turn-browser",
            "--turn-memory-mb",
            "6144",
            "--turn-idle-secs",
            "300",
            "--",
            "/opt/中文/codex",
            "-c",
            "cli_auth_credentials_store=file",
            "app-server",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    assert_eq!(argv[tail..], expected);
    assert_eq!(command.controls.cgroup, Some(CgroupPlacement { path: dir.to_path_buf() }));
    assert_eq!(command.controls.inherited_fds.len(), 3);
    assert_eq!(command.controls.inherited_fds[0], InheritedFd { target: number, source: fd.clone(), purpose: ControlFdPurpose::BwrapInfo });
    assert_eq!(command.controls.inherited_fds[1].purpose, ControlFdPurpose::BwrapBlockFd);
    assert_eq!(script.retained.as_ref().unwrap().lock().unwrap().len(), 1);
    unregister(&fd);
}
#[cfg(not(target_os = "linux"))]
fn started_with_controls(_: &BackendSpawnRequest) {}

#[cfg(target_os = "linux")]
#[test]
#[rustfmt::skip]
fn invalid_native_controls_refuse_before_spawn() {
    use wefton_process::process_group::controls::{register, unregister};
    let dir = std::env::temp_dir().join(format!("wefton-native-invalid-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("cgroup.procs"), b"").unwrap();
    let fd = register(std::fs::File::open("/dev/null").unwrap().into()).unwrap();
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
    for case in 0..5 {
        let mut controls = admissions(&request);
        controls.resource.as_mut().unwrap().control.cgroup = dir.clone();
        let native = &mut controls.native_control.as_mut().unwrap().control.inherited_fds;
        native[0].source = fd.clone();
        match case { 0 => native[0].source = ControlFdRef(u64::MAX), 1 => controls.resource.as_mut().unwrap().control.cgroup = "relative/cgroup".into(), 2 => native[0].purpose = ControlFdPurpose::NamespaceFd, 3 => native.push(LinuxControlFd { source: fd.clone(), purpose: ControlFdPurpose::SeccompFilter }), _ => controls.resource.as_mut().unwrap().control.cgroup = dir.join("missing") }
        let (backend, process, _) = harness_admissions(0, PlatformErrorClass::Unsupported, "unused", 0, controls);
        let BackendLaunchResult::Refused(err) = backend.spawn(&request) else { panic!("expected refusal") };
        assert_eq!(err.class, PlatformErrorClass::Unsupported);
        assert_eq!(err.reason_code, "linux_launch_input_unavailable");
        assert_eq!(err.phase, "linux_authorization");
        assert!(err.message_key.contains("native-controls"));
        assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    }
    unregister(&fd);
    std::fs::remove_file(dir.join("cgroup.procs")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn admitted_native_controls_start() {
    let data = wefton_testkit::TempDir::new("wefton-exec-data");
    let request = with_data_dir(spawn_request(vec!["root".into()]), data.as_ref());
    started_with_controls(&request);
}

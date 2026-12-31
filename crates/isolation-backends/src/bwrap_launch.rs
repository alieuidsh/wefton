use crate::host_red_list::growing_tops;
use std::ffi::OsString;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry as MountPlan};
use wefton_execution_ports::linux_launch_inputs::{LinuxAuthorizedValues, LinuxBind};
use wefton_execution_ports::process::{ControlFdPurpose, ControlFdRef, InheritedFd};

#[path = "bwrap_network_files.rs"]
pub mod network_files;
#[path = "bwrap_scope.rs"]
mod scope;

pub use scope::Scope;
pub use scope::is_own_scope;
pub use scope::user_scope_lacks_memory_or_pids;
pub use scope::{
    CPU_SHARE_DEGRADED, CPU_SHARE_WARNING_EN, CPU_SHARE_WARNING_ZH, RunSlice, ScopeLimits,
    pool_slice_name, set_run_fallback,
};
pub use scope::{CheckUnit, FactsChannel};
pub use scope::{
    PoolSweep, count_pool_slices, is_pool_slice_name, release_removed_pool_slice,
    sweep_orphaned_pool_slices,
};
pub use scope::{launch_unit_oom_kill, launch_unit_result, reset_launch_unit, unit_from_argv};
pub use wefton_process::cgroup_oom::memory_events_oom_killed;
pub use wefton_process::sealed_filter::SealedFilter;

#[cfg(test)]
#[path = "bwrap_controls_tests.rs"]
mod controls_tests;
#[path = "bwrap_login.rs"]
pub mod login;
#[cfg(test)]
#[path = "bwrap_login_tests.rs"]
mod login_tests;
#[cfg(test)]
#[path = "loginrenew_tests.rs"]
mod loginrenew_tests;
#[cfg(test)]
#[path = "bwrap_procleak_tests.rs"]
mod procleak_tests;

pub struct BwrapChild {
    child: wefton_process::reap::Waited,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    exited: std::cell::Cell<bool>,
    /// Set when `try_wait` reaped the root with its group not proven ended.
    left: Option<String>,
    #[cfg(test)]
    fail_next_kill: std::cell::Cell<bool>,
}

impl BwrapChild {
    pub fn stop(&mut self) -> io::Result<()> {
        if self.exited.get() {
            return match &self.left {
                None => Ok(()),
                Some(left) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("bubblewrap cleanup unconfirmed: {left}"),
                )),
            };
        }
        #[cfg(test)]
        if self.fail_next_kill.replace(false) {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(7);
        let unconfirmed = |error: wefton_foundation::core_error::WeftonError| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("bubblewrap cleanup unconfirmed: {}", error.message),
            )
        };
        wefton_process::process_group::register_gated_group(&self.child, deadline)
            .map_err(unconfirmed)?;
        wefton_process::process_group::close_group_graceful(
            &mut self.child,
            deadline,
            Duration::from_millis(200),
        )
        .map_err(unconfirmed)?;
        self.exited.set(true);
        Ok(())
    }

    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        let reaped = wefton_process::reap::try_wait_group(
            &mut self.child,
            wefton_process::reap::GROUP_END_LIMIT,
        )?;
        Ok(reaped.map(|reaped| {
            self.exited.set(true);
            if let Some(left) = reaped.group.unproven() {
                self.left = Some(left);
            }
            reaped.status
        }))
    }

    pub fn id(&self) -> u32 {
        self.child.id_for_words()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.stderr.take()
    }
}

impl Drop for BwrapChild {
    fn drop(&mut self) {
        // What the stop cannot confirm, the child's own drop hands on.
        let _ = self.stop();
    }
}

#[cfg(test)]
fn test_helper() -> io::Result<(crate::test_scratch::Scratch, PathBuf)> {
    let scratch = crate::test_scratch::Scratch::new("wefton-bwrap-test-helper")?;
    let path = scratch.join("helper");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bwrap_test_helper.rs");
    let output = Command::new("rustc")
        .args(["--edition=2024", "-o"])
        .arg(&path)
        .arg(source)
        .env("TMPDIR", scratch.as_ref())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok((scratch, path))
}

/// The guest's read-only view of the host root at `/host`.
///
/// What of the host stands under `/host`: an empty read-only folder with
/// the read-only entries bound into it (the project, what the leader opened)
/// and the covers inside them. Nothing else of the host exists there.
#[derive(Clone, Copy, Debug)]
pub struct HostView<'a> {
    entries: &'a [MountPlan],
    data_root: Option<&'a Path>,
    growing_data: &'a Path,
}

impl<'a> HostView<'a> {
    pub fn new(entries: &'a [MountPlan], root: Option<&'a Path>, growing: &'a Path) -> Self {
        Self {
            entries,
            data_root: root,
            growing_data: growing,
        }
    }
}

pub fn spawn_bwrap(
    launch: &crate::launch_table::Launch,
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    argv: &[OsString],
    limits: ScopeLimits,
    filter: &SealedFilter,
) -> io::Result<BwrapChild> {
    spawn_bwrap_with_network(launch, workspace, host_view, argv, false, limits, filter)
}

/// Launch with an explicit network posture. With `isolated_network`,
/// the guest gets its own empty network namespace (bubblewrap
/// `--unshare-net`, loopback only): no process inside can reach the
/// host or the internet, whatever it does. Without it, the guest
/// shares the host network namespace exactly as the caller does.
pub fn spawn_bwrap_with_network(
    launch: &crate::launch_table::Launch,
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    argv: &[OsString],
    isolated_network: bool,
    limits: ScopeLimits,
    filter: &SealedFilter,
) -> io::Result<BwrapChild> {
    let mut command = Command::new("bwrap");
    command.env_clear().env("PATH", "/usr/bin:/bin");
    spawn_command_network(
        launch,
        command,
        workspace,
        host_view,
        argv,
        &[],
        false,
        isolated_network,
        limits,
        filter,
    )
}

/// Launch with an explicit network posture and extra same-path binds
/// (for example the browser's private socket directory, which must be
/// visible at the same path inside and outside the sandbox).
#[allow(clippy::too_many_arguments)]
pub fn spawn_bwrap_with_binds(
    launch: &crate::launch_table::Launch,
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    argv: &[OsString],
    isolated_network: bool,
    binds: &[LinuxBind],
    limits: ScopeLimits,
    filter: &SealedFilter,
) -> io::Result<BwrapChild> {
    let mut command = Command::new("bwrap");
    command.env_clear().env("PATH", "/usr/bin:/bin");
    spawn_command_network(
        launch,
        command,
        workspace,
        host_view,
        argv,
        binds,
        false,
        isolated_network,
        limits,
        filter,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_command(
    launch: &crate::launch_table::Launch,
    command: Command,
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    argv: &[OsString],
    binds: &[LinuxBind],
    capture: bool,
    filter: &SealedFilter,
) -> io::Result<BwrapChild> {
    spawn_command_network(
        launch,
        command,
        workspace,
        host_view,
        argv,
        binds,
        capture,
        false,
        ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
        filter,
    )
}

#[allow(unsafe_code)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_command_network(
    launch: &crate::launch_table::Launch,
    command: Command,
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    argv: &[OsString],
    binds: &[LinuxBind],
    capture: bool,
    isolated_network: bool,
    limits: ScopeLimits,
    filter: &SealedFilter,
) -> io::Result<BwrapChild> {
    #[cfg(not(test))]
    let helper = crate::self_executable::self_executable()?;
    #[cfg(test)]
    let (_scratch, helper) = test_helper()?;
    let bind_refs: Vec<&LinuxBind> = binds.iter().collect();
    let mut mounts = scoped_mounts_with_network(
        workspace,
        host_view,
        &helper,
        true,
        &bind_refs,
        workspace,
        None,
        isolated_network,
    )?;
    // These launches never share the host's System V or POSIX IPC.
    unshare_ipc(&mut mounts);
    spawn_with_mounts(
        launch, command, mounts, argv, capture, &helper, limits, filter,
    )
}

fn unshare_ipc(mounts: &mut Vec<String>) {
    if !mounts.iter().any(|arg| arg == "--unshare-ipc") {
        mounts.push("--unshare-ipc".into());
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_with_mounts(
    launch: &crate::launch_table::Launch,
    command: Command,
    mounts: Vec<String>,
    argv: &[OsString],
    capture: bool,
    helper: &Path,
    limits: ScopeLimits,
    filter: &SealedFilter,
) -> io::Result<BwrapChild> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let scope = Scope::detect(limits, deadline.saturating_duration_since(Instant::now()))?;
    spawn_with_scope(
        launch, command, mounts, argv, capture, helper, &scope, filter, deadline,
    )
}

#[allow(unsafe_code)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_with_scope(
    launch: &crate::launch_table::Launch,
    command: Command,
    mounts: Vec<String>,
    argv: &[OsString],
    capture: bool,
    helper: &Path,
    scope: &Scope,
    filter: &SealedFilter,
    deadline: Instant,
) -> io::Result<BwrapChild> {
    let options = command
        .get_args()
        .map(OsString::from)
        .chain(mounts.iter().map(OsString::from))
        .collect::<Vec<_>>();
    launch.admit(&options)?;
    let mut command = scope.wrap_command(command);
    let filter_fd = filter.raw_fd();
    command.args(["--new-session", "--seccomp", &filter_fd.to_string()]);
    command.args(mounts);
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    let fd = writer.as_raw_fd();
    if fd < 3 || filter_fd < 3 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    command
        .arg("--")
        .arg(helper)
        .arg("--wefton-bwrap-exec")
        .arg(fd.to_string())
        .arg("--")
        .args(argv);
    if capture {
        command.stdout(Stdio::piped());
    }
    command.stderr(Stdio::piped()).process_group(0);
    // The death signal is set before exec and the parent checked
    // afterwards, composed into this hook's own fd work: a starter killed
    // between fork and the wrapper's death watch leaves nothing behind.
    let parent = wefton_process::die_with_parent::parent_pid();
    unsafe {
        command.pre_exec(move || {
            // The filter rewinds like SealedFilter::arm; the one hook
            // covers it together with the facts channel.
            if libc::lseek(filter_fd, 0, libc::SEEK_SET) < 0 {
                return Err(io::Error::last_os_error());
            }
            for inherited in [fd, filter_fd] {
                if libc::fcntl(inherited, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            // SAFETY: only async-signal-safe calls, between fork and exec.
            wefton_process::die_with_parent::arm_in_child(parent)
        });
    }
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let child = wefton_process::reap::Waited::spawn(&mut command)?;
    drop((writer, filter));
    let mut owned = BwrapChild {
        child,
        stdout: None,
        stderr: None,
        exited: std::cell::Cell::new(false),
        left: None,
        #[cfg(test)]
        fail_next_kill: std::cell::Cell::new(false),
    };
    let mut message = [0; 6];
    let mut length = 0;
    let read = loop {
        if Instant::now() >= deadline {
            break Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        match reader.read(&mut message[length..]) {
            Ok(0) => break Ok(()),
            Ok(count) => length += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => break Err(error),
        }
    };
    let message = &message[..length];
    if read.is_ok() && message == [1] {
        if capture {
            owned.stdout = owned.child.take_stdout();
            owned.stderr = owned.child.take_stderr();
            return Ok(owned);
        }
        if let Some(mut stderr) = owned.child.take_stderr() {
            std::thread::spawn(move || {
                let _ = io::copy(
                    &mut stderr,
                    &mut wefton_foundation::redact::RedactingWriter::new(io::stderr()),
                );
            });
        }
        return Ok(owned);
    }
    let errno = if message.len() == 5 && message[0] == 1 {
        Some(i32::from_ne_bytes(message[1..5].try_into().unwrap()))
    } else {
        None
    };
    owned.stop()?;
    let mut stderr = String::new();
    if let Some(stream) = owned.child.take_stderr() {
        use std::os::fd::AsRawFd;
        if unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } >= 0 {
            let _ = stream.take(8192).read_to_string(&mut stderr);
        }
    }
    if let Some(errno) = errno {
        return Err(io::Error::new(
            io::Error::from_raw_os_error(errno).kind(),
            format!("exec failed: {}", io::Error::from_raw_os_error(errno)),
        ));
    }
    read?;
    Err(io::Error::other(format!(
        "bubblewrap setup failed: {}",
        stderr.trim()
    )))
}

/// The host system folders every sandbox sees, with the same red-list covers.
/// Of `/etc` only [`ETC_ENTRIES`] are there.
pub const SYSTEM_BINDS: [&str; 8] = [
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/etc",
    "/run/systemd/resolve",
];

/// What programs need of `/etc`, each with what it is for. At most one `*`, in
/// the last part. Anything else (keys, host settings, service files) does not
/// exist inside.
const ETC_ENTRIES: [(&str, &str); 53] = [
    ("passwd", "user names"),
    ("group", "group names"),
    ("nsswitch.conf", "name lookup"),
    ("hosts", "name lookup"),
    ("host.conf", "name lookup"),
    ("gai.conf", "address choice"),
    ("resolv.conf", "DNS"),
    ("networks", "name lookup"),
    ("protocols", "name lookup"),
    ("services", "port names"),
    ("ssl/certs", "certificates"),
    ("ssl/cert.pem", "certificates"),
    ("ssl/openssl.cnf", "OpenSSL"),
    ("ca-certificates", "certificates"),
    ("ca-certificates.conf", "certificates"),
    ("pki/ca-trust", "certificates"),
    ("pki/tls/cert.pem", "certificates"),
    ("pki/tls/certs", "certificates"),
    ("pki/tls/openssl.cnf", "OpenSSL"),
    ("crypto-policies", "OpenSSL"),
    ("ld.so.cache", "libraries"),
    ("ld.so.conf", "libraries"),
    ("ld.so.conf.d", "libraries"),
    ("alternatives", "program links"),
    ("localtime", "time zone"),
    ("timezone", "time zone"),
    ("locale.conf", "language"),
    ("locale.alias", "language"),
    ("*-release", "system version"),
    ("debian_version", "system version"),
    ("shells", "shell names"),
    ("mime.types", "file types"),
    ("magic", "file types"),
    ("magic.mime", "file types"),
    ("terminfo", "terminal"),
    ("fonts", "fonts"),
    ("matplotlibrc", "matplotlib"),
    ("xml", "XML catalogues"),
    ("sgml", "XML catalogues"),
    ("texmf", "TeX"),
    ("OpenCL", "graphics cards"),
    ("vulkan", "graphics cards"),
    ("glvnd", "graphics cards"),
    ("ImageMagick*", "ImageMagick"),
    ("java-*", "Java"),
    ("maven/m2.conf", "Maven"),
    ("maven/logging", "Maven"),
    ("dotnet", ".NET"),
    ("python3*", "Python"),
    ("perl", "Perl"),
    ("R/ldpaths", "R"),
    ("R/Renviron", "R"),
    ("R/Makeconf", "R"),
];

/// The host resolver's socket folder. Only a sandbox sharing the host
/// network gets it: a Unix socket reached by path crosses network
/// namespaces, so in an empty one it would still resolve names through the
/// host resolver and carry data out in the queries.
const HOST_RESOLVER_DIR: &str = "/run/systemd/resolve";

/// Every guest folder a check image must contain so the binds of an
/// image-based launch have their mount points. This is the one list: the
/// image builder creates exactly these folders, and every launch builder
/// that mounts over the image binds exactly under them.
///
/// The host-varying entries come from [`SYSTEM_BINDS`] (each entry that a
/// host may carry as a real folder, the resolver excepted: checks never
/// share the host network, so it is never bound over the image). A host
/// without `/lib32` skips that bind, but the image still carries the
/// folder, so a host with it can bind it: the folder costs nothing where
/// it stays empty. The fixed entries name the mount points of the other
/// image-based binds, each with the site that binds it.
pub fn check_image_mount_dirs() -> Vec<String> {
    let mut dirs: Vec<String> = SYSTEM_BINDS
        .iter()
        .filter(|dir| **dir != HOST_RESOLVER_DIR)
        .map(|dir| dir.trim_start_matches('/').to_owned())
        .collect();
    dirs.extend(
        [
            // `--dev /dev` in the check plan.
            "dev",
            // Red-list covers land here (the alternatives bind).
            "etc/alternatives",
            // The guest parent of the approved libc (`IMAGE_FILES`).
            "lib/x86_64-linux-gnu",
            // The toolchain root and its parents (`RustToolchain::GUEST_ROOT`).
            "opt",
            "opt/wefton",
            "opt/wefton/rust",
            // (The cargo target slots lived here; the target bind moved
            // to scratch, so no mount point remains.)
            // `--proc /proc` in the check plan.
            "proc",
            // Wefton's own sandbox mark mounts here; the root is
            // read-only, so the mount point exists in the image.
            "run",
            "run/wefton-sandbox",
            // The scratch parent (`SCRATCH` lives directly below it).
            "tmp",
            // The writable scratch every check gets (`SCRATCH` tmpfs).
            "tmp/wefton-cargo",
            // The disposable copy bind (`/work`).
            "work",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    // Home tool rows mount at the one guest place of wefton, one mount
    // point per row (`home_view::guest_dir_names`, built from the same
    // `TOOL_ROWS` the binds come from): folding them in keeps one list.
    dirs.extend(super::home_view::guest_dir_names());
    dirs.sort_unstable();
    dirs.dedup();
    dirs
}

/// One row of the shared system folders as bwrap flags. [`system_binds`]
/// makes these; the turn, review, trial and check launches all spell them the
/// same way. An action without a source has an empty one.
pub struct SystemBind {
    pub action: &'static str,
    pub source: OsString,
    pub target: PathBuf,
}

impl SystemBind {
    fn new(action: &'static str, source: impl Into<OsString>, target: impl Into<PathBuf>) -> Self {
        Self {
            action,
            source: source.into(),
            target: target.into(),
        }
    }

    pub fn args(self) -> impl Iterator<Item = OsString> {
        let source = (!self.source.is_empty()).then_some(self.source);
        std::iter::once(self.action.into())
            .chain(source)
            .chain([self.target.into_os_string()])
    }
}

/// The one rule for the shared system folders ([`SYSTEM_BINDS`]): probe
/// the host once per folder and emit the bwrap rows. Over an image the
/// guest folders exist, so links resolve to read-only binds of their
/// targets; over a fresh root the links are re-created (usr-merged
/// hosts). Missing folders are skipped. The resolver folder is skipped
/// without a shared host network.
pub fn system_binds(over_image: bool, isolated_network: bool) -> io::Result<Vec<SystemBind>> {
    let mut binds = Vec::new();
    for dir in SYSTEM_BINDS {
        if isolated_network && dir == HOST_RESOLVER_DIR {
            continue;
        }
        if dir == "/etc" {
            etc_binds(&mut binds)?;
            continue;
        }
        let linked = match std::fs::symlink_metadata(dir) {
            Ok(metadata) => metadata.file_type().is_symlink(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        binds.push(if linked && !over_image {
            SystemBind::new("--symlink", std::fs::read_link(dir)?, dir)
        } else if linked {
            SystemBind::new("--ro-bind", std::fs::canonicalize(dir)?, dir)
        } else {
            SystemBind::new("--ro-bind", dir, dir)
        });
    }
    Ok(binds)
}

/// The rows of `/etc`: a fresh folder with the entries of [`ETC_ENTRIES`] this
/// host has. A link stays a link; a file it leads to inside `/etc` comes along.
fn etc_binds(binds: &mut Vec<SystemBind>) -> io::Result<()> {
    let etc = Path::new("/etc");
    let mut found = std::collections::BTreeSet::new();
    for (entry, _) in ETC_ENTRIES {
        let Some((before, after)) = entry.split_once('*') else {
            found.insert(etc.join(entry));
            continue;
        };
        for name in std::fs::read_dir(etc)? {
            let name = name?.file_name();
            let matches = name.to_str().is_some_and(|name| {
                name.len() >= before.len() + after.len()
                    && name.starts_with(before)
                    && name.ends_with(after)
            });
            if matches {
                found.insert(etc.join(name));
            }
        }
    }
    binds.push(SystemBind::new("--tmpfs", "", etc));
    let mut targets = std::collections::BTreeSet::new();
    for path in &found {
        // Absent, or closed to this user and so to the sandbox.
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if !metadata.file_type().is_symlink() {
            binds.push(SystemBind::new("--ro-bind-try", path, path));
            continue;
        }
        binds.push(SystemBind::new(
            "--symlink",
            std::fs::read_link(path)?,
            path,
        ));
        if let Ok(target) = path.canonicalize()
            && target.starts_with(etc)
            && target.is_file()
            && !found.iter().any(|known| target.starts_with(known))
        {
            targets.insert(target);
        }
    }
    binds.extend(
        targets
            .iter()
            .map(|target| SystemBind::new("--ro-bind-try", target, target)),
    );
    binds.push(SystemBind::new("--remount-ro", "", etc));
    Ok(())
}

/// The one rule, spelled onto a command: the turn launch and the
/// reviewed builder share this.
pub(crate) fn append_system_binds(command: &mut Command, isolated_network: bool) -> io::Result<()> {
    for bind in system_binds(false, isolated_network)? {
        command.args(bind.args());
    }
    Ok(())
}

/// Whether every sandbox has the host's `path` at the same place as a system
/// file. `/bin` and `/sbin` are left out: the check image has its own.
pub(crate) fn system_shows(path: &Path) -> bool {
    let Ok(of_etc) = path.strip_prefix("/etc") else {
        return SYSTEM_BINDS
            .iter()
            .filter(|root| !matches!(**root, "/bin" | "/sbin" | HOST_RESOLVER_DIR))
            .any(|root| path.starts_with(root));
    };
    ETC_ENTRIES
        .iter()
        .any(|(entry, _)| !entry.contains('*') && of_etc.starts_with(entry))
}

/// The host paths a sandbox sees as system folders, by their real names.
pub(crate) fn system_paths() -> io::Result<Vec<PathBuf>> {
    Ok(system_binds(true, false)?
        .into_iter()
        .filter(|bind| bind.action.starts_with("--ro-bind"))
        .map(|bind| PathBuf::from(bind.source))
        .collect())
}

/// Watches one bubblewrap `--json-status-fd` stream and remembers whether
/// the sandboxed command ran.
///
/// bubblewrap forks before it builds the sandbox, so the `child-pid`
/// document only proves the setup child exists: a failing mount (for
/// example `Can't mkdir /lib32`) exits the wrapper before the command
/// starts, still after that line. The `exit-code` document is written only
/// when the command itself ran to an exit, so its presence is the proof.
/// This reads the JSON structure, never the wrapper's human stderr.
pub struct SandboxStatusWatch {
    started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    finished: std::sync::Arc<std::sync::atomic::AtomicBool>,
    parent_write: std::sync::Mutex<Option<std::os::fd::RawFd>>,
}

impl Drop for SandboxStatusWatch {
    fn drop(&mut self) {
        self.release_parent();
    }
}

impl SandboxStatusWatch {
    /// Splice `--json-status-fd <fd>` into `argv` before `separator` and
    /// hand back the watch with the write end. Call [`Self::inherit`] on
    /// the built command so the wrapper's child inherits that end, and
    /// [`Self::release_parent`] after the spawn. The read end is consumed
    /// by a detached reader thread that ends when the wrapper exits;
    /// dropping the watch never blocks.
    ///
    /// Only Linux: the reader re-opens its end through `/proc`. The
    /// parent's copy of the write end stays open until `release_parent`
    /// (called after the spawn, whatever it did), so the reader cannot see
    /// an early EOF; the drop closes a copy a failed spawn never released.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    pub fn splice(argv: &mut Vec<std::ffi::OsString>) -> io::Result<Self> {
        let Some(separator) = argv.iter().position(|arg| arg == "--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sandbox status needs a command separator",
            ));
        };
        let mut raw = [0; 2];
        // SAFETY: `pipe` writes exactly two fds on success, read back below.
        if unsafe { libc::pipe(raw.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: just opened by `pipe` above; the scope reserves the low
        // numbers for its own holder fds, so the write end moves to 10+.
        let write = unsafe { libc::fcntl(raw[1], libc::F_DUPFD_CLOEXEC, 10) };
        // SAFETY: `close` on the open pipe ends from this process only.
        unsafe {
            libc::close(raw[0]);
            libc::close(raw[1]);
        }
        if write < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe2` is unavailable here; the read end is re-opened
        // from /proc so the reader owns an independent descriptor.
        let read = std::fs::File::open(format!("/proc/self/fd/{write}")).map(|file| {
            use std::os::fd::{FromRawFd, IntoRawFd};
            unsafe { std::os::fd::OwnedFd::from_raw_fd(file.into_raw_fd()) }
        });
        let read = match read {
            Ok(read) => read,
            Err(error) => {
                // SAFETY: open write end from the dup above.
                unsafe {
                    libc::close(write);
                }
                return Err(error);
            }
        };
        argv.splice(
            separator..separator,
            [
                std::ffi::OsString::from("--json-status-fd"),
                std::ffi::OsString::from(write.to_string()),
            ],
        );
        let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = std::sync::Arc::clone(&started);
        let done = std::sync::Arc::clone(&finished);
        std::thread::Builder::new()
            .name("wefton-sandbox-status".into())
            .spawn(move || {
                use std::io::BufRead;
                let file = std::fs::File::from(read);
                let mut lines = std::io::BufReader::new(file).lines();
                while let Some(Ok(line)) = lines.next() {
                    let is_exit = serde_json::from_str::<serde_json::Value>(&line)
                        .is_ok_and(|value| value.get("exit-code").is_some());
                    if is_exit {
                        seen.store(true, std::sync::atomic::Ordering::SeqCst);
                        break;
                    }
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            })?;
        Ok(Self {
            started,
            finished,
            parent_write: std::sync::Mutex::new(Some(write)),
        })
    }

    /// Close the parent's copy of the status write end. Call after the
    /// spawn, whether it worked or not: the child's copy (if any) stays
    /// open, and the reader then ends at the wrapper's exit.
    #[allow(unsafe_code)]
    pub fn release_parent(&self) {
        let taken = self
            .parent_write
            .lock()
            .map(|mut held| held.take())
            .unwrap_or(None);
        if let Some(fd) = taken {
            // SAFETY: the duped write end from `splice`, owned by this watch.
            unsafe {
                libc::close(fd);
            }
        }
    }

    /// Whether the wrapper reported an `exit-code` document: the command
    /// ran. Without it the wrapper itself failed or never exec'd, however
    /// it exited.
    pub fn command_started(&self) -> bool {
        self.started.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The settled answer to [`Self::command_started`]. The wrapper writes
    /// the `exit-code` document before it exits, so those bytes precede the
    /// reader's EOF: once the reader ends, the flag is final. Waits for
    /// that (a couple of seconds at most) instead of racing the reader.
    pub fn command_proven(&self) -> bool {
        for _ in 0..2000 {
            if self.started.load(std::sync::atomic::Ordering::SeqCst) {
                return true;
            }
            if self.finished.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.started.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Arrange for the built `command`'s child to inherit the status write
    /// end. Composes with the other `pre_exec` hooks on the same command.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    pub fn inherit(&self, command: &mut Command) {
        use std::os::unix::process::CommandExt;
        let write = self
            .parent_write
            .lock()
            .map(|held| (*held).unwrap_or(-1))
            .unwrap_or(-1);
        if write < 0 {
            return;
        }
        // SAFETY: fcntl only clears close-on-exec on the open write end
        // owned by this watch.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(write, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

fn prepare_mounts(
    command: &mut Command,
    workspace: &Path,
    masks: &[MountPlan],
    helper: &Path,
    writable: bool,
    isolated_network: bool,
) -> io::Result<()> {
    command.args(wefton_contracts::sandbox_role::sandbox_base(
        !isolated_network,
        None,
    ));
    append_system_binds(command, isolated_network)?;
    network_files::bind(command)?;
    command
        .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
        .arg(if writable { "--bind" } else { "--ro-bind" })
        .arg(workspace)
        .arg(workspace);
    cover(
        command,
        masks
            .iter()
            .map(|mask| (mask.access.clone(), own_path(mask))),
    )?;
    command.arg("--ro-bind").arg(helper).arg(helper);
    Ok(())
}

/// The host path of a view entry (its target without `/host`).
fn own_path(entry: &MountPlan) -> PathBuf {
    PathBuf::from(entry.target.strip_prefix("/host").unwrap_or(&entry.target))
}

fn valid_growing_data(data: &Path) -> io::Result<PathBuf> {
    let bad = data.as_os_str().is_empty() || !data.is_absolute() || data.parent().is_none();
    let real = data.canonicalize().ok();
    let dir = real.filter(|real| !bad && real.is_dir());
    dir.ok_or_else(|| io::Error::other("reason=growing_data_invalid"))
}

fn checked_entry(entry: &MountPlan) -> io::Result<()> {
    let path = Path::new(&entry.target).strip_prefix("/host");
    let shown = entry.access == MountAccess::ReadOnly;
    if entry.access == MountAccess::ReadWrite
        || shown == entry.source.is_empty()
        || !path.is_ok_and(|path| {
            !path.as_os_str().is_empty()
                && path.components().all(|c| matches!(c, Component::Normal(_)))
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid host view entry",
        ));
    }
    Ok(())
}

/// Cover each target: a folder with an empty one, a file with `/dev/null`.
/// The folders become read-only last, so covers may nest.
fn cover(
    command: &mut Command,
    covers: impl Iterator<Item = (MountAccess, PathBuf)>,
) -> io::Result<()> {
    let mut directories = Vec::new();
    for (access, target) in covers {
        if access == MountAccess::MaskDirectory {
            command.arg("--tmpfs").arg(&target);
            directories.push(target);
        } else {
            command.args(["--ro-bind", "/dev/null"]).arg(target);
        }
    }
    for target in directories {
        command.arg("--remount-ro").arg(target);
    }
    Ok(())
}
/// Cover the sockets a host process has bound below `folder`, at each of the
/// `places` the sandbox has that folder. One that a cover already hides is gone.
fn mask_sockets(
    command: &mut Command,
    masks: &[MountPlan],
    sockets: &[PathBuf],
    folder: &Path,
    places: &[&Path],
    data_root: Option<&Path>,
    covered: &[PathBuf],
) {
    for socket in sockets.iter().filter(|socket| socket.starts_with(folder)) {
        if crate::home_view::nothing_to_cover(socket) {
            continue;
        }
        let masked = masks.iter().any(|mask| socket.starts_with(own_path(mask)))
            || data_root.is_some_and(|root| socket.starts_with(root) && !folder.starts_with(root));
        let Ok(relative) = socket.strip_prefix(folder) else {
            continue;
        };
        if !masked {
            for place in places {
                let target = place.join(relative);
                if covered.iter().any(|top| target.starts_with(top)) {
                    continue;
                }
                command.args(["--ro-bind", "/dev/null"]).arg(target);
            }
        }
    }
}

fn under_dir_cover(masks: &[MountPlan], source: &Path, place: &Path, target: &Path) -> bool {
    masks.iter().any(|mask| {
        let host = own_path(mask);
        let rel = host.strip_prefix(source);
        let below = rel.is_ok_and(|rel| target.starts_with(place.join(rel)));
        mask.access == MountAccess::MaskDirectory && (below || source.starts_with(&host))
    })
}

fn mask_bind_alias(
    command: &mut Command,
    masks: &[MountPlan],
    source: &Path,
    destination: &Path,
    skip_guest_files: &[PathBuf],
) -> io::Result<()> {
    for mask in masks {
        let host_path = own_path(mask);
        let target = if let Ok(suffix) = host_path.strip_prefix(source) {
            destination.join(suffix)
        } else if mask.access == MountAccess::MaskDirectory && source.starts_with(&host_path) {
            destination.to_path_buf()
        } else {
            continue;
        };
        // A declared sign-in file of this runtime stays visible: its
        // cover is skipped, everything else in the state folder is not.
        let guest_shown = mask.access == MountAccess::MaskFile
            && skip_guest_files.iter().any(|skip| skip == &target);
        if !guest_shown {
            cover(command, std::iter::once((mask.access.clone(), target)))?;
        }
    }
    Ok(())
}

/// The bubblewrap mount arguments of one launch. The guest gets a
/// synthetic root with the system directories, the workspace and the
/// given binds. A [`HostView`] adds `/host` with its entries and a private
/// IPC namespace.
pub fn scoped_mounts(
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    helper: &Path,
    writable: bool,
    binds: &[&LinuxBind],
    guest_cwd: &Path,
) -> io::Result<Vec<String>> {
    scoped_mounts_with_network(
        workspace, host_view, helper, writable, binds, guest_cwd, None, false,
    )
}

/// Marks the mask of a project's own settings file. It stops a program from loading the file
/// by itself and guards no secret; on a drive that ignores letter case it holds because the
/// launch checked that the name is spelled as programs open it.
pub const PROJECT_MASK: &str = "project-file";

/// One masked host path for the Windows-drive check: the path as the
/// scan spelled it, and whether it is a project's own settings file
/// (which guards no secret and stays enforceable on a drive).
pub struct DriveMask {
    pub host: String,
    pub settings: bool,
}

/// The first root on a Windows drive met by a red-list mask: the drive
/// resolves names without regard to letter case while a mount covers
/// one dentry spelling, so any case alias of the masked path reaches
/// around it. A mask equal to, above, or below the root is equally
/// unenforceable: the scan emits the folded spelling while the root
/// carries the on-disk casing, so the mask never lands on the root.
/// Both the turn launch ([`drive_mask_refusal`]) and the page tool
/// refuse through this one function; each words its own refusal from
/// the returned meeting root and masked path. `None` when every mask
/// is enforceable.
pub fn drive_red_mask_meeting(
    roots: &[&Path],
    masked: &[DriveMask],
    drives: &[PathBuf],
) -> Option<(PathBuf, String)> {
    if drives.is_empty() {
        return None;
    }
    for root in roots {
        // Resolve exactly like the targeting check: a Linux symlink
        // into a drive compares under the drive, not under its own name.
        let Some(resolved) = crate::wsl::resolved_drive_path(root, drives) else {
            continue;
        };
        let folded_root =
            crate::wsl::fold_drive_text(resolved.to_string_lossy().trim_end_matches('/'), drives)
                .into_owned();
        let folded_root: &str = &folded_root;
        for mask in masked.iter().filter(|mask| !mask.settings) {
            let host = mask.host.trim_end_matches('/');
            if host.is_empty() {
                continue;
            }
            // Resolve exactly like the root side: a mask spelled through
            // a symlink into a drive (an uncanonicalized login mask under
            // a linked home) compares under the drive, not under its own
            // name. A spelling that resolves to no drive keeps the raw
            // fold, exactly as before.
            let resolved = crate::wsl::resolved_drive_path(Path::new(host), drives)
                .map(|real| real.to_string_lossy().trim_end_matches('/').to_owned());
            let folded = match resolved.as_deref() {
                Some(real) => crate::wsl::fold_drive_text(real, drives),
                None => crate::wsl::fold_drive_text(host, drives),
            };
            let folded: &str = &folded;
            // Equal, below, or above (each `starts_with` makes the
            // boundary cut below it safe).
            let below = folded.len() > folded_root.len()
                && folded.starts_with(folded_root)
                && folded[folded_root.len()..].starts_with('/');
            let above = folded_root.len() > folded.len()
                && folded_root.starts_with(folded)
                && folded_root[folded.len()..].starts_with('/');
            if folded == folded_root || below || above {
                return Some((root.to_path_buf(), host.to_owned()));
            }
        }
    }
    None
}

/// Refuse a workspace or bind on a Windows drive that meets a red-list
/// mask, through [`drive_red_mask_meeting`] shared with the page tool.
fn drive_mask_refusal(
    workspace: &Path,
    masks: &[MountPlan],
    binds: &[&LinuxBind],
    drives: &[PathBuf],
) -> Option<io::Error> {
    if drives.is_empty() || masks.is_empty() {
        return None;
    }
    let roots: Vec<&Path> = std::iter::once(workspace)
        .chain(binds.iter().map(|bind| bind.source.as_path()))
        .collect();
    let masked: Vec<DriveMask> = masks
        .iter()
        .filter_map(|mask| {
            mask.target.strip_prefix("/host").map(|host| DriveMask {
                host: host.to_owned(),
                settings: mask.alias.as_deref() == Some(PROJECT_MASK),
            })
        })
        .collect();
    let (root, host) = drive_red_mask_meeting(&roots, &masked, drives)?;
    Some(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "red-listed path '{host}' meets Windows-drive bind '{}': names there ignore letter case but a mount covers one spelling, so the mask cannot hold (reason=red_list_drive_workspace)",
            root.display(),
        ),
    ))
}

/// The mounts of a sandbox. With `isolated_network` (its own empty network
/// namespace) no host socket that reaches a network service is bound: the
/// host resolver's folder is left out.
#[allow(clippy::too_many_arguments)]
pub fn scoped_mounts_with_network(
    workspace: &Path,
    host_view: Option<HostView<'_>>,
    helper: &Path,
    writable: bool,
    binds: &[&LinuxBind],
    guest_cwd: &Path,
    runtime_id: Option<&str>,
    isolated_network: bool,
) -> io::Result<Vec<String>> {
    let entries = host_view.map_or(&[][..], |view| view.entries);
    let data_root = host_view.and_then(|view| view.data_root);
    let growing = host_view.map(|view| valid_growing_data(view.growing_data));
    let growing = growing.transpose()?;
    let growing_tops = growing.as_deref().map(growing_tops).unwrap_or_default();
    let mut covered: Vec<PathBuf> = Vec::new();
    entries.iter().try_for_each(checked_entry)?;
    let (shown, covers): (Vec<&MountPlan>, Vec<&MountPlan>) = entries
        .iter()
        .partition(|entry| entry.access == MountAccess::ReadOnly);
    let folders = covers
        .iter()
        .filter(|mask| mask.access == MountAccess::MaskDirectory)
        .map(|mask| Path::new(&mask.target))
        .collect::<std::collections::BTreeSet<_>>();
    let masks: Vec<MountPlan> = covers
        .iter()
        .filter(|mask| {
            let path = own_path(mask);
            !Path::new(&mask.target)
                .ancestors()
                .skip(1)
                .any(|ancestor| folders.contains(ancestor))
                && !binds
                    .iter()
                    .any(|bind| login::is_bind(bind) && path.starts_with(&bind.destination))
        })
        .map(|mask| (*mask).clone())
        .collect();
    if !masks.is_empty() {
        let drives = crate::wsl::host_windows_drives();
        if let Some(refusal) = drive_mask_refusal(workspace, &masks, binds, &drives) {
            return Err(refusal);
        }
    }
    if let Some(root) = data_root
        && (!root.is_absolute()
            || root == Path::new("/")
            || workspace == root
            || SYSTEM_BINDS.iter().any(|path| {
                root.starts_with(path)
                    || Path::new(path).starts_with(root)
                    || std::fs::canonicalize(path)
                        .is_ok_and(|real| root.starts_with(&real) || real.starts_with(root))
            })
            || binds.iter().any(|bind| root.starts_with(&bind.source))
            || root.canonicalize().ok().as_deref() != Some(root))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // A cover is needed only where the sandbox has the path.
    let system = system_paths()?;
    let own_masks: Vec<MountPlan> = masks
        .iter()
        .filter(|mask| {
            let path = own_path(mask);
            path.starts_with(workspace)
                || workspace.starts_with(&path)
                || system.iter().any(|root| path.starts_with(root))
        })
        .cloned()
        .collect();
    let sockets = crate::home_view::bound_sockets()?;
    let mut command = Command::new("bwrap");
    prepare_mounts(
        &mut command,
        workspace,
        &own_masks,
        helper,
        writable,
        isolated_network,
    )?;
    if let Some(root) = data_root.filter(|root| root.starts_with(workspace)) {
        mask_directory(&mut command, root);
    }
    if host_view.is_some() {
        command.args(["--tmpfs", "/host"]);
        for entry in &shown {
            command
                .arg("--ro-bind")
                .arg(&entry.source)
                .arg(&entry.target);
        }
        let host_covers: Vec<&MountPlan> = masks
            .iter()
            .filter(|mask| {
                shown
                    .iter()
                    .any(|entry| Path::new(&mask.target).starts_with(&entry.target))
                    && !crate::home_view::nothing_to_cover(&own_path(mask))
            })
            .collect();
        cover(
            &mut command,
            host_covers
                .iter()
                .map(|mask| (mask.access.clone(), PathBuf::from(&mask.target))),
        )?;
        for top in &growing_tops {
            let view = Path::new("/host").join(top.strip_prefix("/").unwrap_or(top));
            let met = shown.iter().any(|entry| {
                view.starts_with(&entry.target) || Path::new(&entry.target).starts_with(&view)
            });
            let nested = host_covers.iter().any(|mask| {
                mask.access == MountAccess::MaskDirectory && view.starts_with(&mask.target)
            });
            if met && !nested {
                let mask = (MountAccess::MaskDirectory, view.clone());
                cover(&mut command, std::iter::once(mask))?;
                covered.push(view);
            }
        }
        command.args(["--remount-ro", "/host"]);
    }
    for bind in binds {
        crate::launch_table::admit_bind(&bind.source, &bind.destination)?;
        command
            .arg(match bind.access {
                wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly => {
                    "--ro-bind"
                }
                wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite => {
                    "--bind"
                }
            })
            .arg(&bind.source)
            .arg(&bind.destination);
        if !login::is_bind(bind)
            && !login::is_codex_auth_bind(bind)
            && !data_root.is_some_and(|root| {
                crate::runtime_prepared::verified_prepared_payload_bind(root, bind)
            })
        {
            // The seat's own copies stay readable on
            // every state destination (`/var/lib/wefton-state` for
            // Codex, `/home/agent` for the rest), never only the first.
            let skip = runtime_id
                .filter(|_| {
                    bind.destination.to_str().is_some_and(|destination| {
                        wefton_execution_ports::linux_launch_inputs::GUEST_STATE_DESTINATIONS
                            .contains(&destination)
                    })
                })
                .map(login::declared_state_sign_in_guest_paths)
                .unwrap_or_default()
                .into_iter()
                .map(|relative| bind.destination.join(relative))
                .collect::<Vec<_>>();
            mask_bind_alias(&mut command, &masks, &bind.source, &bind.destination, &skip)?;
        }
        if let Some(sessions) = login::sessions(bind)
            && login::present(&sessions, true, login::uid()).map_err(io::Error::other)?
        {
            command.arg("--tmpfs").arg(sessions);
        }
    }
    // A self-bind over the workspace hides every mount made below it
    // (the browser's project view and its covers): emit it only when it
    // does something — a different guest path, or masks to apply after
    // it. With no masks and no data root it only hides.
    if guest_cwd != workspace || (!binds.is_empty() && (!masks.is_empty() || data_root.is_some())) {
        command
            .arg(if writable { "--bind" } else { "--ro-bind" })
            .arg(workspace)
            .arg(guest_cwd);
        mask_bind_alias(&mut command, &masks, workspace, guest_cwd, &[])?;
        if let Some(relative) = data_root.and_then(|root| root.strip_prefix(workspace).ok()) {
            mask_directory(&mut command, &guest_cwd.join(relative));
        }
    }
    if let Some(data) = growing.as_deref().filter(|_| !growing_tops.is_empty()) {
        let canon = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let mut places: Vec<(PathBuf, &Path)> = Vec::new();
        for b in binds {
            places.push((canon(b.source.as_path()), b.destination.as_path()));
        }
        if data_root.is_none() {
            places.push((canon(workspace), workspace));
            places.extend((guest_cwd != workspace).then_some((canon(workspace), guest_cwd)));
        }
        let outer = |s| data.starts_with(s) || growing_tops.contains(s);
        for (source, place) in places.iter().filter(|(s, _)| outer(s)) {
            for top in &growing_tops {
                if let Ok(rel) = top.strip_prefix(source) {
                    let target = place.join(rel);
                    if !under_dir_cover(&masks, source, place, &target) {
                        mask_directory(&mut command, &target);
                        covered.push(target);
                    }
                }
            }
        }
    }
    if host_view.is_some() {
        // Every name the sandbox has for the workspace.
        let mut places = vec![workspace];
        places.extend((guest_cwd != workspace).then_some(guest_cwd));
        mask_sockets(
            &mut command,
            &masks,
            &sockets,
            workspace,
            &places,
            data_root,
            &covered,
        );
        // Every shown entry has its bound sockets covered at its own place:
        // a socket below a repository outside the workspace never answers
        // through `/host`. What a cover already hides is gone.
        for entry in &shown {
            if entry.source.is_empty() {
                continue;
            }
            let folder = PathBuf::from(&entry.source);
            let place = PathBuf::from(&entry.target);
            mask_sockets(
                &mut command,
                &masks,
                &sockets,
                &folder,
                &[&place],
                data_root,
                &covered,
            );
        }
    }
    command
        .get_args()
        .map(|arg| {
            arg.to_str()
                .map(str::to_owned)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 mount"))
        })
        .collect()
}

fn mask_directory(command: &mut Command, target: &Path) {
    command
        .arg("--tmpfs")
        .arg(target)
        .arg("--remount-ro")
        .arg(target);
}

/// Room of a sandbox's own `/dev/shm`: min(1 GiB, mem/4); `mem` is the
/// same number `MemoryMax` enforces, from the role's space budget.
pub fn shm_size_bytes(memory_bytes: u64) -> u64 {
    (memory_bytes / 4).min(1024 * 1024 * 1024)
}

/// The sandbox's own `/dev/shm`: private tmpfs, mode 1777, sized by [`shm_size_bytes`].
/// Mount before the seal; the nested mount stays writable under read-only `/dev`.
pub fn mount_private_shm(mounts: &mut Vec<String>, memory_bytes: u64) {
    mounts.extend([
        "--size".into(),
        shm_size_bytes(memory_bytes).to_string(),
        "--tmpfs".into(),
        "/dev/shm".into(),
        "--chmod".into(),
        "1777".into(),
        "/dev/shm".into(),
    ]);
}

/// Final step of a verified launch: a read-only root, `/proc` and
/// `/dev`. `/dev/tty` stays the device bubblewrap's `--dev` binds:
/// `--new-session` leaves no controlling terminal, so opening it
/// answers ENXIO, while a terminal program's own pty works.
pub fn seal_outer_mounts(mounts: &mut Vec<String>) {
    for path in ["/proc", "/dev", "/"] {
        mounts.extend(["--remount-ro".into(), path.into()]);
    }
}

pub struct OuterProbe {
    reader: UnixStream,
    writer: ControlFdRef,
    target: u32,
    wrapper: std::fs::Metadata,
    held_tree: Option<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
    rust: Option<super::linux_rust_toolchain::RustToolchain>,
    data_root: Option<PathBuf>,
    worker_cli: Option<(PathBuf, PathBuf)>,
    worker_pid_namespace: std::sync::OnceLock<crate::worker_cli_mount::WorkerPidNamespace>,
    code_index_binds: Vec<(PathBuf, PathBuf)>,
    /// The check ran out of time: that is no verdict about the sandbox.
    timed_out: std::sync::atomic::AtomicBool,
}

const SETTLE_AFTER: Duration = Duration::from_secs(10);
const SETTLE_FOR: Duration = Duration::from_secs(5);

fn verification_budget(remaining: Duration) -> Duration {
    // The sandbox is held until the check passes, so waiting longer starts
    // nothing unverified. A loaded host needs more than a few seconds.
    remaining.min(Duration::from_secs(60))
}

fn setuid_unsupported(mode: u32) -> bool {
    mode & 0o6000 != 0
}

pub fn wrapper_exited(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(") ")
            .is_some_and(|(_, tail)| tail.starts_with("Z ") || tail.starts_with("X ")),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

impl OuterProbe {
    pub fn new(wrapper: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        use wefton_process::process_group::controls::{fd_number, register};
        let wrapper_file = std::fs::symlink_metadata(wrapper)?;
        if setuid_unsupported(wrapper_file.mode()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "bubblewrap_setuid_unsupported",
            ));
        }
        if !wrapper_file.is_file()
            || !wrapper.ancestors().all(|path| {
                std::fs::symlink_metadata(path)
                    .is_ok_and(|entry| entry.uid() == 0 && entry.mode() & 0o6022 == 0)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "untrusted bubblewrap executable",
            ));
        }
        let (reader, writer) = UnixStream::pair()?;
        let target = writer
            .as_raw_fd()
            .try_into()
            .map_err(|_| io::Error::other("invalid bubblewrap status descriptor"))?;
        let writer = register(writer.into())?;
        debug_assert_eq!(fd_number(&writer), Some(target));
        Ok(Self {
            reader,
            writer,
            target,
            wrapper: wrapper_file,
            held_tree: None,
            rust: None,
            data_root: None,
            worker_cli: None,
            worker_pid_namespace: std::sync::OnceLock::new(),
            timed_out: std::sync::atomic::AtomicBool::new(false),
            code_index_binds: Vec::new(),
        })
    }

    pub fn control(&self) -> InheritedFd {
        InheritedFd {
            target: self.target,
            source: self.writer.clone(),
            purpose: ControlFdPurpose::BwrapInfo,
        }
    }

    pub fn with_rust(mut self, rust: Option<super::linux_rust_toolchain::RustToolchain>) -> Self {
        self.rust = rust;
        self
    }

    pub fn with_data_root(mut self, data_root: Option<PathBuf>) -> Self {
        self.data_root = data_root;
        self
    }

    pub fn with_worker_cli(
        mut self,
        worker_cli: Option<&crate::worker_cli_mount::WorkerCliMount>,
    ) -> Self {
        self.worker_cli = worker_cli.map(|cli| {
            (
                cli.socket.clone(),
                crate::worker_cli_mount::running_executable(),
            )
        });
        self
    }

    pub fn with_code_index_mount(
        mut self,
        mount: Option<&crate::code_index_mount::CodeIndexMount>,
    ) -> Self {
        self.code_index_binds = mount.map_or_else(Vec::new, |m| m.ro_binds());
        self
    }

    pub fn bind_tree(
        &mut self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) {
        self.held_tree = Some(tree.clone());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn verify(
        &self,
        wrapper_pid: u32,
        authorized: &LinuxAuthorizedValues,
        writable: bool,
        host_view: bool,
        isolated_network: bool,
        budget: Duration,
        resource: Option<&wefton_execution_ports::linux_launch_inputs::LinuxResourceMount>,
    ) -> bool {
        use std::os::unix::fs::MetadataExt;
        let budget = verification_budget(budget);
        let started = std::time::Instant::now();
        wefton_process::process_group::controls::unregister(&self.writer);
        if self.reader.set_nonblocking(true).is_err() {
            return false;
        }
        let mut buffer = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            if started.elapsed() >= budget {
                return self.out_of_time();
            }
            if buffer.len() >= 4096 {
                return false;
            }
            match (&self.reader).read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if wrapper_exited(wrapper_pid) {
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return false,
            }
        }
        let Ok(status) = serde_json::from_slice::<serde_json::Value>(&buffer) else {
            return false;
        };
        let Some(pid) = status["child-pid"].as_u64().filter(|pid| *pid > 1) else {
            return false;
        };
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let worker_pid_namespace = if self.worker_cli.is_some() {
            let Some(namespace) = status["pid-namespace"].as_u64().and_then(|inode| {
                crate::worker_cli_mount::WorkerPidNamespace::pin(&proc.join("ns/pid"), inode)
            }) else {
                return false;
            };
            Some(namespace)
        } else {
            None
        };
        let parent = std::fs::File::open(proc.join("status"))
            .and_then(|file| {
                let mut status = String::new();
                file.take(64 * 1024).read_to_string(&mut status)?;
                Ok(status)
            })
            .ok()
            .and_then(|value| {
                value
                    .lines()
                    .find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u32>().ok())
            });
        // The info pipe names Bubblewrap's blocked child. With a holder,
        // verify the extra parent edge before checking the same pinned
        // Bubblewrap executable, namespaces and mounts as a direct launch.
        let Some(wrapper_pid) = parent.filter(|pid| {
            *pid == wrapper_pid
                || self.held_tree.as_ref().is_some_and(|tree| {
                    tree.root_pid == wrapper_pid
                        && wefton_process::tree_supervision::scope_holder_child(tree, *pid)
                })
        }) else {
            return false;
        };
        let wrapper = std::fs::metadata(format!("/proc/{wrapper_pid}/exe"));
        if !wrapper
            .is_ok_and(|file| file.dev() == self.wrapper.dev() && file.ino() == self.wrapper.ino())
            || !["mnt", "pid", "ipc"]
                .into_iter()
                .all(|name| separate_ns(&proc, &status, name))
            || (isolated_network && !separate_ns(&proc, &status, "net"))
        {
            return false;
        }
        // Mounts that have stopped changing and still do not match are a
        // verdict; running out of time while they still change is not.
        let mut table = (String::new(), std::time::Instant::now());
        while started.elapsed() < budget {
            if mounted_scope(
                &proc,
                authorized,
                writable,
                host_view,
                resource,
                self.rust.as_ref(),
                self.data_root.as_deref(),
                self.worker_cli.as_ref(),
                &self.code_index_binds,
            ) {
                return worker_pid_namespace
                    .is_none_or(|namespace| self.worker_pid_namespace.set(namespace).is_ok());
            }
            if wrapper_exited(wrapper_pid) {
                return false;
            }
            if let Ok(now) = std::fs::read_to_string(proc.join("mountinfo")) {
                if now != table.0 {
                    table = (now, std::time::Instant::now());
                } else if started.elapsed() >= SETTLE_AFTER && table.1.elapsed() >= SETTLE_FOR {
                    return false;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.out_of_time()
    }

    pub fn timed_out(&self) -> bool {
        self.timed_out.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn out_of_time(&self) -> bool {
        self.timed_out
            .store(true, std::sync::atomic::Ordering::Relaxed);
        false
    }

    pub fn bind_worker_cli(
        &mut self,
        cli: &crate::worker_cli_mount::WorkerCliMount,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> bool {
        self.worker_cli
            .as_ref()
            .is_some_and(|(socket, _)| socket == &cli.socket)
            && self
                .worker_pid_namespace
                .take()
                .is_some_and(|namespace| (cli.bind_tree)(tree, namespace))
    }
}

impl Drop for OuterProbe {
    fn drop(&mut self) {
        wefton_process::process_group::controls::unregister(&self.writer);
    }
}

fn separate_ns(proc: &Path, status: &serde_json::Value, name: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let relative = Path::new("ns").join(name);
    let Ok(host) = std::fs::metadata(Path::new("/proc/self").join(&relative)) else {
        return false;
    };
    std::fs::metadata(proc.join(relative)).is_ok_and(|guest| {
        guest.ino() != host.ino()
            && status[format!("{name}-namespace")].as_u64() == Some(guest.ino())
    })
}

fn mountinfo_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012")
}

#[allow(clippy::too_many_arguments)]
fn mounted_scope(
    proc: &Path,
    authorized: &LinuxAuthorizedValues,
    writable: bool,
    host_view: bool,
    resource: Option<&wefton_execution_ports::linux_launch_inputs::LinuxResourceMount>,
    rust: Option<&super::linux_rust_toolchain::RustToolchain>,
    data_root: Option<&Path>,
    worker_cli: Option<&(PathBuf, PathBuf)>,
    code_index_binds: &[(PathBuf, PathBuf)],
) -> bool {
    use super::linux_rust_toolchain::{CARGO_TARGET, SCRATCH};
    use std::os::unix::fs::MetadataExt;
    use wefton_execution_ports::linux_launch_inputs::LinuxMountAccess;
    let Ok(info) = std::fs::read_to_string(proc.join("mountinfo")) else {
        return false;
    };
    let mount = |target: &str| {
        info.lines()
            .filter_map(|line| {
                let (fields, filesystem) = line.split_once(" - ")?;
                let mut fields = fields.split_ascii_whitespace();
                if fields.nth(4)? != target {
                    return None;
                }
                let mode = fields.next()?.split(',').next()?;
                Some((mode, filesystem.split_ascii_whitespace().next()?))
            })
            .next_back()
    };
    let bound = |source: &Path, target: &Path, write: bool| {
        let Some(target) = target.to_str() else {
            return false;
        };
        mount(&mountinfo_path(Path::new(target)))
            .is_some_and(|(mode, _)| mode == if write { "rw" } else { "ro" })
            && std::fs::metadata(source).is_ok_and(|host| {
                std::fs::metadata(proc.join("root").join(target.trim_start_matches('/')))
                    .is_ok_and(|guest| guest.dev() == host.dev() && guest.ino() == host.ino())
            })
    };
    let work_alias = mountinfo_path(&authorized.host_cwd);
    let cargo_target = rust.and_then(|toolchain| toolchain.target());
    let target_verified = cargo_target.is_some_and(|target| {
        data_root.is_some_and(|data| {
            mount(CARGO_TARGET)
                .is_some_and(|(mode, filesystem)| mode == "rw" && filesystem != "tmpfs")
                && target.matches(
                    data,
                    &authorized.host_cwd,
                    &proc.join("root").join(CARGO_TARGET.trim_start_matches('/')),
                )
        })
    });
    // The scratch folder is this start's own, mounted once, and nothing else.
    let scratch_ok = rust
        .and_then(|toolchain| toolchain.scratch_source())
        .is_some_and(|source| {
            let mut at = info.lines().filter_map(|line| {
                let mut fields = line.split_ascii_whitespace();
                (fields.nth(4)? == SCRATCH).then(|| fields.next())?
            });
            let only = at.next().is_some_and(|options| {
                ["nosuid", "nodev"]
                    .iter()
                    .all(|wanted| options.split(',').any(|option| option == *wanted))
            }) && at.next().is_none();
            only && bound(source, Path::new(SCRATCH), true)
        });
    // Mountinfo escapes separators in path fields (space, tab, newline,
    // backslash), so every authorized path below is escaped the same way
    // before comparing; a raw comparison rejects worktrees with spaces.
    let writable_mounts_ok = info.lines().all(|line| {
        let mut fields = line.split_ascii_whitespace();
        let Some(target) = fields.nth(4) else {
            return false;
        };
        let Some(options) = fields.next() else {
            return false;
        };
        options.split(',').next() == Some("ro")
            || matches!(
                target,
                "/tmp"
                    | "/dev/null"
                    | "/dev/zero"
                    | "/dev/full"
                    | "/dev/random"
                    | "/dev/urandom"
                    // Bubblewrap's own `--dev` bind, never the seal's:
                    // without this arm no sandbox verifies.
                    | "/dev/tty"
                    | "/dev/pts"
            )
            || (wefton_execution_ports::linux_launch_inputs::GUEST_STATE_DESTINATIONS
                .contains(&target)
                && authorized.mounts.iter().any(|bind| {
                    bind.source == Path::new(&authorized.state_identity)
                        && matches!(bind.access, LinuxMountAccess::ReadWrite)
                        && mountinfo_path(&bind.destination) == target
                }))
            // The turn folder is memory; a folder of the host there is refused.
            || (target == TURN_ROOT && mount(target) == Some(("rw", "tmpfs")))
            // The sandbox's own shared memory is a private tmpfs too.
            || (target == "/dev/shm" && mount(target) == Some(("rw", "tmpfs")))
            || (target == SCRATCH && scratch_ok)
            || (target == CARGO_TARGET && target_verified)
            || authorized.mounts.iter().any(|bind| {
                login::is_bind(bind)
                    && (mountinfo_path(&bind.destination) == target
                        || login::sessions(bind).is_some_and(|sessions| {
                            mountinfo_path(&sessions) == target
                                && mount(target) == Some(("rw", "tmpfs"))
                        }))
            })
            || (writable
                && (mountinfo_path(&authorized.runtime_cwd) == target || target == work_alias))
            || (writable
                && !wefton_foundation::data_folder::in_data_folder(&authorized.host_cwd)
                && [&authorized.runtime_cwd, &authorized.host_cwd]
                    .iter()
                    .any(|work| mountinfo_path(&work.join(".git")) == target))
    });
    // Nothing under /host holds wefton's data folder or lies in it.
    let data_absent = data_root.is_none_or(|root| {
        let Ok(relative) = root.strip_prefix("/") else {
            return false;
        };
        let data = mountinfo_path(&Path::new("/host").join(relative));
        info.lines()
            .filter_map(|line| line.split_ascii_whitespace().nth(4))
            .filter(|target| Path::new(target).starts_with("/host") && *target != "/host")
            .all(|target| {
                !Path::new(target).starts_with(&data) && !Path::new(&data).starts_with(target)
            })
    });
    mount("/") == Some(("ro", "tmpfs"))
        && mount("/proc") == Some(("ro", "proc"))
        && mount("/dev") == Some(("ro", "tmpfs"))
        && mount("/tmp").is_some_and(|(mode, _)| mode == "rw")
        && data_absent
        && writable_mounts_ok
        && (cargo_target.is_none() || target_verified)
        && data_root.is_none_or(|root| {
            let masked = |path: &Path| mount(&mountinfo_path(path)) == Some(("ro", "tmpfs"));
            root.strip_prefix(&authorized.host_cwd)
                .ok()
                .is_none_or(|relative| {
                    masked(root) && masked(&authorized.runtime_cwd.join(relative))
                })
        })
        && rust.is_none_or(|toolchain| {
            scratch_ok
                && toolchain
                    .binds()
                    .all(|(source, target)| bound(source, target, false))
        })
        && resource.is_none_or(|resource| {
            use wefton_execution_ports::resource_grant::{BROKER_CLI, BROKER_SOCKET};
            super::resource_mount::verified_source(resource)
                && bound(
                    &resource.binding.pinned_socket,
                    Path::new(BROKER_SOCKET),
                    false,
                )
                && bound(&resource.cli, Path::new(BROKER_CLI), false)
        })
        && worker_cli.is_none_or(|(socket, executable)| {
            use crate::worker_cli_mount::{CLI, SOCKET};
            bound(socket, Path::new(SOCKET), false) && bound(executable, Path::new(CLI), false)
        })
        && (code_index_binds.is_empty()
            || (mount(super::code_index_mount::INDEX_MOUNT_DIR) == Some(("ro", "tmpfs"))
                && code_index_binds
                    .iter()
                    .all(|(source, target)| bound(source, target, false))))
        && bound(&authorized.host_cwd, &authorized.runtime_cwd, writable)
        && authorized.mounts.iter().all(|bind| {
            bound(
                &bind.source,
                &bind.destination,
                matches!(bind.access, LinuxMountAccess::ReadWrite),
            ) && login::sessions(bind).is_none_or(|sessions| {
                login::present(&sessions, true, login::uid()).is_ok_and(|present| {
                    !present || mount(&mountinfo_path(&sessions)) == Some(("rw", "tmpfs"))
                })
            })
        })
        && if host_view {
            mount("/host") == Some(("ro", "tmpfs"))
        } else {
            mount("/host").is_none()
        }
}

pub fn spawn_bwrap_scoped(
    launch: &crate::launch_table::Launch,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    command: &wefton_execution_ports::process::ProcessSpawnRequest,
    mounts: &[String],
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    work_ref: &str,
    limits: ScopeLimits,
) -> wefton_execution_ports::process::SpawnOutcome {
    use wefton_execution_ports::process::SpawnOutcome;
    let filter = match SealedFilter::create() {
        Ok(filter) => filter,
        Err(_) => {
            return SpawnOutcome::Refused(owned_controls::refusal("sandbox_seccomp_unavailable"));
        }
    };
    match PreparedBwrap::new(launch, command.clone(), mounts, limits, 0, &filter) {
        Ok(prepared) => process.spawn_owned_scoped(prepared.request(), work, work_ref),
        Err(error) => SpawnOutcome::Refused(error),
    }
}

#[path = "bwrap_owned_controls.rs"]
mod owned_controls;
pub use owned_controls::{InheritedFilter, PreparedBwrap};

/// The turn's browser worker belongs to the TURN, not to one CLI call.
/// Every Linux path that starts an agent (turn, resume, tier 2) starts it
/// below the turn supervisor, and hands the supervisor its turn folder,
/// worker memory budget and worker idle time as launcher-made ARGUMENTS
/// of the helper, never as environment variables: the agent's children
/// can see and set their own environment, so anything the caller chooses
/// (like the old `WEFTON_TURN_DIR`) would redirect the browser door.
///
/// The helper form is
/// `--wefton-bwrap-exec <fd|none> [--wefton-turn-supervise --turn-dir <dir> --turn-memory-mb <n> --turn-idle-secs <n>] -- <agent...>`
/// where `none` (tier 2 and the main path) means no start pipe: the
/// supervisor reports an agent it cannot start as exit 127, which the
/// launcher sees on the tree. The numeric form keeps the start pipe for
/// the scoped spawns that read it. The supervisor re-entry takes the
/// same turn arguments: `--wefton-turn-supervise [turn args] -- <agent>`.
///
/// Inside the sandbox the browser door has ONE fixed path:
/// `<sandbox tmp>/wefton-turn-browser/door.sock`. The launcher's
/// `--turn-dir` names exactly that path. The supervisor publishes the
/// door path in the turn's environment for the agent (its TURN_DOOR_ENV),
/// so an agent that changes
/// its own `TMPDIR` still finds the door; the value is launcher-made
/// (it comes from the helper's argv, never from the caller), and the
/// client still checks the door itself (socket, owner, private folder,
/// supervisor peer) before it asks.
/// The supervisor re-entry flag, which doubles as the helper flag that
/// turns the supervisor on for this turn.
pub const SUPERVISOR_FLAG: &str = "--wefton-turn-supervise";
/// The launcher-made turn folder argument of the helper.
pub const TURN_DIR_ARG: &str = "--turn-dir";
/// The launcher-made worker memory budget (MB) argument of the helper.
pub const TURN_MEMORY_ARG: &str = "--turn-memory-mb";
/// The launcher-made worker idle time (seconds) argument of the helper.
pub const TURN_IDLE_ARG: &str = "--turn-idle-secs";
/// No start pipe: the helper reports nothing and execs at once.
pub const HELPER_NO_PIPE: &str = "none";
/// The fixed name of the turn folder inside the sandbox's tmp.
pub const TURN_DIR_NAME: &str = "wefton-turn-browser";
/// The memory folder of the turn folder inside a sandbox; it ends with it.
pub const TURN_ROOT: &str = "/run/wefton-turn";
/// The fixed name of the door socket inside the turn folder.
pub const TURN_DOOR_NAME: &str = "door.sock";
/// The lock the turn's supervisor holds for its whole life: an exclusive
/// `flock` on this file inside the turn folder. A second supervisor that
/// finds it held leaves the live turn alone; a reaper or sweep that finds
/// it free knows no supervisor owns the turn anymore.
pub const TURN_LOCK_NAME: &str = "supervisor.lock";
/// The pinned worker record inside the turn folder: one line
/// `<pid> <start-ticks>`. Written by the supervisor when the worker
/// starts; a stale pin never names a process, because the start tick
/// pins the number (see [`turn_pin_alive`]).
pub const TURN_WORKER_PIN_NAME: &str = "worker.pin";
/// The flag that re-enters this executable as a turn reaper: it watches
/// one supervisor and reclaims the turn folder promptly when that
/// supervisor is killed. Takes `--turn-dir <dir> --sup-pid <pid>`.
pub const REAPER_FLAG: &str = "--wefton-turn-reap";
/// The standard worker idle time a launcher passes when its scope names
/// none (the engine worker ends itself after this long without a
/// command; mirrors the worker's own default).
pub const TURN_IDLE_SECS: u64 = 300;
/// The standard worker memory budget (MB) a launcher without a scope
/// passes (the engine worker ends itself above this; mirrors the
/// worker's own default, which always wins downwards).
pub const TURN_MEMORY_MB: u64 = 1024;
/// A turn folder younger than this is never swept: its supervisor may
/// still be starting (between creating the folder and taking the lock).
/// Older than this, a dead turn is swept promptly by the next round —
/// the reaper and the next start handle the fast path, this is the
/// backstop for strays, never a day away.
pub const TURN_SWEEP_GRACE_SECS: u64 = 60;

/// The launcher-made turn configuration: folder, worker memory budget
/// in MB, worker idle time in seconds. Built by the launcher, carried
/// on the helper's argv, never in the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOpts {
    pub dir: String,
    pub memory_mb: u64,
    pub idle_secs: u64,
}

impl TurnOpts {
    pub fn new(dir: String, memory_mb: u64, idle_secs: u64) -> Self {
        TurnOpts {
            dir,
            memory_mb,
            idle_secs,
        }
    }

    /// The standard budget for a launcher whose scope names none.
    pub fn standard(dir: String) -> Self {
        TurnOpts::new(dir, TURN_MEMORY_MB, TURN_IDLE_SECS)
    }

    /// The turn block as helper argv words, in fixed order: the flag
    /// that turns the supervisor on, then the three values.
    pub fn argv(&self) -> Vec<String> {
        let mut words = vec![SUPERVISOR_FLAG.into()];
        words.extend(self.values_argv());
        words
    }

    /// The three turn values as supervisor argv words, in fixed order
    /// (the supervisor's own flag is already argv[1], so it is not
    /// repeated here).
    pub fn values_argv(&self) -> Vec<String> {
        vec![
            TURN_DIR_ARG.into(),
            self.dir.clone(),
            TURN_MEMORY_ARG.into(),
            self.memory_mb.to_string(),
            TURN_IDLE_ARG.into(),
            self.idle_secs.to_string(),
        ]
    }
}

/// The guest command that starts one agent below the turn supervisor:
/// the helper with the launcher-made turn arguments, then the agent.
/// Used by every Linux agent path (turn, resume, tier 2) and by the
/// turn tests, so production and tests start the turn the same way.
pub fn supervised_guest_argv(
    helper: &Path,
    fd: &str,
    turn: &TurnOpts,
    agent: &[String],
) -> Vec<String> {
    let mut argv = vec![
        helper.to_string_lossy().into_owned(),
        "--wefton-bwrap-exec".into(),
        fd.into(),
    ];
    argv.extend(turn.argv());
    argv.push("--".into());
    argv.extend(agent.iter().cloned());
    argv
}

/// Parse the turn block between the helper's fd and its `--`: the words
/// [`TurnOpts::argv`] builds. Anything else is malformed and the helper
/// refuses it, so a launcher bug surfaces loudly instead of starting an
/// unsupervised agent.
pub fn parse_turn_args(words: &[OsString]) -> Result<Option<TurnOpts>, &'static str> {
    if words.is_empty() {
        return Ok(None);
    }
    let mut supervise = false;
    let mut dir: Option<String> = None;
    let mut memory_mb: Option<u64> = None;
    let mut idle_secs: Option<u64> = None;
    let mut index = 0;
    while index < words.len() {
        let word = words[index].to_str().ok_or("turn block is not text")?;
        match word {
            SUPERVISOR_FLAG => supervise = true,
            TURN_DIR_ARG | TURN_MEMORY_ARG | TURN_IDLE_ARG => {
                index += 1;
                let value = words
                    .get(index)
                    .and_then(|arg| arg.to_str())
                    .ok_or("turn argument misses its value")?;
                if value.is_empty() {
                    return Err("turn argument value is empty");
                }
                match word {
                    TURN_DIR_ARG => dir = Some(value.to_owned()),
                    TURN_MEMORY_ARG => {
                        memory_mb = Some(
                            value
                                .parse::<u64>()
                                .map_err(|_| "turn memory is not a number")?,
                        )
                    }
                    _ => {
                        idle_secs = Some(
                            value
                                .parse::<u64>()
                                .map_err(|_| "turn idle time is not a number")?,
                        )
                    }
                }
            }
            _ => return Err("unknown word in the turn block"),
        }
        index += 1;
    }
    if !supervise {
        return Err("turn block without the supervisor flag");
    }
    Ok(Some(TurnOpts::new(
        dir.unwrap_or_default(),
        memory_mb.unwrap_or_default(),
        idle_secs.unwrap_or_default(),
    )))
}

/// Start tick of one process from `/proc`, to tell a recorded number
/// apart from a later process that reused it. `None` when unreadable;
/// 0 and 1 never name a turn process.
fn proc_start_ticks(pid: u32) -> Option<u64> {
    if pid <= 1 {
        return None;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let tail = stat.rsplit_once(") ")?.1;
    tail.split_whitespace().nth(19)?.parse().ok()
}

/// True when the pinned process lives: its number is above 1, its start
/// tick still matches, and it is not a zombie that already exited. A
/// stale pin (reused number, rebooted machine) never counts as alive.
pub fn turn_pin_alive(pin: (u32, u64)) -> bool {
    let (pid, start) = pin;
    if pid <= 1 {
        return false;
    }
    proc_start_ticks(pid) == Some(start) && !wrapper_exited(pid)
}

/// Read one `<pid> <start-ticks>` pin file. `None` when missing, broken,
/// or naming 0 or 1: a broken pin sweeps like no pin, it never kills.
pub fn read_turn_pin(path: &Path) -> Option<(u32, u64)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut words = text.split_whitespace();
    let pid: u32 = words.next()?.parse().ok()?;
    let start: u64 = words.next()?.parse().ok()?;
    if pid <= 1 {
        return None;
    }
    Some((pid, start))
}

/// Write one pin file. Errors are returned; the callers that keep the
/// turn running ignore them (a missing pin only delays a reclaim).
pub fn write_turn_pin(path: &Path, pin: (u32, u64)) -> std::io::Result<()> {
    std::fs::write(path, format!("{} {}\n", pin.0, pin.1))
}

/// Remove leftover staged turn folders (`wefton-turn-browser.dead-*`): a
/// reaper renames the dead turn aside before deleting it, so the live
/// path frees at once and a slow delete never blocks the next start. A
/// leftover means its reaper died mid-delete; only reapers make these
/// names, and a live reaper deleting the same folder converges with this
/// one (both ignore errors).
fn sweep_staged_turn_folders(host_tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(host_tmp) else {
        return;
    };
    let prefix = format!("{TURN_DIR_NAME}.dead-");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        // A link is never followed: only a real directory goes.
        if std::fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Remove one dead turn folder below a host tmp folder, promptly: the
/// fixed turn name whose door answers nothing, whose supervisor lock is
/// free, and whose worker pin names no live process. True when a folder
/// was removed. Only the one fixed name is ever touched; a live door, a
/// held lock, a live worker and a starting turn (see
/// [`TURN_SWEEP_GRACE_SECS`]) are left alone. The sweep never ends a
/// process: an orphaned worker ends on its own idle time, and the next
/// round sweeps then. The maintenance command runs this every round;
/// inside a sandbox the turn folder dies with the sandbox's own tmpfs
/// instead.
pub fn sweep_dead_turn_folder(host_tmp: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt as _;
    use std::os::unix::net::UnixStream;
    sweep_staged_turn_folders(host_tmp);
    let turndir = host_tmp.join(TURN_DIR_NAME);
    let Ok(meta) = std::fs::symlink_metadata(&turndir) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    // Settled means neither the folder nor the lock file changed
    // recently: a supervisor that is still starting (between creating
    // the folder and writing its identity) is never swept. A clock that
    // moved leaves the folder alone, the safe direction.
    let settled = |path: &Path| {
        std::fs::symlink_metadata(path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|when| std::time::SystemTime::now().duration_since(when).ok())
            .is_some_and(|age| age.as_secs() >= TURN_SWEEP_GRACE_SECS)
    };
    if !settled(&turndir) {
        return false;
    }
    let lock_path = turndir.join(TURN_LOCK_NAME);
    if std::fs::symlink_metadata(&lock_path).is_ok() && !settled(&lock_path) {
        return false;
    }
    let door = turndir.join(TURN_DOOR_NAME);
    if std::fs::symlink_metadata(&door).is_ok_and(|meta| meta.file_type().is_socket())
        && UnixStream::connect(&door).is_ok()
    {
        return false;
    }
    // A held lock means a supervisor owns this turn right now. A missing
    // lock file is a legacy folder from before the lock: it proceeds to
    // the pin check below.
    if let Ok(lock) = std::fs::File::open(&lock_path) {
        #[allow(unsafe_code)]
        {
            use std::os::fd::AsRawFd as _;
            // SAFETY: the fd is this lock file's own; a non-blocking
            // exclusive test that changes nothing when it fails.
            let busy = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0;
            if busy {
                return false;
            }
        }
    }
    // A live worker still uses the folder (its debugging socket); its
    // idle time ends it, and the next round sweeps then.
    if let Some(pin) = read_turn_pin(&turndir.join(TURN_WORKER_PIN_NAME))
        && turn_pin_alive(pin)
    {
        return false;
    }
    std::fs::remove_dir_all(&turndir).is_ok()
}

#[allow(unsafe_code)]
pub fn exec_helper(mut args: impl Iterator<Item = OsString>) -> ! {
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;

    let Some(fd_word) = args.next().and_then(|s| s.into_string().ok()) else {
        std::process::exit(127);
    };
    // The turn block between the fd and the `--`, if any: launcher-made
    // turn arguments, never environment the agent could see or set.
    let mut turn_words: Vec<OsString> = Vec::new();
    let executable = loop {
        let Some(word) = args.next() else {
            std::process::exit(127);
        };
        if word.as_os_str() == "--" {
            let Some(executable) = args.next() else {
                std::process::exit(127);
            };
            break executable;
        }
        // Ten words are the whole turn block; more is malformed.
        if turn_words.len() >= 10 {
            std::process::exit(127);
        }
        turn_words.push(word);
    };
    let turn = parse_turn_args(&turn_words).unwrap_or_else(|_| std::process::exit(127));
    // With a start pipe the launcher reads one ready byte (then, only on
    // an exec failure, the errno); `none` reports nothing and execs.
    let mut pipe = if fd_word == HELPER_NO_PIPE {
        None
    } else if let Ok(fd) = fd_word.parse::<i32>() {
        let mut pipe = unsafe { std::fs::File::from_raw_fd(fd) };
        if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            std::process::exit(127);
        }
        if pipe.write_all(&[1]).is_err() {
            std::process::exit(127);
        }
        Some(pipe)
    } else {
        std::process::exit(127);
    };
    let mut report = |error: std::io::Error| {
        let errno = error.raw_os_error().unwrap_or(libc::EIO);
        if let Some(pipe) = pipe.as_mut() {
            let _ = pipe.write_all(&errno.to_ne_bytes());
        }
        std::process::exit(127);
    };
    // A turn whose browser belongs to it: re-enter this executable as the
    // turn supervisor, which starts the agent below as its child and keeps
    // the browser door. Without the turn block the helper replaces itself
    // with the agent exactly as before.
    if let Some(turn) = turn {
        let Ok(exe) = std::env::current_exe() else {
            std::process::exit(127);
        };
        let error = std::process::Command::new(exe)
            .arg(SUPERVISOR_FLAG)
            .args(turn.values_argv())
            .arg("--")
            .arg(executable)
            .args(args)
            .exec();
        report(error);
    }
    let error = std::process::Command::new(executable).args(args).exec();
    report(error)
}

/// The helper flag the launcher puts first in the guest command.
pub const BWRAP_EXEC_FLAG: &str = "--wefton-bwrap-exec";

/// The helper entry for a binary that owns no supervisor dispatch: a
/// test binary answering [`BWRAP_EXEC_FLAG`] itself (the installed
/// program answers it in `main` with [`exec_helper`]). Same wire form
/// (`<fd|none> [turn words] -- <executable> <args...>`), same start-pipe
/// handshake, but the agent is execed directly instead of re-entered
/// below the turn supervisor: the turn block is validated (a malformed
/// block exits 127, like the supervisor entry) and then not used. No
/// door binds and no supervisor spawns, so a launch through this entry
/// opens no browser door; production launchers (the installed program)
/// always take [`exec_helper`] and stay supervised. Keep the parsing in
/// sync with [`exec_helper`].
#[allow(unsafe_code)]
pub fn exec_helper_direct(mut args: impl Iterator<Item = OsString>) -> ! {
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;

    let Some(fd_word) = args.next().and_then(|s| s.into_string().ok()) else {
        std::process::exit(127);
    };
    let mut turn_words: Vec<OsString> = Vec::new();
    let executable = loop {
        let Some(word) = args.next() else {
            std::process::exit(127);
        };
        if word.as_os_str() == "--" {
            let Some(executable) = args.next() else {
                std::process::exit(127);
            };
            break executable;
        }
        // Ten words are the whole turn block; more is malformed.
        if turn_words.len() >= 10 {
            std::process::exit(127);
        }
        turn_words.push(word);
    };
    // Validated and not used: a launcher bug surfaces loudly instead
    // of starting an agent whose turn arguments were garbage.
    parse_turn_args(&turn_words).unwrap_or_else(|_| std::process::exit(127));
    let mut pipe = if fd_word == HELPER_NO_PIPE {
        None
    } else if let Ok(fd) = fd_word.parse::<i32>() {
        let mut pipe = unsafe { std::fs::File::from_raw_fd(fd) };
        if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            std::process::exit(127);
        }
        if pipe.write_all(&[1]).is_err() {
            std::process::exit(127);
        }
        Some(pipe)
    } else {
        std::process::exit(127);
    };
    let error = std::process::Command::new(executable).args(args).exec();
    let errno = error.raw_os_error().unwrap_or(libc::EIO);
    if let Some(pipe) = pipe.as_mut() {
        let _ = pipe.write_all(&errno.to_ne_bytes());
    }
    std::process::exit(127);
}

#[cfg(test)]
mod tests {
    #[test]
    fn shm_size_is_a_quarter_capped_at_1gib() {
        let gib = 1024 * 1024 * 1024;
        assert_eq!(super::shm_size_bytes(6 * gib), gib);
        assert_eq!(super::shm_size_bytes(2 * gib), 512 * 1024 * 1024);
        assert_eq!(super::shm_size_bytes(64 * 1024 * 1024), 16 * 1024 * 1024);
        let mut mounts = vec!["--tmpfs".to_owned(), "/tmp".to_owned()];
        super::mount_private_shm(&mut mounts, 2 * gib);
        let want = vec![
            "--size".to_owned(),
            (512 * 1024 * 1024).to_string(),
            "--tmpfs".to_owned(),
            "/dev/shm".to_owned(),
            "--chmod".to_owned(),
            "1777".to_owned(),
            "/dev/shm".to_owned(),
        ];
        assert!(
            mounts.windows(7).any(|window| window == want),
            "the size lands on the shm tmpfs only: {mounts:?}"
        );
    }

    #[test]
    fn seal_keeps_no_tty_bind_and_every_launch_is_a_new_session() {
        let mut mounts = Vec::new();
        super::seal_outer_mounts(&mut mounts);
        assert!(
            !mounts.iter().any(|arg| arg == "/dev/tty"),
            "the seal names no tty: {mounts:?}"
        );
        assert!(
            crate::linux_probe::probe_argv(false)
                .iter()
                .any(|arg| arg == "--new-session"),
            "the probe leaves the outer terminal behind too"
        );
        let workspace = std::path::Path::new("/work/project");
        let plan = super::scoped_mounts_with_network(
            workspace,
            None,
            std::path::Path::new("/bin/wefton"),
            true,
            &[],
            workspace,
            None,
            false,
        )
        .unwrap();
        assert!(
            plan.iter().any(|arg| arg == "--new-session"),
            "a turn starts a new session: {plan:?}"
        );
    }

    #[test]
    fn isolated_network_mounts_leave_out_the_host_resolver() {
        let workspace = Path::new("/work/project");
        let helper = Path::new("/bin/wefton");
        let mounts = |isolated| {
            super::scoped_mounts_with_network(
                workspace,
                None,
                helper,
                true,
                &[],
                workspace,
                None,
                isolated,
            )
            .unwrap()
        };
        let (shared, isolated) = (mounts(false), mounts(true));
        assert!(
            !isolated
                .iter()
                .any(|arg| arg.starts_with(super::HOST_RESOLVER_DIR)),
            "an isolated sandbox binds no host resolver path: {isolated:?}"
        );
        let resolver = std::fs::symlink_metadata(super::HOST_RESOLVER_DIR);
        if resolver.is_ok_and(|meta| meta.is_dir()) {
            // A shared-network sandbox keeps it; nothing else differs.
            let bind = [
                "--ro-bind",
                super::HOST_RESOLVER_DIR,
                super::HOST_RESOLVER_DIR,
            ];
            let at = shared
                .windows(3)
                .position(|window| window == bind)
                .expect("a shared-network sandbox keeps the host resolver");
            let mut without = shared.clone();
            without.drain(at..at + 3);
            let isolated: Vec<_> = isolated
                .into_iter()
                .filter(|arg| arg != "--unshare-net")
                .collect();
            assert_eq!(without, isolated);
        }
    }

    #[test]
    fn drive_bind_holding_a_red_mask_is_refused() {
        // A red-listed path under a workspace on a Windows drive cannot
        // be hidden: the drive resolves names without regard to letter
        // case while a mount covers one dentry spelling, so the launch
        // is refused instead of pretending to mask it.
        let drives = crate::wsl::host_windows_drives();
        if drives.is_empty() {
            eprintln!("SKIP drive-mask refusal test: no Windows drive is mounted here");
            return;
        }
        let drive = &drives[0];
        // Mixed case both ways: the workspace as spelled on disk, the
        // mask as the folded scan emits it.
        let workspace = drive.join("MyProj");
        let masked = Path::new("/host")
            .join(drive.strip_prefix("/").unwrap())
            .join("myproj/secret")
            .display()
            .to_string();
        let masks = [super::MountPlan {
            source: String::new(),
            target: masked,
            access: super::MountAccess::MaskDirectory,
            alias: None,
        }];
        let helper = Path::new("/bin/wefton");
        for isolated in [false, true] {
            let data = std::env::temp_dir();
            let view = super::HostView::new(&masks, None, &data);
            let error = super::scoped_mounts_with_network(
                &workspace,
                Some(view),
                helper,
                true,
                &[],
                &workspace,
                None,
                isolated,
            )
            .expect_err("a red mask under a drive workspace must refuse the launch");
            assert!(
                error.to_string().contains("red_list_drive_workspace"),
                "the refusal names the reason: {error}"
            );
        }
        // The same masks with a Linux-side workspace proceed.
        let scratch = crate::test_scratch::Scratch::new("wsl-drive-refusal").unwrap();
        let local = scratch.join("workspace");
        std::fs::create_dir_all(&local).unwrap();
        let data = std::env::temp_dir();
        let view = super::HostView::new(&masks, None, &data);
        let argv = super::scoped_mounts_with_network(
            &local,
            Some(view),
            helper,
            true,
            &[],
            &local,
            None,
            false,
        )
        .unwrap();
        assert!(!argv.is_empty());
    }

    #[test]
    fn drive_equal_or_ancestor_mask_is_refused() {
        // Equal and ancestor masks are unenforceable too: the folded
        // scan emits the lowercase spelling while the bind carries the
        // on-disk casing, so the mask never lands on the bind.
        let drives = crate::wsl::host_windows_drives();
        if drives.is_empty() {
            eprintln!("SKIP drive-mask refusal test: no Windows drive is mounted here");
            return;
        }
        let drive = &drives[0];
        let helper = Path::new("/bin/wefton");
        let mask = |target: &str| super::MountPlan {
            source: String::new(),
            target: target.into(),
            access: super::MountAccess::MaskDirectory,
            alias: None,
        };
        // Ancestor: red-listed `Secrets` above workspace `Secrets/SubProj`.
        let workspace = drive.join("Secrets/SubProj");
        let masks = [mask(
            &Path::new("/host")
                .join(drive.strip_prefix("/").unwrap())
                .join("secrets")
                .display()
                .to_string(),
        )];
        let data = std::env::temp_dir();
        let view = super::HostView::new(&masks, None, &data);
        let error = super::scoped_mounts_with_network(
            &workspace,
            Some(view),
            helper,
            true,
            &[],
            &workspace,
            None,
            false,
        )
        .expect_err("an ancestor red mask on a drive must refuse the launch");
        assert!(
            error.to_string().contains("red_list_drive_workspace"),
            "the refusal names the reason: {error}"
        );
        // Equal: red-listed `ExactRed` bound at `/ref`.
        let bind = super::LinuxBind {
            source_identity: "ref".into(),
            source: drive.join("ExactRed"),
            destination: PathBuf::from("/ref"),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
        };
        let masks = [mask(
            &Path::new("/host")
                .join(drive.strip_prefix("/").unwrap())
                .join("exactred")
                .display()
                .to_string(),
        )];
        let local = Path::new("/work/project");
        let data = std::env::temp_dir();
        let view = super::HostView::new(&masks, None, &data);
        let error = super::scoped_mounts_with_network(
            local,
            Some(view),
            helper,
            true,
            &[&bind],
            local,
            None,
            false,
        )
        .expect_err("an equal red mask on a drive bind must refuse the launch");
        assert!(
            error.to_string().contains("red_list_drive_workspace"),
            "the refusal names the reason: {error}"
        );
    }

    #[test]
    fn drive_symlink_bind_holding_a_red_mask_is_refused() {
        // A Linux symlink into a drive resolves to the drive target
        // before comparing, so masks under the target still refuse.
        let drives = crate::wsl::host_windows_drives();
        if drives.is_empty() {
            eprintln!("SKIP drive-mask refusal test: no Windows drive is mounted here");
            return;
        }
        let drive = &drives[0];
        let target = drive.join(format!("wefton-r3-link-{}", std::process::id()));
        if std::fs::create_dir_all(target.join("MyProj")).is_err() {
            eprintln!("SKIP drive-mask refusal test: drive {drive:?} is not writable here");
            return;
        }
        let scratch = crate::test_scratch::Scratch::new("wsl-drive-link").unwrap();
        let link = scratch.join("ws-link");
        std::os::unix::fs::symlink(target.join("MyProj"), &link).unwrap();
        let masks = [super::MountPlan {
            source: String::new(),
            target: Path::new("/host")
                .join(target.strip_prefix("/").unwrap())
                .join("myproj/secret")
                .display()
                .to_string(),
            access: super::MountAccess::MaskDirectory,
            alias: None,
        }];
        let helper = Path::new("/bin/wefton");
        let data = std::env::temp_dir();
        let view = super::HostView::new(&masks, None, &data);
        let error = super::scoped_mounts_with_network(
            &link,
            Some(view),
            helper,
            true,
            &[],
            &link,
            None,
            false,
        )
        .expect_err("a red mask under a symlinked drive bind must refuse the launch");
        assert!(
            error.to_string().contains("red_list_drive_workspace"),
            "the refusal names the reason: {error}"
        );
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn drive_mask_spelled_through_a_symlink_meets_the_drive_bind() {
        // The mask side resolves exactly like the root side: a mask
        // spelled through a symlink into a drive (an uncanonicalized
        // login mask under a linked home) still meets the drive bind.
        // Synthetic drives, so this runs on every host.
        let scratch = crate::test_scratch::Scratch::new("wsl-mask-link").unwrap();
        let drive = scratch.join("drive");
        std::fs::create_dir_all(drive.join("Secret")).unwrap();
        let link = scratch.join("home-link");
        std::os::unix::fs::symlink(&drive, &link).unwrap();
        let drives = vec![drive.clone()];
        let masks = [super::MountPlan {
            source: String::new(),
            target: format!("/host{}/secret", link.display()),
            access: super::MountAccess::MaskDirectory,
            alias: None,
        }];
        let bind = super::LinuxBind {
            source_identity: "ref".into(),
            source: drive.join("Secret"),
            destination: PathBuf::from("/ref"),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
        };
        let workspace = scratch.join("workspace");
        let error = super::drive_mask_refusal(&workspace, &masks, &[&bind], &drives)
            .expect("a mask spelled through a drive symlink must meet the bind");
        assert!(
            error.to_string().contains("red_list_drive_workspace"),
            "the refusal names the reason: {error}"
        );
    }

    /// No Windows drive stands under `/host`, in both network modes.
    #[test]
    fn real_host_view_hides_windows_drives() {
        let drives = crate::wsl::host_windows_drives();
        if drives.is_empty() {
            eprintln!("SKIP drive-hiding test: no Windows drive is mounted here");
            return;
        }
        for isolated in [false, true] {
            let scratch = match crate::test_scratch::Scratch::new("wsl-drive-view") {
                Ok(scratch) => scratch,
                Err(error) => {
                    if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                        panic!("scratch required for real sandbox test: {error}");
                    }
                    eprintln!("SKIP drive-hiding test: {error}");
                    return;
                }
            };
            let workspace = scratch.join("workspace");
            std::fs::create_dir_all(&workspace).unwrap();
            real_drive_view_case(&drives, isolated, &workspace);
        }
        // The exception: a workspace on a drive stays visible at its own
        // path while the rest of the drive stays hidden.
        if let Some(workspace) = writable_drive_workspace() {
            real_drive_view_case(&drives, true, &workspace);
            if let Some(root) = workspace.parent() {
                let _ = std::fs::remove_dir_all(root);
            }
        } else {
            eprintln!("SKIP on-drive workspace case: no Windows drive is writable here");
        }
    }

    /// A scratch workspace on a writable Windows drive, if there is one.
    /// The caller removes the parent folder afterwards.
    fn writable_drive_workspace() -> Option<PathBuf> {
        for drive in crate::wsl::host_windows_drives() {
            let root = drive.join(format!("wefton-wsl-test-{}", std::process::id()));
            let workspace = root.join("ws");
            if std::fs::create_dir_all(&workspace).is_ok()
                && std::fs::write(workspace.join("hello.txt"), b"on-drive\n").is_ok()
            {
                return Some(workspace);
            }
            let _ = std::fs::remove_dir_all(&root);
        }
        None
    }

    fn real_drive_view_case(drives: &[PathBuf], isolated: bool, workspace: &Path) {
        let probe = workspace.join("probe.py");
        std::fs::write(
            &probe,
            r#"
import json, os, sys
results_path, views = sys.argv[1], sys.argv[2:]
out = {}
for view in views:
    try:
        out[view] = sorted(os.listdir(view))
    except Exception as error:
        out[view] = f"fail:{error}"
workspace_file = os.path.join(os.path.dirname(results_path), "hello.txt")
out["workspace_file"] = open(workspace_file).read() if os.path.exists(workspace_file) else "<linux-side>"
with open(results_path, "w") as handle:
    json.dump(out, handle)
"#,
        )
        .unwrap();
        let results = workspace.join("results.json");
        let mut argv: Vec<std::ffi::OsString> = vec![
            "/usr/bin/python3".into(),
            probe.as_os_str().to_owned(),
            results.as_os_str().to_owned(),
        ];
        argv.extend(drives.iter().map(|drive| {
            Path::new("/host")
                .join(drive.strip_prefix("/").unwrap())
                .into_os_string()
        }));
        let data_root = workspace.join("data-root");
        std::fs::create_dir_all(&data_root).unwrap();
        let view = super::HostView::new(&[], Some(&data_root), &data_root);
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match super::spawn_bwrap_with_network(
            &crate::launch_table::Launch::browser(),
            workspace,
            Some(view),
            &argv,
            isolated,
            super::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("real sandbox launch failed: {error}");
                }
                eprintln!("SKIP drive-hiding test: launch unavailable: {error}");
                return;
            }
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                _ => {
                    let _ = child.stop();
                    panic!("guest probe did not finish (isolated={isolated})");
                }
            }
        }
        let text = std::fs::read_to_string(&results).expect("guest probe wrote results");
        let seen: serde_json::Value = serde_json::from_str(&text).unwrap();
        for drive in drives {
            let view = Path::new("/host")
                .join(drive.strip_prefix("/").unwrap())
                .display()
                .to_string();
            assert!(
                seen[view.as_str()]
                    .as_str()
                    .is_some_and(|text| text.starts_with("fail")),
                "drive {view} must be absent from inside (isolated={isolated}): {seen}"
            );
        }
        if workspace.join("hello.txt").exists() {
            assert_eq!(
                seen["workspace_file"], "on-drive\n",
                "the on-drive workspace stays readable: {seen}"
            );
        }
    }

    /// No Windows program can start from inside a sandbox on any launch
    /// path: the interop handler, its sockets and its environment are all
    /// absent, and executing a real `.exe` (or any `MZ` file) fails.
    #[test]
    fn real_sandbox_blocks_windows_interop() {
        if !crate::wsl::windows_interop_active() {
            eprintln!("SKIP interop test: no WSLInterop rule on this host");
            return;
        }
        for (isolated, host_view) in [(false, true), (true, true), (true, false)] {
            real_interop_case(isolated, host_view);
        }
    }

    fn real_interop_case(isolated: bool, host_view: bool) {
        let scratch = match crate::test_scratch::Scratch::new("wsl-interop") {
            Ok(scratch) => scratch,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("scratch required for real sandbox test: {error}");
                }
                eprintln!("SKIP interop test: {error}");
                return;
            }
        };
        let workspace = scratch.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        // A real Windows program, when a drive offers one; otherwise the
        // fake MZ file below still proves the binfmt path fails.
        let exe = workspace.join("prog.exe");
        let real_exe = crate::wsl::host_windows_drives()
            .iter()
            .find_map(|drive| {
                let candidate = drive.join("Windows/System32/cmd.exe");
                std::fs::copy(&candidate, &exe).ok().map(|_| candidate)
            })
            .is_some();
        let mz = workspace.join("fake-mz");
        let mut bytes = vec![b'M', b'Z'];
        bytes.extend(std::iter::repeat_n(0, 62));
        std::fs::write(&mz, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&mz, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
        }
        let probe = workspace.join("probe.py");
        std::fs::write(
            &probe,
            r#"
import json, os, subprocess, sys
results_path, exe, mz, real = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4] == "1"
out = {
    "init": os.path.lexists("/init"),
    "host_init_readable": os.path.exists("/host/init") and os.path.getsize("/host/init") > 0,
    "run_wsl": os.path.lexists("/run/WSL"),
    "host_run_wsl": os.path.lexists("/host/run/WSL"),
    "interop_env": "WSL_INTEROP" in os.environ,
    "binfmt": os.path.lexists("/proc/sys/fs/binfmt_misc/WSLInterop"),
}
def run(args):
    try:
        done = subprocess.run(args, capture_output=True, timeout=15)
        return {"rc": done.returncode,
                "out": done.stdout[:200].decode("utf-8", "replace"),
                "err": done.stderr[:200].decode("utf-8", "replace")}
    except Exception as error:
        return {"launch_error": repr(error)}
out["mz"] = run([mz])
if real:
    out["exe"] = run([exe, "/c", "echo", "hello-from-windows"])
with open(results_path, "w") as handle:
    json.dump(out, handle)
"#,
        )
        .unwrap();
        let results = workspace.join("results.json");
        let argv: Vec<std::ffi::OsString> = vec![
            "/usr/bin/python3".into(),
            probe.as_os_str().to_owned(),
            results.as_os_str().to_owned(),
            exe.as_os_str().to_owned(),
            mz.as_os_str().to_owned(),
            if real_exe { "1".into() } else { "0".into() },
        ];
        let data_root = workspace.join("data-root");
        std::fs::create_dir_all(&data_root).unwrap();
        let view;
        let view_ref = if host_view {
            view = super::HostView::new(&[], Some(&data_root), &data_root);
            Some(view)
        } else {
            None
        };
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match super::spawn_bwrap_with_network(
            &crate::launch_table::Launch::browser(),
            &workspace,
            view_ref,
            &argv,
            isolated,
            super::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("real sandbox launch failed: {error}");
                }
                eprintln!("SKIP interop test: launch unavailable: {error}");
                return;
            }
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                _ => {
                    let _ = child.stop();
                    panic!(
                        "guest probe did not finish (isolated={isolated}, host_view={host_view})"
                    );
                }
            }
        }
        let text = std::fs::read_to_string(&results).expect("guest probe wrote results");
        let seen: serde_json::Value = serde_json::from_str(&text).unwrap();
        for key in ["init", "run_wsl", "host_run_wsl", "interop_env", "binfmt"] {
            assert_eq!(
                seen[key], false,
                "{key} must be absent inside (isolated={isolated}, host_view={host_view}): {seen}"
            );
        }
        assert_eq!(
            seen["host_init_readable"], false,
            "the interop handler must be unreachable (isolated={isolated}, host_view={host_view}): {seen}"
        );
        for key in ["mz", "exe"] {
            let Some(run) = seen.get(key) else { continue };
            if let Some(error) = run.get("launch_error") {
                assert!(
                    !error.as_str().unwrap_or_default().contains("hello"),
                    "no Windows program may start: {seen}"
                );
            } else {
                // A refusal (nonzero status, no Windows output), never a
                // silent success and never Windows output.
                assert_ne!(run["rc"], 0, "no Windows program may succeed: {seen}");
                for stream in ["out", "err"] {
                    assert!(
                        !run[stream].as_str().unwrap_or_default().contains("hello"),
                        "no Windows output may come back: {seen}"
                    );
                }
            }
        }
    }

    /// A host process listening on a path socket outside what is shown answers
    /// nobody in the sandbox, in both network modes. The desktop
    /// (WSLg/X11) and user-runtime sockets are unreachable the same way.
    #[test]
    fn real_host_view_covers_listening_sockets() {
        use std::os::unix::net::UnixListener;
        let scratch = match crate::test_scratch::Scratch::new("wsl-sockets") {
            Ok(scratch) => scratch,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("scratch required for real sandbox test: {error}");
                }
                eprintln!("SKIP socket test: {error}");
                return;
            }
        };
        let workspace = scratch.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        // A host service socket next to the workspace, world-accessible so
        // only the sandbox cover can stop the guest reaching it.
        let control_sock = scratch.join("v.sock");
        let _listener = UnixListener::bind(&control_sock).unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&control_sock, std::fs::Permissions::from_mode(0o777))
                .unwrap();
        }
        // Sanity: the socket answers on the host, or the test proves nothing.
        {
            use std::os::unix::net::UnixStream;
            UnixStream::connect(&control_sock).expect("control socket listens");
        }
        for isolated in [false, true] {
            real_socket_case(&scratch, &workspace, &control_sock, isolated);
        }
    }

    fn real_socket_case(
        scratch: &crate::test_scratch::Scratch,
        workspace: &Path,
        control_sock: &Path,
        isolated: bool,
    ) {
        let probe = workspace.join("probe.py");
        std::fs::write(
            &probe,
            r#"
import json, os, socket, sys
results_path, control_view = sys.argv[1], sys.argv[2]
out = {
    "x11": os.path.lexists("/tmp/.X11-unix"),
    "host_x11": os.path.lexists("/host/tmp/.X11-unix"),
    "run_user": os.path.lexists("/run/user"),
    "runtime_dir": "XDG_RUNTIME_DIR" in os.environ,
}
def connect(name, path):
    try:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(3)
        sock.connect(path)
        sock.close()
        out[name] = "CONNECTED"
    except Exception as error:
        out[name] = f"fail:{error}"
connect("control_host_view", control_view)
connect("control_host_path", control_view.replace("/host", "", 1))
connect("wslg_pulse", "/mnt/wslg/PulseServer")
connect("host_wslg_pulse", "/host/mnt/wslg/PulseServer")
with open(results_path, "w") as handle:
    json.dump(out, handle)
"#,
        )
        .unwrap();
        let results = workspace.join("results.json");
        let view_path = Path::new("/host").join(
            control_sock
                .strip_prefix("/")
                .expect("absolute control socket"),
        );
        let argv: Vec<std::ffi::OsString> = vec![
            "/usr/bin/python3".into(),
            probe.as_os_str().to_owned(),
            results.as_os_str().to_owned(),
            view_path.as_os_str().to_owned(),
        ];
        let data_root = scratch.join("data-root");
        std::fs::create_dir_all(&data_root).unwrap();
        let view = super::HostView::new(&[], Some(&data_root), &data_root);
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match super::spawn_bwrap_with_network(
            &crate::launch_table::Launch::browser(),
            workspace,
            Some(view),
            &argv,
            isolated,
            super::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("real sandbox launch failed: {error}");
                }
                eprintln!("SKIP socket test: launch unavailable: {error}");
                return;
            }
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                _ => {
                    let _ = child.stop();
                    panic!("guest probe did not finish (isolated={isolated})");
                }
            }
        }
        let text = std::fs::read_to_string(&results).expect("guest probe wrote results");
        let seen: serde_json::Value = serde_json::from_str(&text).unwrap();
        for key in ["x11", "host_x11", "run_user", "runtime_dir"] {
            assert_eq!(
                seen[key], false,
                "{key} must be absent inside (isolated={isolated}): {seen}"
            );
        }
        for key in [
            "control_host_view",
            "control_host_path",
            "wslg_pulse",
            "host_wslg_pulse",
        ] {
            assert!(
                seen[key].as_str().unwrap_or_default().starts_with("fail"),
                "{key} must be unreachable from inside (isolated={isolated}): {seen}"
            );
        }
    }

    #[test]
    fn real_iso_launch_without_host_view_sees_no_host() {
        // A launch without a host view (the browser's launch) sees no
        // host root, no WSLg directory, no host X11 sockets and no host
        // IPC, whatever the host has. A live host pathname socket next
        // to the workspace is unreachable both at its host path and
        // under /host.
        use std::os::unix::net::UnixListener;
        let scratch = match crate::test_scratch::Scratch::new("browser-no-host") {
            Ok(scratch) => scratch,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("scratch required for real sandbox test: {error}");
                }
                eprintln!("SKIP no-host test: {error}");
                return;
            }
        };
        let workspace = scratch.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let control_sock = scratch.join("v.sock");
        let _listener = UnixListener::bind(&control_sock).unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&control_sock, std::fs::Permissions::from_mode(0o777))
                .unwrap();
        }
        let probe = workspace.join("probe.py");
        std::fs::write(
            &probe,
            r#"
import json, os, socket, sys
results_path, control_path = sys.argv[1], sys.argv[2]
out = {
    "host": os.path.exists("/host"),
    "wslg": os.path.exists("/mnt/wslg"),
    "x11": os.path.exists("/tmp/.X11-unix"),
    "ipc": os.readlink("/proc/self/ns/ipc"),
}
def connect(name, path):
    try:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(3)
        sock.connect(path)
        sock.close()
        out[name] = "ok"
    except Exception as error:
        out[name] = f"fail:{error}"
connect("control_host_path", control_path)
connect("control_host_view", "/host" + control_path)
connect("wslg_pulse", "/mnt/wslg/PulseServer")
with open(results_path, "w") as handle:
    json.dump(out, handle)
"#,
        )
        .unwrap();
        let results = workspace.join("results.json");
        let argv: Vec<std::ffi::OsString> = vec![
            "/usr/bin/python3".into(),
            probe.as_os_str().to_owned(),
            results.as_os_str().to_owned(),
            control_sock.as_os_str().to_owned(),
        ];
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match spawn_bwrap_with_binds(
            &crate::launch_table::Launch::browser(),
            &workspace,
            None,
            &argv,
            true,
            &[],
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error) => {
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some() {
                    panic!("real sandbox launch failed: {error}");
                }
                eprintln!("SKIP no-host test: launch unavailable: {error}");
                return;
            }
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                _ => {
                    let _ = child.stop();
                    panic!("guest probe did not finish");
                }
            }
        }
        let text = std::fs::read_to_string(&results).expect("guest probe wrote results");
        let seen: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(seen["host"], false, "no host root inside: {seen}");
        assert_eq!(seen["wslg"], false, "no WSLg directory inside: {seen}");
        assert_eq!(seen["x11"], false, "no host X11 sockets inside: {seen}");
        for key in ["control_host_path", "control_host_view", "wslg_pulse"] {
            assert!(
                seen[key].as_str().unwrap_or_default().starts_with("fail"),
                "{key} must be unreachable from inside: {seen}"
            );
        }
        let host_ipc = std::fs::read_link("/proc/self/ns/ipc").unwrap();
        assert_ne!(
            seen["ipc"].as_str().unwrap_or_default(),
            host_ipc.to_string_lossy(),
            "the guest must not share host IPC: {seen}"
        );
    }

    #[test]
    fn setuid_modes_are_refused() {
        assert!(super::setuid_unsupported(0o4755));
        assert!(super::setuid_unsupported(0o2755));
        assert!(!super::setuid_unsupported(0o755));
    }
    #[test]
    fn verification_budget_respects_deadline_and_cap() {
        use super::verification_budget;
        use std::time::Duration;
        assert_eq!(
            verification_budget(Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        assert_eq!(
            verification_budget(Duration::from_secs(120)),
            Duration::from_secs(60)
        );
        assert_eq!(verification_budget(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn hung_outer_probe_verify_ends_within_the_launch_timeout() {
        use std::os::unix::net::UnixStream;
        use std::time::Duration;
        // A wrapper that never sends outer-probe readiness, with a live pid
        // so the wait runs the full budget instead of failing fast.
        let mut sleeper = std::process::Command::new("/bin/sleep")
            .arg("3600")
            .spawn()
            .expect("sleeper for the hung probe");
        let (reader, _silent) = UnixStream::pair().unwrap();
        let probe = super::OuterProbe {
            reader,
            writer: wefton_execution_ports::process::ControlFdRef(u64::MAX),
            target: 0,
            wrapper: std::fs::symlink_metadata("/bin/sh").unwrap(),
            held_tree: None,
            rust: None,
            data_root: None,
            worker_cli: None,
            worker_pid_namespace: std::sync::OnceLock::new(),
            code_index_binds: Vec::new(),
            timed_out: Default::default(),
        };
        let authorized = wefton_execution_ports::linux_launch_inputs::LinuxAuthorizedValues {
            host_cwd: std::path::PathBuf::from("/"),
            runtime_cwd: std::path::PathBuf::from("/"),
            state_identity: String::new(),
            mounts: Vec::new(),
            credential: wefton_execution_ports::linux_launch_inputs::LinuxCredentialProjection {
                store_access_ref: String::new(),
                destination: std::path::PathBuf::from("/"),
                state_link: std::path::PathBuf::from("/"),
                link_target: std::path::PathBuf::from("/"),
            },
            launcher_environment: Default::default(),
            runtime_environment: Default::default(),
        };
        // The wait ends with the budget it is given (its cap has its own
        // test).
        let started = std::time::Instant::now();
        let verified = probe.verify(
            sleeper.id(),
            &authorized,
            false,
            false,
            true,
            Duration::from_secs(2),
            None,
        );
        let elapsed = started.elapsed();
        assert!(sleeper.id() > 1);
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        assert!(!verified, "a silent probe never verifies");
        assert!(
            elapsed < Duration::from_secs(60),
            "hung verify exceeded its budget: {elapsed:?}"
        );
    }
    use super::*;
    use std::time::Instant;

    pub(super) fn namespace_unavailable(message: &str) -> bool {
        [
            "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.",
            "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.",
            "bwrap: No permissions to creating new namespace, likely because the kernel does not allow non-privileged user namespaces.",
            "bwrap: unshare failed: Operation not permitted",
            "bwrap: Creating new namespace failed: Operation not permitted",
            "bwrap: Creating new namespace failed: Resource temporarily unavailable",
            "bwrap: Creating new namespace failed, likely because the kernel does not support user namespaces.",
        ]
        .iter()
        .any(|reason| message.contains(reason))
    }

    pub(super) fn scope_unavailable(error: &std::io::Error) -> bool {
        error.to_string().contains("sandbox_user_scope_unavailable")
    }

    fn launch_test_prerequisites() -> bool {
        match Command::new("bwrap").arg("--version").output() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                eprintln!("SKIP bubblewrap launch: bwrap is not on PATH");
                return false;
            }
            Err(error) => panic!("cannot inspect bwrap: {error}"),
            Ok(output) if !output.status.success() => {
                panic!(
                    "bwrap --version failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Ok(_) => {}
        }
        let helper = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("wefton");
        helper_available(&helper)
    }

    #[allow(unsafe_code)]
    fn helper_available(helper: &Path) -> bool {
        if !helper.exists() {
            eprintln!(
                "SKIP bubblewrap launch: test helper {} is unavailable",
                helper.display()
            );
            return false;
        }

        let (mut reader, writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let fd = writer.as_raw_fd();
        let mut command = Command::new(helper);
        command
            .arg("--wefton-bwrap-exec")
            .arg(fd.to_string())
            .arg("--")
            .arg("/bin/true")
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                Ok(())
            });
        }

        let mut child = wefton_testkit::exec_fixture::with_etxtbsy_retry(|| {
            wefton_process::test_guard::ChildGuard::spawn(&mut command)
        })
        .unwrap_or_else(|error| panic!("spawn test helper probe: {error}"));
        drop(writer);
        let mut message = Vec::new();
        let read = reader.read_to_end(&mut message);
        if read.is_err() {
            let _ = child.kill();
        }
        let output = child.wait_with_output().expect("reap test helper probe");
        if read.is_ok() && output.status.success() && message == [1] {
            return true;
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("--wefton-bwrap-exec must come after the command word") {
            eprintln!(
                "SKIP bubblewrap launch: {} is an incompatible helper; build wefton from this checkout: {}",
                helper.display(),
                stderr.trim()
            );
            return false;
        }
        panic!(
            "test helper probe failed for {}: read={read:?}, status={}, stderr={}",
            helper.display(),
            output.status,
            stderr.trim()
        );
    }

    #[test]
    fn stale_helper_is_explicitly_skipped() {
        struct Guard(std::path::PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let path = std::env::temp_dir().join(format!("wefton-stale-helper-{}", std::process::id()));
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\necho 'error: --wefton-bwrap-exec must come after the command word' >&2\nexit 2\n", 0o700).unwrap();
        let _guard = Guard(path.clone());
        let supported = helper_available(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(!supported);
    }

    #[test]
    fn only_known_namespace_failures_are_skipped() {
        assert!(namespace_unavailable(
            "bubblewrap setup failed: bwrap: Creating new namespace failed: Operation not permitted"
        ));
        assert!(namespace_unavailable(
            "bubblewrap setup failed: bwrap: Creating new namespace failed: Resource temporarily unavailable"
        ));
        assert!(namespace_unavailable(
            "bwrap: unshare failed: Operation not permitted"
        ));
        assert!(namespace_unavailable(
            "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces."
        ));
        assert!(namespace_unavailable(
            "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces."
        ));
        assert!(namespace_unavailable(
            "bwrap: No permissions to creating new namespace, likely because the kernel does not allow non-privileged user namespaces."
        ));
        assert!(namespace_unavailable(
            "bwrap: Creating new namespace failed, likely because the kernel does not support user namespaces."
        ));
        assert!(!namespace_unavailable(
            "error: untrusted read-only root: /usr"
        ));
        assert!(!namespace_unavailable(
            "bwrap: mount failed: Operation not permitted"
        ));
    }

    #[test]
    fn helper_in_workspace_is_bound_read_only_after_workspace() {
        let workspace = Path::new("/work/project");
        let helper = workspace.join("bin/wefton");
        let mut command = Command::new("bwrap");
        prepare_mounts(&mut command, workspace, &[], &helper, true, false).unwrap();
        let args: Vec<_> = command.get_args().collect();
        let base = wefton_contracts::sandbox_role::sandbox_base(true, None);
        assert!(
            args.iter()
                .zip(&base)
                .all(|(arg, word)| *arg == word.as_str())
        );
        assert!(
            args.windows(3).any(
                |w| w == ["--bind", "/work/project", "/work/project"].map(std::ffi::OsStr::new)
            )
        );
        assert_eq!(
            &args[args.len() - 3..],
            [
                "--ro-bind",
                "/work/project/bin/wefton",
                "/work/project/bin/wefton"
            ]
            .map(std::ffi::OsStr::new)
        );
    }

    /// `/host` holds what is shown and the covers inside it, nothing else; a
    /// cover for a path the sandbox does not have is not made.
    #[test]
    fn the_host_folder_holds_only_what_is_shown() {
        let scratch = crate::test_scratch::Scratch::new("host-folder").unwrap();
        let lib = scratch.canonicalize().unwrap().join("lib");
        std::fs::create_dir_all(lib.join("secrets")).unwrap();
        let lib = lib.to_str().unwrap();
        let (secrets, gone) = (format!("{lib}/secrets"), format!("{lib}/gone"));
        let entry = |source: &str, target: &str, access| MountPlan {
            source: source.into(),
            target: format!("/host{target}"),
            access,
            alias: None,
        };
        let entries = [
            entry("", "/home/user/.ssh", MountAccess::MaskDirectory),
            entry("", &secrets, MountAccess::MaskDirectory),
            entry("", &format!("{secrets}/key"), MountAccess::MaskFile),
            // Went away since it was found: a cover would stop the start.
            entry("", &gone, MountAccess::MaskFile),
            entry(lib, lib, MountAccess::ReadOnly),
            entry("", "/work/project/.env", MountAccess::MaskFile),
        ];
        let workspace = Path::new("/work/project");
        let plan = |view| {
            scoped_mounts(
                workspace,
                view,
                Path::new("/bin/wefton"),
                true,
                &[],
                workspace,
            )
            .unwrap()
        };
        let tmp = std::env::temp_dir();
        let shown = plan(Some(HostView::new(&entries, None, &tmp)));
        let at = shown
            .windows(2)
            .position(|w| w == ["--tmpfs", "/host"])
            .unwrap();
        assert_eq!(
            shown[at..at + 11],
            [
                "--tmpfs",
                "/host",
                "--ro-bind",
                lib,
                &format!("/host{lib}"),
                "--tmpfs",
                &format!("/host{secrets}"),
                "--remount-ro",
                &format!("/host{secrets}"),
                "--remount-ro",
                "/host",
            ]
        );
        let count = |path: &str| shown.iter().filter(|arg| *arg == path).count();
        assert_eq!(count("/work/project/.env"), 1);
        assert_eq!(count("/home/user/.ssh") + count("/host/home/user/.ssh"), 0);
        let none = plan(None);
        assert!(!none.iter().any(|arg| arg.starts_with("/host")), "{none:?}");
    }

    /// Growing tops met under `/host`, or held by a workspace or bind, are
    /// covered read-only at that place. Tops met nowhere get no cover.
    #[test]
    fn growing_tops_are_covered_where_they_can_be_reached() {
        use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
        let scratch = crate::test_scratch::Scratch::new("growing-tops").unwrap();
        let data = scratch.canonicalize().unwrap().join("data");
        let shown = data.join("worktrees/own");
        std::fs::create_dir_all(&shown).unwrap();
        std::fs::create_dir_all(data.join("agent-state")).unwrap();
        let data_text = data.to_str().unwrap().to_owned();
        let entries = [MountPlan {
            source: shown.to_str().unwrap().into(),
            target: format!("/host{}", shown.display()),
            access: MountAccess::ReadOnly,
            alias: None,
        }];
        let workspace = Path::new("/work/project");
        let mounts = scoped_mounts(
            workspace,
            Some(HostView::new(&entries, None, &data)),
            Path::new("/bin/wefton"),
            true,
            &[],
            workspace,
        )
        .unwrap();
        let top = format!("/host{data_text}/worktrees");
        let at = mounts
            .windows(4)
            .position(|w| w[0] == "--tmpfs" && w[1] == top && w[2] == "--remount-ro" && w[3] == top)
            .unwrap();
        // The ro-bind of the shown entry stands before the cover hides it,
        // and the unmet top gets no cover at all.
        assert!(mounts[..at].contains(&format!("/host{}", shown.display())));
        assert!(
            !mounts
                .iter()
                .any(|arg| arg == &format!("/host{data_text}/agent-state")),
            "{mounts:?}"
        );
        // A bind holding the data folder shows every top at its place.
        let bind = LinuxBind {
            source_identity: data_text.clone(),
            source: data.clone(),
            destination: "/mnt/data".into(),
            access: LinuxMountAccess::ReadOnly,
        };
        let mounts = scoped_mounts(
            workspace,
            Some(HostView::new(&[], None, &data)),
            Path::new("/bin/wefton"),
            true,
            &[&bind],
            workspace,
        )
        .unwrap();
        for top in ["worktrees", "agent-state"] {
            let place = format!("/mnt/data/{top}");
            assert!(
                mounts.windows(4).any(|w| w[0] == "--tmpfs"
                    && w[1] == place
                    && w[2] == "--remount-ro"
                    && w[3] == place),
                "{mounts:?}"
            );
        }
    }

    /// Every shown entry has its bound sockets covered at its own
    /// place, not only the workspace: a socket under a repository outside the
    /// workspace never answers through `/host`.
    #[cfg(target_os = "linux")]
    #[test]
    fn r3_p1_6_shown_entry_outside_workspace_has_its_sockets_covered() {
        use std::os::unix::net::UnixListener;
        let scratch = crate::test_scratch::Scratch::new("host-shownsock").unwrap();
        let lib = scratch.canonicalize().unwrap().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let socket = lib.join("s");
        let _listener = UnixListener::bind(&socket).unwrap();
        let lib = lib.to_str().unwrap().to_owned();
        let entries = [MountPlan {
            source: lib.clone(),
            target: format!("/host{lib}"),
            access: MountAccess::ReadOnly,
            alias: None,
        }];
        let workspace = Path::new("/work/project");
        let mounts = scoped_mounts(
            workspace,
            Some(HostView::new(&entries, None, &std::env::temp_dir())),
            Path::new("/bin/wefton"),
            true,
            &[],
            workspace,
        )
        .unwrap();
        let guest = format!("/host{lib}/s");
        assert!(
            mounts
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/dev/null" && w[2] == guest),
            "the shown socket is covered at its own place: {mounts:?}"
        );
    }

    /// A browser's project view: the folder read-only below the
    /// workspace, covers over the protected paths, and the workspace
    /// itself must not be re-mounted over them afterwards (a fresh
    /// self-bind hides every mount below it, so project files read
    /// failed while space pages worked). The guest proves it: the
    /// pages read, the covers hold.
    #[cfg(target_os = "linux")]
    #[test]
    fn browser_project_view_stays_visible_below_the_workspace() {
        use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};
        let scratch = crate::test_scratch::Scratch::new("browser-view").unwrap();
        let root = scratch.canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("page.html"), "JUNIPER-9274").unwrap();
        std::fs::write(repo.join("sub").join("pic.html"), "SUB-1357").unwrap();
        std::fs::write(repo.join("my page.html"), "SPACED-2468").unwrap();
        std::fs::write(repo.join(".env"), "SECRET-SECRET").unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git").join("key"), "SECRET-KEY").unwrap();
        let space = root.join("space");
        let view = space.join("project");
        let sock = space.join("sock");
        let empty = root.join("empty");
        std::fs::create_dir_all(&view).unwrap();
        std::fs::create_dir_all(&sock).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        let bind = |source: PathBuf, destination: PathBuf, access| LinuxBind {
            source_identity: "test".into(),
            source,
            destination,
            access,
        };
        let binds = [
            bind(sock.clone(), sock, LinuxMountAccess::ReadWrite),
            bind(repo.clone(), view.clone(), LinuxMountAccess::ReadOnly),
            bind(
                PathBuf::from("/dev/null"),
                view.join(".env"),
                LinuxMountAccess::ReadOnly,
            ),
            bind(empty, view.join(".git"), LinuxMountAccess::ReadOnly),
        ];
        let refs: Vec<&LinuxBind> = binds.iter().collect();
        let mounts =
            scoped_mounts(&space, None, Path::new("/bin/true"), true, &refs, &space).unwrap();
        let space_text = space.to_string_lossy().into_owned();
        let view_text = view.to_string_lossy().into_owned();
        let project_at = mounts
            .windows(3)
            .position(|w| w[0] == "--ro-bind" && w[2] == view_text)
            .expect("the project binds below the workspace");
        assert!(
            !mounts[project_at..]
                .windows(3)
                .any(|w| (w[0] == "--bind" || w[0] == "--ro-bind")
                    && w[1] == space_text
                    && w[2] == space_text),
            "no workspace self-bind hides the view afterwards: {mounts:?}"
        );
        let mut argv = mounts;
        argv.push("--".into());
        argv.extend(
            [
                "/bin/sh",
                "-c",
                r#"echo "page=$(cat "$1/project/page.html")"
echo "sub=$(cat "$1/project/sub/pic.html")"
echo "spaced=$(cat "$1/project/my page.html")"
echo "env_bytes=$(cat "$1/project/.env" 2>/dev/null | wc -c | tr -d ' ')"
echo "git_entries=$(ls -A "$1/project/.git" 2>/dev/null | wc -l | tr -d ' ')""#,
                "wefton-probe",
            ]
            .map(str::to_owned),
        );
        argv.push(space_text);
        let output = Command::new("/usr/bin/bwrap")
            .args(argv)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&output.stdout).into_owned();
        let err = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            output.status.success(),
            "the guest reads its view: stdout={out} stderr={err}"
        );
        for line in ["page=JUNIPER-9274", "sub=SUB-1357", "spaced=SPACED-2468"] {
            assert!(
                out.lines().any(|got| got == line),
                "the guest reads it: {out}"
            );
        }
        assert!(
            out.lines().any(|got| got == "env_bytes=0"),
            "the covered file stays unreadable: {out}"
        );
        assert!(
            out.lines().any(|got| got == "git_entries=0"),
            "the covered folder stays empty: {out}"
        );
        assert!(!out.contains("SECRET"), "no secret byte leaves: {out}");
    }

    /// Of `/etc` only the listed entries are there, and the folder is closed.
    #[test]
    fn etc_is_a_list() {
        for over_image in [false, true] {
            let rows = system_binds(over_image, true).unwrap();
            let etc: Vec<_> = rows
                .iter()
                .filter(|row| row.target.starts_with("/etc"))
                .collect();
            assert_eq!(etc[0].action, "--tmpfs");
            assert_eq!(etc[etc.len() - 1].action, "--remount-ro");
            let has = |path: &str| etc.iter().any(|row| row.target == Path::new(path));
            assert!(has("/etc/passwd"));
            for closed in [
                "/etc/shadow",
                "/etc/ssh",
                "/etc/ssl/private",
                "/etc/fstab",
                "/etc/environment",
                "/etc/machine-id",
            ] {
                assert!(!has(closed), "{closed}");
            }
            assert!(
                etc[1..]
                    .iter()
                    .all(|row| row.target != Path::new("/etc") || row.action == "--remount-ro")
            );
        }
    }

    #[test]
    fn red_list_prepared_vendor_npmrc_is_not_covered_on_guest_bind() {
        let scratch = crate::test_scratch::Scratch::new("prepared-npmrc-skip").unwrap();
        let data = scratch.join("data");
        let payload = data.join("prepared-runtimes/xai.grok/1.0.0/payload");
        std::fs::create_dir_all(payload.join("cursor-worker")).unwrap();
        std::fs::write(
            payload.join("cursor-worker/.npmrc"),
            "ignore-scripts=true\n",
        )
        .unwrap();
        std::fs::write(
            data.join("prepared-runtimes/xai.grok/1.0.0/marker.json"),
            r#"{"schema":"4","runtime":"xai.grok","version":"1.0.0","binary_identity":"x","empty":"false","guest_suffix":".grok/runtime/h","verified":"sha256sums:1"}"#,
        )
        .unwrap();
        let workspace = scratch.join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let payload = payload.canonicalize().unwrap();
        let data = data.canonicalize().unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let vendor_npmrc = payload.join("cursor-worker/.npmrc");
        let masks = [MountPlan {
            source: String::new(),
            target: format!("/host{}", vendor_npmrc.display()),
            access: MountAccess::MaskFile,
            alias: None,
        }];
        let destination = PathBuf::from("/var/lib/wefton-state/.grok/runtime/h");
        let bind = LinuxBind {
            source_identity: payload.to_string_lossy().into_owned(),
            source: payload.clone(),
            destination: destination.clone(),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
        };
        let guest_npmrc = destination.join("cursor-worker/.npmrc");
        let view = HostView::new(&masks, Some(&data), &data);
        let helper = Path::new("/bin/wefton");
        let plan = scoped_mounts(
            &workspace,
            Some(view),
            helper,
            false,
            &[&bind],
            Path::new("/work"),
        )
        .unwrap();
        assert!(
            !plan.windows(3).any(|w| {
                w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == guest_npmrc
            }),
            "vendor npmrc inside a verified prepared payload must not be nulled: {plan:?}"
        );
    }

    #[test]
    fn red_list_seat_and_project_npmrc_stay_covered_on_turn_launch() {
        let scratch = crate::test_scratch::Scratch::new("seat-project-npmrc").unwrap();
        let data = scratch.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let workspace = scratch.join("project");
        let state = scratch.join("seat-state");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(workspace.join(".npmrc"), "project-token\n").unwrap();
        std::fs::write(state.join(".npmrc"), "seat-token\n").unwrap();
        let data = data.canonicalize().unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let state = state.canonicalize().unwrap();
        let masks = [
            MountPlan {
                source: String::new(),
                target: format!("/host{}", workspace.join(".npmrc").display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
            MountPlan {
                source: String::new(),
                target: format!("/host{}", state.join(".npmrc").display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
        ];
        let state_guest = PathBuf::from("/var/lib/wefton-state");
        let state_bind = LinuxBind {
            source_identity: state.to_string_lossy().into_owned(),
            source: state.clone(),
            destination: state_guest.clone(),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
        };
        let view = HostView::new(&masks, Some(&data), &data);
        let helper = Path::new("/bin/wefton");
        let plan = scoped_mounts(
            &workspace,
            Some(view),
            helper,
            false,
            &[&state_bind],
            Path::new("/work"),
        )
        .unwrap();
        let guest_project_npmrc = Path::new("/work/.npmrc");
        let guest_seat_npmrc = state_guest.join(".npmrc");
        assert!(
            plan.windows(3).any(|w| {
                w[0] == "--ro-bind"
                    && w[1] == "/dev/null"
                    && Path::new(&w[2]) == guest_project_npmrc
            }),
            "project npmrc must stay covered: {plan:?}"
        );
        assert!(
            plan.windows(3).any(|w| {
                w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == guest_seat_npmrc
            }),
            "seat npmrc outside the payload must stay covered: {plan:?}"
        );
    }

    #[test]
    fn red_list_declared_grok_sign_in_stays_readable_on_state_bind() {
        let scratch = crate::test_scratch::Scratch::new("grok-seat-auth-skip").unwrap();
        let data = scratch.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let workspace = scratch.join("project");
        let state = scratch.join("seat-state");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(state.join(".grok")).unwrap();
        std::fs::write(state.join(".grok/auth.json"), r#"{"token":"seat-sign-in"}"#).unwrap();
        std::fs::write(state.join("auth.json"), "decoy-sign-in\n").unwrap();
        let data = data.canonicalize().unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let state = state.canonicalize().unwrap();
        let masks = [
            MountPlan {
                source: String::new(),
                target: format!("/host{}", state.join(".grok/auth.json").display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
            MountPlan {
                source: String::new(),
                target: format!("/host{}", state.join("auth.json").display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
        ];
        let state_guest = Path::new(wefton_transports::acp_manifest::STATE_DIR);
        let state_bind = LinuxBind {
            source_identity: state.to_string_lossy().into_owned(),
            source: state.clone(),
            destination: state_guest.to_path_buf(),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
        };
        let view = HostView::new(&masks, Some(&data), &data);
        let helper = Path::new("/bin/wefton");
        let plan = scoped_mounts_with_network(
            &workspace,
            Some(view),
            helper,
            false,
            &[&state_bind],
            Path::new("/work"),
            Some("xai.grok"),
            false,
        )
        .unwrap();
        let declared = state_guest.join(".grok/auth.json");
        let decoy = state_guest.join("auth.json");
        assert!(
            !plan.windows(3).any(|w| {
                w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == declared
            }),
            "declared grok sign-in must stay readable: {plan:?}"
        );
        assert!(
            plan.windows(3).any(|w| {
                w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == decoy
            }),
            "other auth.json under state must stay covered: {plan:?}"
        );
    }

    /// The declared Muse copy stays readable on
    /// the `/home/agent` state destination too, never only on the
    /// Codex one (the red list covers `**/auth.json` everywhere).
    #[test]
    fn red_list_declared_muse_sign_in_stays_readable_on_home_agent() {
        let scratch = crate::test_scratch::Scratch::new("muse-seat-auth-skip").unwrap();
        let data = scratch.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let workspace = scratch.join("project");
        let state = scratch.join("seat-state");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(state.join(".config/muse")).unwrap();
        std::fs::write(
            state.join(".config/muse/auth.json"),
            r#"{"token":"seat-sign-in"}"#,
        )
        .unwrap();
        std::fs::write(state.join("auth.json"), "decoy-sign-in\n").unwrap();
        let data = data.canonicalize().unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let state = state.canonicalize().unwrap();
        let masks = [
            MountPlan {
                source: String::new(),
                target: format!("/host{}", state.join(".config/muse/auth.json").display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
            MountPlan {
                source: String::new(),
                target: format!("/host{}", state.join("auth.json").display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
        ];
        let state_guest = Path::new("/home/agent");
        let state_bind = LinuxBind {
            source_identity: state.to_string_lossy().into_owned(),
            source: state.clone(),
            destination: state_guest.to_path_buf(),
            access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadWrite,
        };
        let view = HostView::new(&masks, Some(&data), &data);
        let helper = Path::new("/bin/wefton");
        let plan = scoped_mounts_with_network(
            &workspace,
            Some(view),
            helper,
            false,
            &[&state_bind],
            Path::new("/work"),
            Some("meta.muse"),
            false,
        )
        .unwrap();
        let declared = state_guest.join(".config/muse/auth.json");
        let decoy = state_guest.join("auth.json");
        assert!(
            !plan.windows(3).any(|w| {
                w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == declared
            }),
            "declared muse sign-in must stay readable: {plan:?}"
        );
        assert!(
            plan.windows(3).any(|w| {
                w[0] == "--ro-bind" && w[1] == "/dev/null" && Path::new(&w[2]) == decoy
            }),
            "other auth.json under state must stay covered: {plan:?}"
        );
    }

    #[test]
    fn empty_mask_list_guest_sees_no_host() {
        if !launch_test_prerequisites() {
            return;
        }
        let ws =
            std::env::temp_dir().join(format!("wefton-bwrap-failclosed-{}", std::process::id()));
        std::fs::create_dir(&ws).unwrap();

        let argv = vec![
            "sh".into(),
            "-c".into(),
            "if test -e /host; then touch \"$1/has-host\"; else touch \"$1/no-host\"; fi; sleep 30"
                .into(),
            "sh".into(),
            ws.clone().into_os_string(),
        ];
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match spawn_bwrap(
            &crate::launch_table::Launch::browser(),
            &ws,
            None,
            &argv,
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error)
                if namespace_unavailable(&error.to_string()) || scope_unavailable(&error) =>
            {
                eprintln!("SKIP bubblewrap launch: {error}");
                std::fs::remove_dir_all(ws).unwrap();
                return;
            }
            Err(error) => panic!("bubblewrap launch failed: {error}"),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ws.join("has-host").exists()
            && !ws.join("no-host").exists()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        child.stop().unwrap();
        assert!(
            ws.join("no-host").exists(),
            "empty masks fail closed: the guest sees no /host"
        );
        assert!(
            !ws.join("has-host").exists(),
            "empty masks must not expose /host to the guest"
        );
        assert!(child.child.try_wait().unwrap().is_some());
        std::fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn stop_reports_kill_failure_before_wait_and_retries() {
        let child = Command::new("sh")
            .args(["-c", "trap '' TERM; exec sleep 3600"])
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child = BwrapChild {
            child: wefton_process::reap::Waited::of_new(child),
            stdout: None,
            stderr: None,
            exited: std::cell::Cell::new(false),
            left: None,
            fail_next_kill: std::cell::Cell::new(true),
        };
        let started = Instant::now();
        let error = child.stop().expect_err("injected kill failure reported");
        assert_eq!(error.raw_os_error(), Some(libc::EPERM));
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "kill failure must not block in wait"
        );
        assert!(
            child.child.try_wait().unwrap().is_none(),
            "failed kill preserves the child for retry"
        );
        child.stop().unwrap();
        assert!(child.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn launch_and_stop() {
        if !launch_test_prerequisites() {
            return;
        }
        assert!(!Path::new("/etc/x").exists());
        let ws = std::env::temp_dir().join(format!("wefton-bwrap-test-{}", std::process::id()));
        std::fs::create_dir(&ws).unwrap();
        let argv = vec![
            "sh".into(),
            "-c".into(),
            "test ! -e \"$1/.ssh/secret\" || exit 8; if touch \"$1/.ssh/new\"; then exit 7; fi; touch \"$1/ok\"; touch /etc/x 2>/dev/null && exit 9; sleep 30".into(),
            "sh".into(),
            ws.clone().into_os_string(),
        ];
        let mask = ws.join(".ssh");
        std::fs::create_dir(&mask).unwrap();
        std::fs::write(mask.join("secret"), "secret").unwrap();
        let plan = vec![
            MountPlan {
                source: String::new(),
                target: format!("/host{}", mask.display()),
                access: MountAccess::MaskDirectory,
                alias: None,
            },
            MountPlan {
                source: String::new(),
                target: format!("/host{}/credentials.json", mask.display()),
                access: MountAccess::MaskFile,
                alias: None,
            },
        ];
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match spawn_bwrap(
            &crate::launch_table::Launch::browser(),
            &ws,
            Some(HostView::new(&plan, None, &std::env::temp_dir())),
            &argv,
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error)
                if namespace_unavailable(&error.to_string()) || scope_unavailable(&error) =>
            {
                eprintln!("SKIP bubblewrap launch: {error}");
                std::fs::remove_dir_all(ws).unwrap();
                return;
            }
            Err(error) => panic!("bubblewrap launch failed: {error}"),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ws.join("ok").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = ws.join("ok").exists();
        child.stop().unwrap();
        assert!(started);
        assert!(child.child.try_wait().unwrap().is_some());
        assert!(!Path::new("/etc/x").exists());
        std::fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn masked_directory_rejects_writes() {
        if !launch_test_prerequisites() {
            return;
        }
        let ws = std::env::temp_dir().join(format!("wefton-bwrap-mask-{}", std::process::id()));
        let mask = ws.join(".ssh");
        std::fs::create_dir_all(&mask).unwrap();
        let plan = vec![MountPlan {
            source: String::new(),
            target: format!("/host{}", mask.display()),
            access: MountAccess::MaskDirectory,
            alias: None,
        }];
        let argv = vec![
            "sh".into(),
            "-c".into(),
            "if touch \"$1/.ssh/created\"; then touch \"$1/unexpected\"; fi; touch \"$1/done\"; sleep 30".into(),
            "sh".into(),
            ws.clone().into_os_string(),
        ];
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let mut child = match spawn_bwrap(
            &crate::launch_table::Launch::browser(),
            &ws,
            Some(HostView::new(&plan, None, &std::env::temp_dir())),
            &argv,
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(child) => child,
            Err(error)
                if namespace_unavailable(&error.to_string()) || scope_unavailable(&error) =>
            {
                eprintln!("SKIP bubblewrap launch: {error}");
                std::fs::remove_dir_all(ws).unwrap();
                return;
            }
            Err(error) => panic!("bubblewrap launch failed: {error}"),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ws.join("done").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let done = ws.join("done").exists();
        child.stop().unwrap();
        assert!(done);
        assert!(!ws.join("unexpected").exists());
        assert!(!mask.join("created").exists());
        std::fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn reports_immediate_exit() {
        let mut failed_setup = Command::new("/bin/sh");
        failed_setup.args(["-c", "echo setup-broken >&2; exit 1"]);
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let error = match spawn_command(
            &crate::launch_table::Launch::browser(),
            failed_setup,
            Path::new("/tmp"),
            None,
            &[],
            &[],
            false,
            &filter,
        ) {
            Ok(_) => panic!("setup failure was accepted"),
            Err(error) => error,
        };
        if scope_unavailable(&error) {
            eprintln!("SKIP setup failure probe: {error}");
            return;
        }
        assert!(error.to_string().contains("setup-broken"));
        if Path::new("/usr/bin/bwrap").exists() {
            assert!(
                spawn_bwrap(
                    &crate::launch_table::Launch::browser(),
                    Path::new("/tmp"),
                    None,
                    &["/nonexistent-wefton-executable".into()],
                    ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
                    &filter,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_invalid_mask() {
        let plan = vec![MountPlan {
            source: String::new(),
            target: "/host/../etc".into(),
            access: MountAccess::MaskDirectory,
            alias: None,
        }];
        let filter = crate::bwrap_launch::SealedFilter::create().unwrap();
        let error = match spawn_bwrap(
            &crate::launch_table::Launch::browser(),
            Path::new("/tmp"),
            Some(HostView::new(&plan, None, &std::env::temp_dir())),
            &[],
            ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
            &filter,
        ) {
            Ok(_) => panic!("invalid mask was accepted"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("invalid host view entry"));
        assert!(!namespace_unavailable(&error.to_string()));
    }

    #[test]
    fn stop_kills_process_group() {
        let child = Command::new("sh")
            .args(["-c", "sleep 30 & sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id() as i32;
        let mut child = BwrapChild {
            child: wefton_process::reap::Waited::of_new(child),
            stdout: None,
            stderr: None,
            exited: std::cell::Cell::new(false),
            left: None,
            fail_next_kill: std::cell::Cell::new(false),
        };
        std::thread::sleep(Duration::from_millis(100));
        child.stop().unwrap();
        assert!(child.child.try_wait().unwrap().is_some());
        let output = Command::new("ps")
            .args(["-eo", "pgid=,stat="])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    Some((fields.next()?.parse::<i32>().ok()?, fields.next()?))
                })
                .all(|(group, state)| group != pgid || state.starts_with('Z'))
        );
    }

    #[test]
    fn stop_lets_term_handling_child_exit_cleanly() {
        let child = Command::new("sh")
            .args(["-c", "trap 'exit 0' TERM; sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child = BwrapChild {
            child: wefton_process::reap::Waited::of_new(child),
            stdout: None,
            stderr: None,
            exited: std::cell::Cell::new(false),
            left: None,
            fail_next_kill: std::cell::Cell::new(false),
        };
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        child.stop().unwrap();
        assert!(started.elapsed() < Duration::from_secs(60));
        let status = child.child.try_wait().unwrap().expect("leader reaped");
        assert!(status.success(), "TERM trap exit, not SIGKILL: {status}");
    }

    #[test]
    fn stop_kills_term_ignoring_child_after_grace() {
        let child = Command::new("sh")
            .args(["-c", "trap '' TERM; exec sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let mut child = BwrapChild {
            child: wefton_process::reap::Waited::of_new(child),
            stdout: None,
            stderr: None,
            exited: std::cell::Cell::new(false),
            left: None,
            fail_next_kill: std::cell::Cell::new(false),
        };
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        child.stop().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(180));
        assert!(child.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn drop_reaps_live_child_without_stop() {
        let child = Command::new("sh")
            .args(["-c", "sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        {
            let _owned = BwrapChild {
                child: wefton_process::reap::Waited::of_new(child),
                stdout: None,
                stderr: None,
                exited: std::cell::Cell::new(false),
                left: None,
                fail_next_kill: std::cell::Cell::new(false),
            };
        }
        let gone = (0..100).any(|_| {
            let probe = Command::new("sh")
                .args(["-c", &format!("kill -0 {pid}")])
                .output()
                .unwrap();
            if !probe.status.success() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
            false
        });
        assert!(gone, "dropped BwrapChild {pid} must be reaped");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn spaced_worktree_git_bind_passes_mount_verification() {
        use std::os::unix::fs::symlink;
        use wefton_execution_ports::linux_launch_inputs::{
            LinuxAuthorizedValues, LinuxCredentialProjection,
        };

        // A worktree with a space: the kernel escapes it (\040) in
        // mountinfo, and the writable-mount allowlist must escape the
        // authorized path the same way instead of comparing raw.
        let scratch = crate::test_scratch::Scratch::new("spaced-git-mount").unwrap();
        let host_cwd = scratch.join("w 家/wt");
        std::fs::create_dir_all(&host_cwd).unwrap();
        let proc = scratch.join("proc");
        std::fs::create_dir_all(proc.join("root")).unwrap();
        symlink(&host_cwd, proc.join("root/work")).unwrap();
        let own = super::mountinfo_path(&host_cwd);
        let git = super::mountinfo_path(&host_cwd.join(".git"));
        let table = format!(
            "1 1 0:1 / / ro,relatime - tmpfs tmpfs ro\n\
             2 1 0:2 / /proc ro,nosuid,nodev,noexec,relatime - proc proc rw\n\
             3 1 0:3 / /dev ro,nosuid - tmpfs tmpfs rw,mode=755\n\
             4 1 0:4 / /tmp rw,nosuid,nodev - tmpfs tmpfs rw\n\
             5 1 0:5 /src /work rw,nosuid,nodev - tmpfs tmpfs rw\n\
             6 1 0:5 /src {own} rw,nosuid,nodev - tmpfs tmpfs rw\n\
             7 6 0:5 /src/.git {git} rw,nosuid,nodev - tmpfs tmpfs rw\n",
        );
        std::fs::write(proc.join("mountinfo"), &table).unwrap();
        let authorized = LinuxAuthorizedValues {
            host_cwd,
            runtime_cwd: std::path::PathBuf::from("/work"),
            state_identity: String::new(),
            mounts: Vec::new(),
            credential: LinuxCredentialProjection {
                store_access_ref: String::new(),
                destination: std::path::PathBuf::new(),
                state_link: std::path::PathBuf::new(),
                link_target: std::path::PathBuf::new(),
            },
            launcher_environment: Default::default(),
            runtime_environment: Default::default(),
        };
        let holds =
            || super::mounted_scope(&proc, &authorized, true, false, None, None, None, None, &[]);
        assert!(holds());
        // The turn folder is writable memory; the same place on a disk of
        // the host is no part of a launch.
        for (kind, passes) in [("tmpfs tmpfs", true), ("ext4 /dev/sda2", false)] {
            let turn = format!(
                "8 1 0:8 / {} rw,nosuid,nodev - {kind} rw\n",
                super::TURN_ROOT
            );
            std::fs::write(proc.join("mountinfo"), format!("{table}{turn}")).unwrap();
            assert_eq!(holds(), passes, "{kind}");
        }
    }
}

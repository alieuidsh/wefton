//! The one way to start a sandboxed program of a reviewed runtime.
//!
//! The preparation (first unpack) and the discovery probe differ only
//! in arguments, deadline and which folder is writable: both build
//! their bubblewrap command here, with the same verified bubblewrap,
//! the same held file descriptor handed over inherited on purpose,
//! the same network files (DNS, certificates) as a session. A sign-in
//! file is not a bind: the caller seeds the home it hands over
//! (`login_holder`). No second builder stays: neither caller runs a
//! plain, unsealed start of bubblewrap anymore.
//!
//! The turn session spawns through the supervised launch machinery,
//! which already inherits held descriptors and binds the same network
//! files and sign-in; this builder matches it on all four, so a
//! program prepared or probed here runs exactly as the session will
//! run it.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;

use crate::run_lease_sync::StartGuard;
use crate::sealed_command::SealedCommand;
use wefton_process::process_group::controls::{register, unregister};

/// One reviewed launch: everything the builder needs. Preparation
/// and probe fill this differently; the command below is shared.
pub struct ReviewedLaunch<'a> {
    /// Verified bubblewrap: the executable values' recorded wrapper
    /// for preparation, the recorded sandbox wrapper for the probe.
    pub bwrap: &'a Path,
    /// The program: a plain path, or a held `/proc/self/fd/N` path
    /// from the executable owner. The builder re-opens it and holds
    /// the duplicate close-on-exec, named in the spawn controls, so
    /// no unrelated spawn in this process can inherit it.
    pub binary: &'a Path,
    /// Guest path of the program (an argument like any other).
    pub guest_exe: &'a str,
    /// Program arguments after `--`.
    pub argv: &'a [&'a str],
    /// Extra guest environment (`--setenv` pairs).
    pub env: &'a [(&'a str, &'a str)],
    /// Writable sandbox home: a bound dir, or a tmpfs when `None`.
    pub home_src: Option<&'a Path>,
    /// Guest home (also the initial `HOME`).
    pub home_guest: &'a str,
    /// Writable work dir at `/work`, when the launch needs one.
    pub work_src: Option<&'a Path>,
    /// Guest working dir (`--chdir`).
    pub chdir: &'a str,
    /// Prepared payload: `(store source, guest path below the home)`.
    pub payload: Option<(&'a Path, &'a Path)>,
    /// With network: the guest shares the host network namespace and
    /// gets DNS plus certificates. Without: an empty network
    /// namespace, same files bound (harmless, identical).
    pub networked: bool,
}

/// Keeps the binary descriptor registered across the spawn that
/// needs it. Hold it until the child is spawned, then drop it: the
/// unregister (and the close) runs here, never in the child.
struct SpawnGuard {
    number: RawFd,
    control: Option<wefton_execution_ports::process::ControlFdRef>,
}

impl Drop for SpawnGuard {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            unregister(&control);
        }
    }
}

/// Duplicate `fd` close-on-exec, numbered at 3 or above so the
/// child's stdio setup can never clobber it. The spawn clears
/// close-on-exec on the number (directly below, or through the
/// named control on the transport path); until then no spawn in
/// this process inherits it.
#[allow(unsafe_code)]
fn dup_numbered_cloexec(fd: RawFd) -> std::io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC only duplicates the valid descriptor;
    // the new number is owned from here on.
    let duped = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if duped < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: duped is a fresh owned descriptor by the call above.
    Ok(unsafe { OwnedFd::from_raw_fd(duped) })
}

/// A reviewed sandbox start with its scope: the scope-wrapped
/// command to spawn, the seal that armed it, and the inherited
/// binary descriptor. The seal and the guard stay alive until the
/// spawn returned. This is the one public way to start a reviewed
/// sandbox, and the only start it offers is the scoped one: the
/// plain command below stays inside (no `Deref` to it either), and
/// stdio, the working directory and the few other settings go
/// through the named methods.
///
/// ```compile_fail
/// // The plain command stays inside: there is no way to start it.
/// let scoped: Option<
///     wefton_isolation_backends::reviewed_sandbox::ScopedReviewedCommand,
/// > = None;
/// let _ = scoped.unwrap().sealed;
/// ```
pub struct ScopedReviewedCommand {
    /// The systemd scope around the sealed bubblewrap argv, filter
    /// armed. Stdio is left for the caller: preparation pipes it for
    /// the trigger dialogue, the probe decomposes program, args and
    /// env for the transport (which spawns with its own stdio).
    command: std::process::Command,
    /// The sealed inner command: lends the filter file and names the
    /// bubblewrap argv the launch list admits. Never handed out: the
    /// only start is [`ScopedReviewedCommand::spawn`], below the scope.
    sealed: SealedCommand,
    /// Keeps the binary descriptor registered across the spawn.
    guard: SpawnGuard,
    /// systemd confirmed the scope around the command. A stand-in
    /// scope builds argv for inspection, but its launch never spawns.
    confirmed: bool,
}

impl ScopedReviewedCommand {
    /// Name the stdin of the scoped start.
    pub fn stdin(&mut self, stdio: std::process::Stdio) -> &mut Self {
        self.command.stdin(stdio);
        self
    }

    /// Name the stdout of the scoped start.
    pub fn stdout(&mut self, stdio: std::process::Stdio) -> &mut Self {
        self.command.stdout(stdio);
        self
    }

    /// Name the stderr of the scoped start.
    pub fn stderr(&mut self, stdio: std::process::Stdio) -> &mut Self {
        self.command.stderr(stdio);
        self
    }

    /// Name the working directory of the scoped start.
    pub fn current_dir(&mut self, dir: &Path) -> &mut Self {
        self.command.current_dir(dir);
        self
    }

    /// The one start: spawn the scope-wrapped command. The seal and
    /// the registered descriptor stay alive across the spawn; the
    /// registration (and the descriptor) drops once the child holds
    /// its own copy. A failed spawn keeps everything for a retry. A
    /// stand-in scope never spawns: systemd confirmed nothing.
    pub fn spawn(&mut self) -> std::io::Result<wefton_process::reap::Waited> {
        if !self.confirmed {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "reviewed sandbox refused: the scope was never confirmed",
            ));
        }
        let child = wefton_process::reap::Waited::spawn(&mut self.command)?;
        if let Some(control) = self.guard.control.take() {
            unregister(&control);
        }
        Ok(child)
    }

    /// Whether the product syscall filter was armed on the inner
    /// command: without one the start must be refused, never run.
    pub fn is_sealed(&self) -> bool {
        self.sealed.is_sealed()
    }

    /// The scoped start, read-only: program, arguments, environment
    /// and working directory for checks and transports. A shared
    /// reference starts nothing.
    pub fn as_scoped_command(&self) -> &std::process::Command {
        &self.command
    }

    /// Admit the inner bubblewrap options through the launch list:
    /// the list reads them here, without the scope prefix around
    /// them, and they are never handed out.
    pub fn admit(&self, table: &crate::launch_table::Launch) -> std::io::Result<()> {
        let options: Vec<&std::ffi::OsStr> = self.sealed.get_args().collect();
        table.admit(&options)
    }

    /// The inner bubblewrap program, read-only. Tests only: the
    /// launch list reads the options through [`Self::admit`], and no
    /// production caller decomposes the start.
    #[cfg(test)]
    pub fn sealed_program(&self) -> &std::ffi::OsStr {
        self.sealed.get_program()
    }

    /// The inner bubblewrap arguments, read-only. Tests only, like
    /// the program above.
    #[cfg(test)]
    pub fn sealed_args(&self) -> Vec<std::ffi::OsString> {
        self.sealed.get_args().map(|arg| arg.to_owned()).collect()
    }

    /// The same inheritance for a spawn request built from the
    /// decomposed scoped command: the lent filter plus the binary
    /// descriptor, each named, close-on-exec until the spawn.
    pub fn seal_controls(&self) -> wefton_execution_ports::process::SpawnControls {
        use wefton_execution_ports::process::{ControlFdPurpose, InheritedFd};
        let mut controls = self.sealed.controls();
        if let Some(control) = &self.guard.control {
            controls.inherited_fds.push(InheritedFd {
                target: self.guard.number as u32,
                source: control.clone(),
                purpose: ControlFdPurpose::ReviewedBinary,
            });
        }
        controls
    }

    /// Inherit the filter in a command rebuilt from the scoped one (a
    /// bounded run takes program and arguments apart, which drops the
    /// inheritance).
    pub fn arm_seal(&self, command: &mut std::process::Command) {
        self.sealed.arm(command);
    }
}

/// Build the sandbox command in `scope`: the plain command below,
/// wrapped in the scope with the product syscall filter armed. The
/// preparation and the discovery probe both start here, so every
/// reviewed sandbox runs with limits. The scope must be confirmed
/// (detection ran): a stand-in builds, but its launch never spawns.
/// The caller holds the install's shared lock: the guard travels in,
/// like into the plain builder below.
pub fn command_scoped(
    launch: &ReviewedLaunch<'_>,
    scope: &crate::bwrap_launch::Scope,
    guard: &StartGuard,
) -> std::io::Result<ScopedReviewedCommand> {
    let (sealed, spawn_guard) = command(launch, guard)?;
    let mut wrapped = scope.wrap_sealed_command(&sealed);
    // After the wrap (which rebuilds the command): the spawn clears
    // close-on-exec on the binary number, like the filter's own arm.
    let number = spawn_guard.number;
    // SAFETY: fcntl touches only the registered number and is
    // async-signal-safe.
    #[allow(unsafe_code)]
    unsafe {
        wrapped.pre_exec(move || {
            if libc::fcntl(number, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(ScopedReviewedCommand {
        command: wrapped,
        sealed,
        guard: spawn_guard,
        confirmed: scope.confirmed(),
    })
}

/// Build the sandbox command. The binary is opened (a held fd path
/// opens its target) and held close-on-exec in the fd registry; the
/// guard must outlive the spawn. Private: callers start the scoped
/// form above, never this plain command. Stdio is left for the
/// caller: preparation pipes it for the trigger dialogue, the probe
/// hands program, args and env to the transport (which spawns with
/// its own stdio).
///
/// Takes the install's [`StartGuard`]: only a caller that holds the
/// shared lock (from the one door) can build this command.
fn command(
    launch: &ReviewedLaunch<'_>,
    _guard: &StartGuard,
) -> std::io::Result<(SealedCommand, SpawnGuard)> {
    let file = std::fs::File::open(launch.binary)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "runtime binary is not a file",
        ));
    }
    let held = dup_numbered_cloexec(file.as_raw_fd())?;
    let fd_number = held.as_raw_fd();
    let control = register(held)?;
    // Sealed: the key calls are filtered, as in every sandbox.
    let mut command = SealedCommand::bwrap(launch.bwrap, launch.networked);
    command.args(["--clearenv", "--setenv", "PATH", "/usr/bin:/bin"]);
    // The same system mounts as the turn launch (symlink-aware), then
    // DNS and certificates like the session: a probe without them can
    // neither resolve nor verify, while an isolated preparation
    // carries no resolver socket by construction.
    crate::bwrap_launch::append_system_binds(&mut command, !launch.networked)?;
    crate::bwrap_launch::network_files::bind(&mut command)?;
    command.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    match launch.home_src {
        Some(src) => {
            command.arg("--bind").arg(src).arg(launch.home_guest);
        }
        None => {
            command.arg("--tmpfs").arg(launch.home_guest);
        }
    }
    if let Some(work) = launch.work_src {
        command.arg("--bind").arg(work).arg("/work");
    }
    command.arg("--chdir").arg(launch.chdir);
    command.arg("--setenv").arg("HOME").arg(launch.home_guest);
    if let Some((store, guest)) = launch.payload {
        command
            .arg("--ro-bind")
            .arg(store)
            .arg(Path::new(launch.home_guest).join(guest));
    }
    for (key, value) in launch.env {
        command.arg("--setenv").arg(key).arg(value);
    }
    // A networked probe shares the host network: on a scoping kernel
    // it runs behind the Landlock helper like a shared-network turn,
    // or the command is refused, never started unscoped.
    let scoped = launch.networked && super::desktop_launch::landlock_scoping_available();
    let helper = scoped
        .then(super::self_executable::self_executable)
        .transpose()?;
    if let Some(helper) = &helper {
        command
            .arg("--ro-bind")
            .arg(helper)
            .arg(super::desktop_launch::SHARED_NETWORK_HELPER_GUEST);
    }
    let mut guest = vec![launch.guest_exe.to_owned()];
    guest.extend(launch.argv.iter().map(|arg| (*arg).to_owned()));
    if helper.is_some() {
        guest = super::desktop_launch::wrap_shared_network_runtime(
            std::path::Path::new(super::desktop_launch::SHARED_NETWORK_HELPER_GUEST),
            guest,
            false,
        )
        .map_err(std::io::Error::other)?;
    }
    command
        .arg("--ro-bind")
        .arg(format!("/proc/self/fd/{fd_number}"))
        .arg(launch.guest_exe)
        .arg("--")
        .args(guest)
        .env_clear();
    Ok((
        command,
        SpawnGuard {
            number: fd_number,
            control: Some(control),
        },
    ))
}

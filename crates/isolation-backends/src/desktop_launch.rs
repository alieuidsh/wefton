//! Desktop launch plan for session sandboxes.
//!
//! The display server runs inside the agent's own sandbox as an ordinary
//! process. The host decides once per launch, from the launch record
//! (`<data dir>/context.json`) and the machine's desktop programs, what
//! the sandbox gets, records the decision with its reason, and never
//! derives it again:
//!
//! - programs present + usable network posture, for a write role with a
//!   worker CLI: a private `/tmp/.X11-unix`, a private runtime dir and a
//!   read-only `enabled` marker;
//! - programs present + shared network + no Landlock abstract scoping:
//!   only a read-only `refused` marker, so the in-sandbox worker refuses
//!   with the reason instead of running unisolated;
//! - anything else (missing programs, any other role, a missing record, a
//!   link, an unreadable file, an unknown shape): no marker and no
//!   folder, and the reason recorded.
//!
//! The live launch (`linux_exec`) calls [`plan_for`] + [`append_mounts`] +
//! [`wrap_runtime`]; [`read_session_display`] serves the recorded decision
//! back to host status.
#[cfg(target_os = "linux")]
use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Guest runtime dir for the in-sandbox display (created by the host at
/// launch for enabled sandboxes only; the worker keeps its session state
/// there). Mirrored in `wefton_desktop` (`RUNTIME_DIR` there).
pub const RUNTIME_DIR: &str = "/tmp/wefton-desktop";
/// Guest X11 socket dir (private `/tmp` per sandbox).
pub const X11_DIR: &str = "/tmp/.X11-unix";
/// Guest dir holding the desktop mode markers: read-only `/dev/null` binds
/// the worker verifies as mounts, never plain files in writable `/tmp`.
/// Mirrored in `wefton_desktop` (`MODE_DIR` there).
pub const MODE_DIR: &str = "/run/wefton-desktop";
/// Marker below [`MODE_DIR`] meaning the sandbox holds a display.
pub const ENABLED_MARKER: &str = "enabled";
/// Marker below [`MODE_DIR`] meaning desktop was refused for a missing
/// isolation primitive (shared network without Landlock scoping).
pub const REFUSED_MARKER: &str = "refused";
/// Display number the launch presets for an enabled sandbox. The X11 dir
/// is sandbox-private and empty at launch, so the number is always free
/// when the turn starts; `wefton desktop start` takes it unless `--display`
/// names another. Mirrored in `wefton_desktop` (the default it reads from
/// [`DISPLAY_NUMBER_ENV`]).
pub const DISPLAY_NUMBER: u32 = 10;
/// Guest variable naming the preset display number. Read by the engine as
/// the default display only; never the person's DISPLAY, which `--clearenv`
/// keeps out of the sandbox.
pub const DISPLAY_NUMBER_ENV: &str = "WEFTON_DESKTOP_DISPLAY";
/// Guest Xauthority path: fixed, so plain programs find the cookie by
/// environment from the first command of the turn; the file itself appears
/// with `wefton desktop start`.
pub const XAUTHORITY_GUEST: &str = "/tmp/wefton-desktop/Xauthority";
/// Guest session-bus address: the fixed socket path, so plain programs
/// find the bus (and through it, accessibility) by environment; the socket
/// itself appears with `wefton desktop start`. No guid: clients connect by
/// path alone.
pub const BUS_ADDRESS_GUEST: &str = "unix:path=/tmp/wefton-desktop/run/bus.sock";
/// Re-entry flag: this executable restricts itself with Landlock and execs
/// the rest of its argv as the guest (guest PID 1 for desktop launches on
/// shared network). No `--` separator: bwrap controls splice before the last
/// `--`, so a second one would misplace them into the helper's argv.
pub const LANDLOCK_EXEC_FLAG: &str = "--wefton-landlock-exec";
/// Guest path of the Landlock helper in every shared-network sandbox
/// that is not a turn (usage, tier-2, relay, browser, reviewed
/// probe, login probe): the host binds this executable there
/// read-only and the guest argv starts with it plus the flag above.
/// A fixed path under the sandbox-private /tmp, so the guest learns
/// neither the host's install path nor any spelling of it; the
/// read-only bind cannot be replaced from inside.
pub const SHARED_NETWORK_HELPER_GUEST: &str = "/tmp/wefton-landlock-helper";
/// Test-only override (same shape as `WEFTON_TEST_FORCE_NO_NEST`): when set
/// to `1`, the Landlock probe reports unavailable, so the refused-marker
/// path is testable on kernels that have scoping. Compiled in only for
/// unit tests and the `test-runtime` feature (which release builds
/// refuse); production builds always run the real probe.
#[cfg(any(test, feature = "test-runtime"))]
pub const FORCE_NO_LANDLOCK_ENV: &str = "WEFTON_TEST_FORCE_NO_LANDLOCK";

/// Counter for unique record temp names: pid plus this, so two launches
/// in one space never share a temp file.
static RECORD_TMP_NEXT: AtomicU64 = AtomicU64::new(0);

/// What a sandbox launch gets for desktop. There is no unknown: every
/// launch either enables the display or leaves its folders and marker out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopLaunch {
    /// No display: no marker, no dirs. Covers every non-desktop
    /// case, including every launch-record read error.
    Disabled,
    /// Shared network without Landlock scoping: the refused marker.
    RefusedNeedsIsolation,
    /// Usable: X11 dir, runtime dir and the enabled marker.
    Enabled,
}

/// The launch-time display decision and why. The host decides once per
/// launch ([`plan_for`]) and records both in the session record; status
/// and the `desktop` command read the record back, never the launch
/// inputs again. The reason is a stable snake-case token (`status` shows
/// it): `desktop_allowed`, `context_not_found`, `context_unreadable`,
/// `context_not_regular`, `context_bad_shape`, `desktop_packages_missing`,
/// `role_no_display`, `helper_unusable`, `shared_network_no_scoping`.
/// There is no variant to choose: the display is there when the machine
/// has the desktop's system programs, and missing otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopDecision {
    pub plan: DesktopLaunch,
    pub reason: &'static str,
}

/// The status word for a decision: allowed, disabled, or refused.
pub fn decision_name(decision: DesktopLaunch) -> &'static str {
    match decision {
        DesktopLaunch::Enabled => "allowed",
        DesktopLaunch::Disabled => "disabled",
        DesktopLaunch::RefusedNeedsIsolation => "refused",
    }
}

/// Whether the launched role may hold a display: `worker` or `engineer`,
/// with write access, and with a worker CLI. The CLI side reuses the
/// launch table's own endpoint rule — the same predicate the production
/// launch mounts the CLI by — so the live launch and the predictor (which
/// never sees the mount) agree. Every other role (read-only workers
/// included) gets none, even when the programs are there.
fn role_gets_display(role: &str, work_access: &str) -> bool {
    matches!(role, "worker" | "engineer")
        && work_access == "rw"
        && super::launch_table::endpoint_for(super::launch_table::LaunchPath::LinuxAgent, role)
}

/// Upper bound for the launch record read: setup caps the same file at
/// 64 KiB, so a larger `context.json` is foreign and unusable.
const CONTEXT_JSON_CAP: u64 = wefton_contracts::setup_context::MAX_BYTES as u64;

/// Decide the desktop launch from the space's launch record, the
/// machine's desktop programs, the launched role and access, the network
/// posture, and the re-entry helper path. This is the one launch-time
/// read of `<data_dir>/context.json`; every error on that way (not
/// found, a link, unreadable, unknown shape) means no display with the
/// reason recorded. No stored variant is read: the display is there when
/// the machine has the desktop's system programs. A space on a shared
/// network whose sandbox cannot be scoped (no Landlock, or an unusable
/// helper path) is [`DesktopLaunch::RefusedNeedsIsolation`]: without
/// Landlock the session still runs as before and only the display
/// refuses with the reason; with an unusable helper on a scoping kernel
/// the turn itself is refused at wrap time
/// ([`wrap_shared_network_runtime`]), never started unscoped.
pub fn plan_for(
    data_dir: &Path,
    role: &str,
    work_access: &str,
    isolated_network: bool,
    helper: &Path,
) -> DesktopDecision {
    plan_for_with(
        data_dir,
        role,
        work_access,
        isolated_network,
        helper,
        wefton_desktop::packages::present_probe,
    )
}

/// [`plan_for`] with the program probe injected, so tests pin the machine
/// half of the decision without the host's programs. `present` answers
/// whether one fixed path holds a program.
pub fn plan_for_with(
    data_dir: &Path,
    role: &str,
    work_access: &str,
    isolated_network: bool,
    helper: &Path,
    present: impl Fn(&Path) -> bool,
) -> DesktopDecision {
    if let Err(reason) = launch_record_present(data_dir) {
        return DesktopDecision {
            plan: DesktopLaunch::Disabled,
            reason,
        };
    }
    if !wefton_desktop::packages::missing_with(&present).is_empty() {
        return DesktopDecision {
            plan: DesktopLaunch::Disabled,
            reason: "desktop_packages_missing",
        };
    }
    if !role_gets_display(role, work_access) {
        return DesktopDecision {
            plan: DesktopLaunch::Disabled,
            reason: "role_no_display",
        };
    }
    if !isolated_network {
        if !helper_usable(helper) {
            return DesktopDecision {
                plan: DesktopLaunch::RefusedNeedsIsolation,
                reason: "helper_unusable",
            };
        }
        if !landlock_scoping_available() {
            return DesktopDecision {
                plan: DesktopLaunch::RefusedNeedsIsolation,
                reason: "shared_network_no_scoping",
            };
        }
    }
    DesktopDecision {
        plan: DesktopLaunch::Enabled,
        reason: "desktop_allowed",
    }
}

/// The helper path can travel as a guest argv word.
fn helper_usable(helper: &Path) -> bool {
    helper
        .to_str()
        .is_some_and(|text| !text.is_empty() && !text.contains('\0'))
}

/// Read the launch record once: `Ok(())` for a well-formed record,
/// `Err(reason)` for every read error (fail closed). The bounded
/// regular-file read never follows a substituted link and never blocks
/// on a special file, so a symlink, a directory, or a fifo named
/// `context.json` is `context_not_regular`. No stored variant is read:
/// any record with an `answers` object passes, and the machine's
/// programs decide the rest.
fn launch_record_present(data_dir: &Path) -> Result<(), &'static str> {
    use wefton_foundation::fs_probe::{
        RegularFileReadError, path_is_absent, read_regular_file_bounded,
    };
    let path = data_dir.join("context.json");
    if path_is_absent(&path) {
        return Err("context_not_found");
    }
    let bytes = match read_regular_file_bounded(&path, CONTEXT_JSON_CAP) {
        Ok(bytes) => bytes,
        Err(RegularFileReadError::NotRegularFile) => return Err("context_not_regular"),
        Err(_) => return Err("context_unreadable"),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => return Err("context_bad_shape"),
    };
    match value.get("answers") {
        Some(serde_json::Value::Object(_)) => Ok(()),
        _ => Err("context_bad_shape"),
    }
}

/// Append the desktop mount args for `plan`: markers, then dirs. Without a
/// display there is no X11 folder, no runtime folder and no enabled marker,
/// and wefton's desktop commands refuse without that marker. This speaks of the
/// display wefton makes; `Xvfb` and its helpers are ordinary programs, and a
/// private one shows only itself. The person's display is kept out by the
/// network rules, not by which programs are there. Appended last by
/// every caller so the live launch and the predictor agree byte for byte.
pub fn append_mounts(mounts: &mut Vec<String>, plan: DesktopLaunch) {
    match plan {
        DesktopLaunch::Disabled => {}
        DesktopLaunch::RefusedNeedsIsolation => push_marker(mounts, REFUSED_MARKER),
        DesktopLaunch::Enabled => {
            push_marker(mounts, ENABLED_MARKER);
            push_dir(mounts, X11_DIR, "1777");
            push_dir(mounts, RUNTIME_DIR, "0700");
        }
    }
}

/// Append the desktop `--setenv` words for `plan` to a `--clearenv` bwrap
/// argv, after the caller's own environment: while the turn's display is up,
/// every plain command of the turn (`python3 form.py`, no `wefton desktop`
/// wrapper) lands on it, with the cookie, the session bus, and the X11
/// toolkit backend from the environment. Anything but Enabled appends
/// nothing, so the person's display and another worker's stay unreachable
/// by construction. `WAYLAND_DISPLAY` needs no unset: `--clearenv` leaves
/// it absent.
pub fn append_env(argv: &mut Vec<String>, plan: DesktopLaunch) {
    if plan != DesktopLaunch::Enabled {
        return;
    }
    for (name, value) in [
        ("DISPLAY", format!(":{DISPLAY_NUMBER}")),
        ("XAUTHORITY", XAUTHORITY_GUEST.to_owned()),
        ("DBUS_SESSION_BUS_ADDRESS", BUS_ADDRESS_GUEST.to_owned()),
        ("GDK_BACKEND", "x11".to_owned()),
        (DISPLAY_NUMBER_ENV, DISPLAY_NUMBER.to_string()),
    ] {
        argv.extend(["--setenv".to_owned(), name.to_owned(), value]);
    }
}

/// LibreOffice's host folders shown read-only in desktop turns only.
/// LibreOffice's `/usr` tree links into `/etc/libreoffice` (the registry
/// `main.xcd`, `psprint.conf`); the sandbox shows `/usr` but seals `/etc`,
/// so without this the office cannot start ("its required registry file
/// is inaccessible"). `/var` stays out: its LibreOffice folders are
/// caches the office rebuilds, tried without first. One fixed list: no
/// general `/etc`, no pattern, nothing chosen by a project or an agent.
pub(crate) const LIBREOFFICE_SYSTEM_DIRS: [&str; 1] = ["/etc/libreoffice"];

/// Whether host `dir` may be shown read-only in a desktop turn: it must
/// exist as a real directory (never a link), owned by root, and not
/// writable by others. Missing or closed reads as unusable, never as an
/// error. The launch binds by path after this check, like every other
/// system bind: only a host `/etc` writer could swap the folder between
/// the check and the bind, and that writer owns the sandbox already.
pub(crate) fn libreoffice_dir_usable(dir: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        meta.is_dir() && meta.uid() == 0 && meta.mode() & 0o002 == 0
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        false
    }
}

/// Insert the LibreOffice read-only binds into turn `mounts`: one
/// `--ro-bind-try` row per usable [`LIBREOFFICE_SYSTEM_DIRS`] entry, ahead
/// of the `/etc` seal (`--remount-ro /etc`). Anything but
/// [`DesktopLaunch::Enabled`] inserts nothing, and so does a missing seal
/// anchor (fail closed: the office then fails as before, instead of
/// failing the whole launch). The rows must precede the seal: bubblewrap
/// creates the destination and cannot under a sealed `/etc` (a later row
/// fails the entire sandbox). Links inside the bound folder resolve in
/// the sandbox, so one leading elsewhere stays unreadable.
pub fn insert_libreoffice_mounts(mounts: &mut Vec<String>, plan: DesktopLaunch) {
    insert_libreoffice_mounts_with(mounts, plan, libreoffice_dir_usable);
}

/// [`insert_libreoffice_mounts`] with the usability probe injected, so
/// tests pin both shapes without the host's folders.
pub fn insert_libreoffice_mounts_with(
    mounts: &mut Vec<String>,
    plan: DesktopLaunch,
    usable: impl Fn(&Path) -> bool,
) {
    if plan != DesktopLaunch::Enabled {
        return;
    }
    let mut rows: Vec<String> = Vec::new();
    for dir in LIBREOFFICE_SYSTEM_DIRS {
        if usable(Path::new(dir)) {
            rows.extend(["--ro-bind-try".to_owned(), dir.to_owned(), dir.to_owned()]);
        }
    }
    if rows.is_empty() {
        return;
    }
    let Some(at) = mounts
        .windows(2)
        .position(|w| w[0] == "--remount-ro" && w[1] == "/etc")
    else {
        return;
    };
    mounts.splice(at..at, rows);
}

/// The read-only mode marker: a `/dev/null` bind bwrap creates (parents
/// included) that the guest can neither write, remove, nor move without
/// mount privileges — and the worker only trusts it as a read-only mount.
fn push_marker(mounts: &mut Vec<String>, marker: &str) {
    mounts.extend([
        "--ro-bind".to_owned(),
        "/dev/null".to_owned(),
        format!("{MODE_DIR}/{marker}"),
    ]);
}

fn push_dir(mounts: &mut Vec<String>, dir: &str, mode: &str) {
    mounts.extend([
        "--dir".to_owned(),
        dir.to_owned(),
        "--chmod".to_owned(),
        mode.to_owned(),
        dir.to_owned(),
    ]);
}

/// Wrap the guest runtime argv with the Landlock self-restriction helper when
/// the plan needs whole-sandbox abstract-socket scoping (desktop on a shared
/// network; an isolated network already scopes abstract sockets by namespace).
/// `helper` is the in-sandbox path of this executable (ro-bound by the launch
/// itself). Returns the argv unchanged for every other shape; the helper-path
/// check repeats [`plan_for`]'s (which already refused the unusable shape),
/// so a wrap here always succeeds into the exec below.
pub fn wrap_runtime(
    helper: &Path,
    runtime: Vec<String>,
    plan: DesktopLaunch,
    isolated_network: bool,
) -> Vec<String> {
    if plan != DesktopLaunch::Enabled || isolated_network || !helper_usable(helper) {
        return runtime;
    }
    wrap_with_helper(helper, runtime)
}

/// Wrap the guest runtime argv with the Landlock self-restriction helper for
/// every turn on a shared network: from inside, only abstract sockets made
/// inside the turn stay reachable. An isolated network already scopes
/// abstract sockets by namespace, and a kernel without scoping leaves the
/// argv unchanged, so older kernels run exactly as before. Idempotent: argv
/// already scoped (for example by [`wrap_runtime`] above) is returned
/// unchanged. Fail closed: where the kernel can scope, a turn that cannot
/// be wrapped (an unusable helper path) is refused with its reason, never
/// started unscoped.
pub fn wrap_shared_network_runtime(
    helper: &Path,
    runtime: Vec<String>,
    isolated_network: bool,
) -> Result<Vec<String>, &'static str> {
    if isolated_network || !landlock_scoping_available() {
        return Ok(runtime);
    }
    if !helper_usable(helper) {
        return Err("shared_network_helper_unusable");
    }
    Ok(wrap_with_helper(helper, runtime))
}

/// Scope one assembled shared-network bwrap argv (words before
/// `--`, guest after) to the sandbox's own abstract sockets: bind
/// this executable read-only at [`SHARED_NETWORK_HELPER_GUEST`] and
/// start the guest behind it. On a kernel without scoping this is a
/// no-op (older kernels run exactly as before, like turns);
/// otherwise `Err` refuses the launch, never starts it unscoped.
pub fn scope_shared_network_argv(args: &mut Vec<String>) -> Result<(), &'static str> {
    use std::path::Path;
    if !landlock_scoping_available() {
        return Ok(());
    }
    let helper =
        super::self_executable::self_executable().map_err(|_| "shared_network_helper_unusable")?;
    let separator = args
        .iter()
        .position(|word| word == "--")
        .ok_or("missing separator")?;
    let host = helper.to_str().ok_or("shared_network_helper_unusable")?;
    args.splice(
        separator..separator,
        [
            "--ro-bind".to_owned(),
            host.to_owned(),
            SHARED_NETWORK_HELPER_GUEST.to_owned(),
        ],
    );
    let guest = args.split_off(separator + 3);
    let (_, guest) = guest.split_first().ok_or("missing separator")?;
    let wrapped = wrap_shared_network_runtime(
        Path::new(SHARED_NETWORK_HELPER_GUEST),
        guest.to_vec(),
        false,
    )?;
    args.extend(std::iter::once("--".to_owned()).chain(wrapped));
    Ok(())
}

/// Prepend the self-restriction helper argv, unless already present.
fn wrap_with_helper(helper: &Path, runtime: Vec<String>) -> Vec<String> {
    let helper = helper.to_str().unwrap_or_default();
    if runtime.len() >= 2 && runtime[0] == helper && runtime[1] == LANDLOCK_EXEC_FLAG {
        return runtime;
    }
    let mut wrapped = Vec::with_capacity(runtime.len() + 2);
    wrapped.push(helper.to_owned());
    wrapped.push(LANDLOCK_EXEC_FLAG.to_owned());
    wrapped.extend(runtime);
    wrapped
}

/// Whether this kernel enforces Landlock abstract-Unix-socket scoping: the kernel's
/// Landlock ABI (asked without a file descriptor, once per process start) must cover
/// abstract-socket scoping. Pure probe (no fd, no state, no restriction); off Linux always
/// false. Doctor and the launch both ask this one function, so they cannot say different
/// things.
pub fn landlock_scoping_available() -> bool {
    #[cfg(any(test, feature = "test-runtime"))]
    if std::env::var_os(FORCE_NO_LANDLOCK_ENV).is_some_and(|value| value == "1") {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        static SCOPING: OnceLock<bool> = OnceLock::new();
        *SCOPING.get_or_init(|| kernel_landlock_abi() >= LANDLOCK_ABI_ABSTRACT_SCOPE)
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// `LANDLOCK_CREATE_RULESET_VERSION` (`linux/landlock.h`): with this flag the syscall
/// returns the kernel's Landlock ABI version and creates nothing, so the probe needs no
/// file descriptor and descriptor exhaustion cannot skew it.
#[cfg(target_os = "linux")]
const LANDLOCK_CREATE_RULESET_VERSION: libc::c_ulong = 1;

/// First Landlock ABI with `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET` (Linux 6.12): a kernel
/// at or above it scopes abstract sockets.
#[cfg(target_os = "linux")]
const LANDLOCK_ABI_ABSTRACT_SCOPE: libc::c_long = 6;

/// The kernel's Landlock ABI version, or a negative number when Landlock answers nothing
/// (old kernel, seccomp): fd-free, so exhaustion cannot skew it.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn kernel_landlock_abi() -> libc::c_long {
    // SAFETY: version query: the attr pointer is ignored and no ruleset is created;
    // returns the ABI version or -1.
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<LandlockRulesetAttr>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET` (`linux/landlock.h`): a restricted
/// process cannot connect to abstract Unix sockets outside its own domain.
#[cfg(target_os = "linux")]
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;

/// Create the scoping ruleset, returning its fd. `None` on any failure
/// (old kernel, seccomp, exhaustion): the exec path refuses the turn with
/// its reason instead of running it unscoped.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn create_scoped_ruleset() -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let attr = LandlockRulesetAttr {
        handled_access_fs: 0,
        handled_access_net: 0,
        scoped: SCOPE_ABSTRACT_UNIX_SOCKET,
    };
    // SAFETY: direct syscall with a valid attr pointer and size; returns an
    // owned fd or -1.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr as *const LandlockRulesetAttr,
            std::mem::size_of::<LandlockRulesetAttr>(),
            0,
        )
    };
    if fd < 0 {
        return None;
    }
    Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) })
}

/// Restrict this process to its own abstract-socket domain (plus the
/// required `no_new_privs`, which an agent sandbox already implies).
/// Returns `false` on any failure instead of restricting partially.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn restrict_self_to_own_abstract_sockets() -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: prctl with a valid constant; then syscalls with a live fd.
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            return false;
        }
        let Some(ruleset) = create_scoped_ruleset() else {
            return false;
        };
        libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0) == 0
    }
}

/// Re-entry for [`LANDLOCK_EXEC_FLAG`]: restrict this process, then exec the
/// rest of the argv as the guest (never returns). Any failure refuses loudly
/// (exit 127, one bilingual line on stderr) instead of running the session
/// unscoped.
#[cfg(target_os = "linux")]
pub fn exec_landlocked(args: &[OsString]) -> ! {
    use std::os::unix::process::CommandExt;
    let (executable, rest) = match landlocked_exec_argv(args) {
        Ok(split) => split,
        Err(detail) => refuse(&format!("landlock exec refused: {detail}")),
    };
    if !restrict_self_to_own_abstract_sockets() {
        refuse("the kernel refused Landlock abstract-socket scoping");
    }
    let error = std::process::Command::new(executable).args(rest).exec();
    refuse(&format!("cannot exec the guest command: {error}"));
}

/// One bilingual refusal line on stderr, then exit 127 (the sibling
/// `exec_helper`'s refusal code). Every scoped turn (desktop or not) refuses
/// through here, so the line names no variant.
#[cfg(target_os = "linux")]
fn refuse(detail: &str) -> ! {
    wefton_foundation::eprintln_clean!(
        "Sandbox scoping refused: {detail} / 沙盒隔離遭拒：{detail}"
    );
    std::process::exit(127);
}

/// Split the helper argv into the guest executable and its args
/// (unit-testable shape of [`exec_landlocked`]).
#[cfg(target_os = "linux")]
fn landlocked_exec_argv(args: &[OsString]) -> Result<(&OsString, &[OsString]), &'static str> {
    let (first, rest) = args.split_first().ok_or("missing guest command")?;
    if first.is_empty() {
        return Err("missing guest command");
    }
    Ok((first, rest))
}

/// Version of the session record below; a record with any other version
/// is unreadable, never upgraded.
const RECORD_VERSION: u64 = 1;
/// Upper bound for a session record read; a real one is a few hundred
/// bytes.
const RECORD_READ_CAP: u64 = 64 * 1024;

/// A session's display state as the host recorded it at launch: the
/// decision, its reason, and whether the session's cgroup still holds
/// processes. This is everything `wefton status` knows about the display;
/// it reads no file the agent can write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDisplay {
    pub decision: DesktopLaunch,
    pub reason: String,
    pub session_alive: bool,
}

/// Where the host keeps per-space session display records:
/// `$XDG_RUNTIME_DIR/wefton-sessions`, a directory the agent cannot reach
/// (its sandbox has a private `/tmp`, no `/run` user dir, and no bind of
/// this root). Pure: it creates nothing, so a status read never leaves a
/// directory behind; only the write path creates the leaf. `None` when
/// the runtime dir is unset: with nowhere private to record, the launch
/// still masks programs but status reports no session (fail closed).
fn sessions_root() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty())?;
    Some(PathBuf::from(dir).join("wefton-sessions"))
}

/// The session record file for a space: `display-<sha256 of the canonical
/// data dir>.json` below the sessions root. One record per space; each
/// launch overwrites it, so it always describes the latest launch. Pure
/// like `sessions_root`: it creates nothing. `None` without a runtime
/// dir, or when the data dir cannot be canonicalized (then there is no
/// session to describe either).
pub fn record_path(data_dir: &Path) -> Option<PathBuf> {
    sessions_root().and_then(|root| record_path_in(&root, data_dir))
}

fn record_path_in(root: &Path, data_dir: &Path) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    let canonical = data_dir.canonicalize().ok()?;
    let canonical = canonical.to_str()?;
    let mut hash = Sha256::new();
    hash.update(canonical.as_bytes());
    let hex: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(root.join(format!("display-{hex}.json")))
}

/// Record the launch-time display decision and the session's cgroup for
/// `data_dir_identity` (the canonical data dir). Called once per
/// successful spawn, after the tree exists; best effort — a record that
/// cannot be written leaves status blind for this session but must never
/// fail the launch, so every error is one warning line. `root_pid` is the
/// session tree's root; when its cgroup cannot be read the record keeps
/// the decision with no cgroup, and status reports the session stopped.
pub fn write_session_record(data_dir_identity: &str, decision: &DesktopDecision, root_pid: u32) {
    let Some(root) = sessions_root() else {
        wefton_foundation::eprintln_clean!(
            "wefton: the session display record for {data_dir_identity} was not written (no private sessions root); status shows no session / wefton：無法寫入 {data_dir_identity} 的工作階段顯示記錄；status 將顯示沒有工作階段"
        );
        return;
    };
    if let Err(detail) = write_session_record_in(&root, data_dir_identity, decision, root_pid) {
        wefton_foundation::eprintln_clean!(
            "wefton: the session display record for {data_dir_identity} was not written ({detail}); status shows no session / wefton：無法寫入 {data_dir_identity} 的工作階段顯示記錄；status 將顯示沒有工作階段"
        );
    }
}

/// [`write_session_record`] into an explicit sessions root (created when
/// missing): the write half of the record roundtrip, so tests plant
/// records in a scratch root without touching the real one. The reason
/// when the record cannot be written.
pub fn write_session_record_in(
    root: &Path,
    data_dir_identity: &str,
    decision: &DesktopDecision,
    root_pid: u32,
) -> Result<(), &'static str> {
    std::fs::create_dir_all(root).map_err(|_| "cannot create the sessions root")?;
    let path = record_path_in(root, Path::new(data_dir_identity)).ok_or("bad data dir identity")?;
    // A launch whose role gets no display must not wipe the live worker's
    // record: a reviewer joining the space leaves `allowed` alone, and
    // status keeps reporting the worker's session.
    if decision.reason == "role_no_display" {
        let display = read_session_display_in(root, Path::new(data_dir_identity));
        if display.decision == DesktopLaunch::Enabled && display.session_alive {
            return Ok(());
        }
    }
    let body = serde_json::json!({
        "version": RECORD_VERSION,
        "decision": decision_name(decision.plan),
        "reason": decision.reason,
        "cgroup": session_cgroup(root_pid),
    })
    .to_string();
    // Unique temp per process and call (like `acp_publication`): two
    // launches in one space never share it.
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        RECORD_TMP_NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, &body).map_err(|_| "cannot write the record")?;
    std::fs::rename(&tmp, &path).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        "cannot publish the record"
    })?;
    Ok(())
}

/// Read back what [`write_session_record`] stored: the decision, its
/// reason, and whether the recorded cgroup still holds the session. A
/// missing record (never launched, or rebooted — the runtime dir does not
/// survive one) is disabled with `no_session_recorded`; a record of
/// unknown shape is disabled with `session_record_invalid`. Both fail
/// closed: status never claims a display it cannot prove.
pub fn read_session_display(data_dir: &Path) -> SessionDisplay {
    let Some(root) = sessions_root() else {
        return SessionDisplay {
            decision: DesktopLaunch::Disabled,
            reason: "no_session_recorded".to_owned(),
            session_alive: false,
        };
    };
    read_session_display_in(&root, data_dir)
}

/// [`read_session_display`] against an explicit sessions root: the read
/// half of the record roundtrip, so tests read scratch records without
/// touching the real root. Fail-closed like the plain read.
pub fn read_session_display_in(root: &Path, data_dir: &Path) -> SessionDisplay {
    match read_session_record_in(root, data_dir) {
        Ok(display) => display,
        Err(reason) => SessionDisplay {
            decision: DesktopLaunch::Disabled,
            reason: reason.to_owned(),
            session_alive: false,
        },
    }
}

fn read_session_record_in(root: &Path, data_dir: &Path) -> Result<SessionDisplay, &'static str> {
    use wefton_foundation::fs_probe::{path_is_absent, read_regular_file_bounded};
    let path = record_path_in(root, data_dir).ok_or("no_session_recorded")?;
    if path_is_absent(&path) {
        return Err("no_session_recorded");
    }
    let bytes =
        read_regular_file_bounded(&path, RECORD_READ_CAP).map_err(|_| "session_record_invalid")?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "session_record_invalid")?;
    if value.get("version").and_then(serde_json::Value::as_u64) != Some(RECORD_VERSION) {
        return Err("session_record_invalid");
    }
    let decision = match value.get("decision").and_then(serde_json::Value::as_str) {
        Some("allowed") => DesktopLaunch::Enabled,
        Some("disabled") => DesktopLaunch::Disabled,
        Some("refused") => DesktopLaunch::RefusedNeedsIsolation,
        _ => return Err("session_record_invalid"),
    };
    let reason = match value.get("reason").and_then(serde_json::Value::as_str) {
        Some(reason) if is_reason_token(reason) => reason.to_owned(),
        _ => return Err("session_record_invalid"),
    };
    let cgroup = match value.get("cgroup") {
        None => None,
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(cgroup)) if cgroup_shape_ok(cgroup) => Some(cgroup.clone()),
        _ => return Err("session_record_invalid"),
    };
    Ok(SessionDisplay {
        decision,
        reason,
        session_alive: cgroup.is_some_and(|cgroup| cgroup_alive(&cgroup)),
    })
}

/// A valid reason token: short snake-case, as [`plan_for`] writes.
fn is_reason_token(reason: &str) -> bool {
    !reason.is_empty()
        && reason.len() <= 64
        && reason
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// The cgroup holding `pid` (the `0::` unified-hierarchy line of its
/// `cgroup` file, joined below `/sys/fs/cgroup`). `None` when the process
/// is gone or the shape is unexpected — the record then keeps the
/// decision with no cgroup.
fn session_cgroup(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let suffix = text.lines().find_map(|line| line.strip_prefix("0::"))?;
    if suffix.is_empty() || !suffix.starts_with('/') {
        return None;
    }
    let cgroup = format!("/sys/fs/cgroup{suffix}");
    cgroup_shape_ok(&cgroup).then_some(cgroup)
}

/// True for a plausible cgroup path and nothing else: below
/// `/sys/fs/cgroup`, no parent links, no NUL.
fn cgroup_shape_ok(cgroup: &str) -> bool {
    cgroup.starts_with("/sys/fs/cgroup/")
        && cgroup.len() > "/sys/fs/cgroup/".len()
        && !cgroup.contains("..")
        && !cgroup.contains('\0')
}

/// True when the cgroup still holds processes. Anything unprovable (bad
/// shape, unreadable file, empty) is not alive.
fn cgroup_alive(cgroup: &str) -> bool {
    if !cgroup_shape_ok(cgroup) {
        return false;
    }
    std::fs::read_to_string(Path::new(cgroup).join("cgroup.procs"))
        .is_ok_and(|text| !text.trim().is_empty())
}

#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::*;

    /// Portable scratch dir: the crate's `test_scratch` is Unix-only,
    /// but this plan matrix also runs (and must clean up) on Windows.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(name: &str) -> std::io::Result<Self> {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path)?;
            Ok(Self(path))
        }
    }

    impl std::ops::Deref for Scratch {
        type Target = std::path::Path;

        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn data_dir_with(variant: Option<&str>) -> Scratch {
        let dir = Scratch::new("desktop-launch").unwrap();
        if let Some(variant) = variant {
            std::fs::write(
                dir.join("context.json"),
                serde_json::json!({"answers": {"variant": variant}}).to_string(),
            )
            .unwrap();
        }
        dir
    }

    #[test]
    #[allow(unsafe_code)]
    fn plan_matrix_covers_machine_role_network_and_landlock() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "plan_matrix_covers_machine_role_network_and_landlock",
        ) {
            return;
        }
        let helper = Path::new("/bin/wefton");
        let all_present = |_: &Path| true;
        let decide = |dir: &Path, role: &str, access: &str, isolated: bool| {
            plan_for_with(dir, role, access, isolated, helper, all_present)
        };
        let decided = |dir: &Path, role: &str, access: &str, isolated: bool| {
            let decision = decide(dir, role, access, isolated);
            (decision.plan, decision.reason)
        };
        // No launch record: masked with the reason, either network, any role.
        let bare = Scratch::new("desktop-launch").unwrap();
        for (role, isolated) in [("worker", false), ("worker", true), ("reviewer", false)].iter() {
            assert_eq!(
                decided(&bare, role, "rw", *isolated),
                (DesktopLaunch::Disabled, "context_not_found"),
                "{role}"
            );
        }
        // A present-but-unparseable file masks with the shape reason.
        let broken = Scratch::new("desktop-launch").unwrap();
        std::fs::write(broken.join("context.json"), "not json").unwrap();
        assert_eq!(
            decided(&broken, "worker", "rw", false),
            (DesktopLaunch::Disabled, "context_bad_shape")
        );
        // A record without an answers object is an unknown shape.
        for body in [r#"{"answers": "nope"}"#, r#"{"nope": 1}"#] {
            let shapeless = Scratch::new("desktop-launch").unwrap();
            std::fs::write(shapeless.join("context.json"), body).unwrap();
            assert_eq!(
                decided(&shapeless, "worker", "rw", true),
                (DesktopLaunch::Disabled, "context_bad_shape"),
                "{body}"
            );
        }
        // A directory named context.json is not a regular file: masks.
        let dir_record = Scratch::new("desktop-launch").unwrap();
        std::fs::create_dir(dir_record.join("context.json")).unwrap();
        assert_eq!(
            decided(&dir_record, "worker", "rw", true),
            (DesktopLaunch::Disabled, "context_not_regular")
        );
        // An over-large record cannot be read usefully: masks.
        let huge = Scratch::new("desktop-launch").unwrap();
        std::fs::write(
            huge.join("context.json"),
            "x".repeat(CONTEXT_JSON_CAP as usize + 1),
        )
        .unwrap();
        assert_eq!(
            decided(&huge, "worker", "rw", true),
            (DesktopLaunch::Disabled, "context_unreadable")
        );
        // No stored variant is read: plain, browser, desktop and an empty
        // answers object all decide the same from the machine.
        let empty_answers = Scratch::new("desktop-launch").unwrap();
        std::fs::write(empty_answers.join("context.json"), r#"{"answers": {}}"#).unwrap();
        for variant in ["plain", "browser", "desktop"] {
            let other = data_dir_with(Some(variant));
            assert_eq!(
                decided(&other, "worker", "rw", true),
                (DesktopLaunch::Enabled, "desktop_allowed"),
                "{variant}"
            );
        }
        assert_eq!(
            decided(&empty_answers, "worker", "rw", true),
            (DesktopLaunch::Enabled, "desktop_allowed")
        );
        // A machine without the desktop's programs: masked with the
        // packages reason, whatever the record says.
        let desktop = data_dir_with(Some("desktop"));
        let decided_missing = |dir: &Path| {
            let decision = plan_for_with(dir, "worker", "rw", true, helper, |_: &Path| false);
            (decision.plan, decision.reason)
        };
        assert_eq!(
            decided_missing(&desktop),
            (DesktopLaunch::Disabled, "desktop_packages_missing")
        );
        assert_eq!(
            decided_missing(&empty_answers),
            (DesktopLaunch::Disabled, "desktop_packages_missing")
        );
        // Write role with a worker CLI: enabled, unless shared without
        // scoping.
        assert_eq!(
            decided(&desktop, "worker", "rw", true),
            (DesktopLaunch::Enabled, "desktop_allowed")
        );
        assert_eq!(
            decided(&desktop, "engineer", "rw", true),
            (DesktopLaunch::Enabled, "desktop_allowed")
        );
        // Every other role is masked, even with the programs there:
        // read-only roles with a channel, roles without one, and unknown
        // roles.
        for role in ["reviewer", "researcher", "dispatcher", "leader", "host", ""] {
            assert_eq!(
                decided(&desktop, role, "rw", true),
                (DesktopLaunch::Disabled, "role_no_display"),
                "{role}"
            );
            assert_eq!(
                decided(&desktop, role, "rw", false),
                (DesktopLaunch::Disabled, "role_no_display"),
                "{role}"
            );
        }
        // A worker without write access holds no display.
        for access in ["ro", "", "bogus"] {
            assert_eq!(
                decided(&desktop, "worker", access, true),
                (DesktopLaunch::Disabled, "role_no_display"),
                "{access}"
            );
        }
        // An unusable helper refuses on a shared network (but never on an
        // isolated one, where no scoping is needed).
        let no_helper = Path::new("");
        assert_eq!(
            plan_for_with(&desktop, "worker", "rw", false, no_helper, all_present),
            DesktopDecision {
                plan: DesktopLaunch::RefusedNeedsIsolation,
                reason: "helper_unusable",
            }
        );
        assert_eq!(
            plan_for_with(&desktop, "worker", "rw", true, no_helper, all_present),
            DesktopDecision {
                plan: DesktopLaunch::Enabled,
                reason: "desktop_allowed",
            }
        );
        // SAFETY: this test runs in a process of its own (see above).
        unsafe {
            std::env::set_var(FORCE_NO_LANDLOCK_ENV, "1");
        }
        assert_eq!(
            decided(&desktop, "worker", "rw", false),
            (
                DesktopLaunch::RefusedNeedsIsolation,
                "shared_network_no_scoping"
            )
        );
        assert_eq!(
            decided(&desktop, "worker", "rw", true),
            (DesktopLaunch::Enabled, "desktop_allowed")
        );
        unsafe {
            std::env::remove_var(FORCE_NO_LANDLOCK_ENV);
        }
        if landlock_scoping_available() {
            assert_eq!(
                decided(&desktop, "worker", "rw", false),
                (DesktopLaunch::Enabled, "desktop_allowed")
            );
        } else {
            assert_eq!(
                decided(&desktop, "worker", "rw", false),
                (
                    DesktopLaunch::RefusedNeedsIsolation,
                    "shared_network_no_scoping"
                )
            );
        }
    }

    /// Without a display there is no folder and no enabled marker; the markers
    /// are `/dev/null` binds, never writable.
    #[test]
    fn only_an_enabled_launch_gets_the_display_folders() {
        let args = |plan| {
            let mut mounts = Vec::new();
            append_mounts(&mut mounts, plan);
            mounts
        };
        let marker = |name| format!("{MODE_DIR}/{name}");
        assert_eq!(args(DesktopLaunch::Disabled), Vec::<String>::new());
        assert_eq!(
            args(DesktopLaunch::RefusedNeedsIsolation),
            ["--ro-bind", "/dev/null", &marker(REFUSED_MARKER)]
        );
        assert_eq!(
            args(DesktopLaunch::Enabled),
            [
                "--ro-bind",
                "/dev/null",
                &marker(ENABLED_MARKER),
                "--dir",
                X11_DIR,
                "--chmod",
                "1777",
                X11_DIR,
                "--dir",
                RUNTIME_DIR,
                "--chmod",
                "0700",
                RUNTIME_DIR,
            ]
        );
    }

    /// The office list names exactly its config folder: absolute, no
    /// pattern, below `/etc` or `/var` — never a general `/etc`.
    #[test]
    fn libreoffice_list_names_exactly_the_config_dir() {
        assert_eq!(LIBREOFFICE_SYSTEM_DIRS, ["/etc/libreoffice"]);
        for dir in LIBREOFFICE_SYSTEM_DIRS {
            assert!(dir.starts_with('/'), "{dir}");
            assert!(!dir.contains('*'), "{dir}");
            assert!(dir != "/etc" && dir != "/var", "{dir}");
            assert!(
                dir.starts_with("/etc/") || dir.starts_with("/var/"),
                "{dir}"
            );
        }
    }

    /// A shown folder is a real root-owned directory no other user may
    /// write: anything else (missing, a file, a link, user-owned, or
    /// world-writable) reads as unusable, never as an error.
    #[test]
    fn libreoffice_usability_needs_a_root_owned_plain_dir() {
        #[cfg(not(target_os = "linux"))]
        {
            assert!(!libreoffice_dir_usable(Path::new("/etc/libreoffice")));
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            let root = Scratch::new("desktop-lo").unwrap();
            let ours = root.join("libreoffice");
            std::fs::create_dir(&ours).unwrap();
            assert!(!libreoffice_dir_usable(&ours));
            std::fs::set_permissions(&ours, std::fs::Permissions::from_mode(0o777)).unwrap();
            assert!(!libreoffice_dir_usable(&ours));
            std::fs::write(root.join("file"), b"x").unwrap();
            assert!(!libreoffice_dir_usable(&root.join("file")));
            std::os::unix::fs::symlink(&ours, root.join("link")).unwrap();
            assert!(!libreoffice_dir_usable(&root.join("link")));
            assert!(!libreoffice_dir_usable(&root.join("missing")));
            // The positive shape, on folders every Linux host owns: root
            // owns them and no other user may write them.
            for dir in ["/usr", "/etc"] {
                assert!(libreoffice_dir_usable(Path::new(dir)), "{dir}");
            }
        }
    }

    /// Only an enabled turn gains the office rows, ahead of the `/etc`
    /// seal; every other plan, an unusable folder, and a missing seal
    /// anchor leave the mounts untouched.
    #[test]
    fn libreoffice_mounts_land_before_the_etc_seal_only_when_enabled() {
        let span = || {
            [
                "--tmpfs",
                "/etc",
                "--ro-bind-try",
                "/etc/passwd",
                "/etc/passwd",
                "--remount-ro",
                "/etc",
                "--dir",
                "/tmp/.X11-unix",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        };
        let insert = |plan, usable: bool| {
            let mut mounts = span();
            insert_libreoffice_mounts_with(&mut mounts, plan, |_| usable);
            mounts
        };
        for plan in [
            DesktopLaunch::Disabled,
            DesktopLaunch::RefusedNeedsIsolation,
        ] {
            assert_eq!(insert(plan, true), span(), "{plan:?}");
        }
        assert_eq!(insert(DesktopLaunch::Enabled, false), span());
        let mut want = span();
        want.splice(
            5..5,
            ["--ro-bind-try", "/etc/libreoffice", "/etc/libreoffice"].map(str::to_owned),
        );
        assert_eq!(insert(DesktopLaunch::Enabled, true), want);
        // No seal anchor: fail closed, the mounts stay as they were.
        let mut bare = vec!["--dir".to_owned(), "/tmp/x".to_owned()];
        insert_libreoffice_mounts_with(&mut bare, DesktopLaunch::Enabled, |_| true);
        assert_eq!(bare, ["--dir", "/tmp/x"]);
    }

    /// The insert adds only the fixed list's rows: no other `/etc` path
    /// becomes visible through it.
    #[test]
    fn libreoffice_insert_adds_only_the_fixed_list() {
        let mut mounts = [
            "--tmpfs",
            "/etc",
            "--ro-bind-try",
            "/etc/passwd",
            "/etc/passwd",
            "--remount-ro",
            "/etc",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        insert_libreoffice_mounts_with(&mut mounts, DesktopLaunch::Enabled, |_| true);
        let targets: Vec<&str> = mounts
            .windows(3)
            .filter(|w| w[0] == "--ro-bind-try" && w[2].starts_with("/etc/"))
            .map(|w| w[2].as_str())
            .collect();
        assert_eq!(targets, ["/etc/passwd", "/etc/libreoffice"]);
    }

    /// The seal anchor the insert splices before exists in real turn
    /// mounts: if the system span ever loses it, this fails instead of
    /// silently showing the office nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn libreoffice_anchor_exists_in_real_turn_mounts() {
        let workspace = Path::new("/work/project");
        let mut mounts = crate::bwrap_launch::scoped_mounts_with_network(
            workspace,
            None,
            Path::new("/bin/wefton"),
            true,
            &[],
            workspace,
            None,
            false,
        )
        .unwrap();
        insert_libreoffice_mounts_with(&mut mounts, DesktopLaunch::Enabled, |_| true);
        let triples = mounts
            .windows(3)
            .filter(|w| {
                w[0] == "--ro-bind-try" && w[1] == "/etc/libreoffice" && w[2] == "/etc/libreoffice"
            })
            .count();
        assert_eq!(triples, 1);
        assert!(
            mounts.windows(5).any(|w| {
                w[0] == "--ro-bind-try"
                    && w[1] == "/etc/libreoffice"
                    && w[2] == "/etc/libreoffice"
                    && w[3] == "--remount-ro"
                    && w[4] == "/etc"
            }),
            "the office row precedes the /etc seal: {mounts:?}"
        );
    }

    /// Only an enabled launch presets the display environment; every
    /// other plan leaves the argv untouched, so no plain command can reach
    /// a display that is not the turn's own.
    #[test]
    fn only_an_enabled_launch_presets_the_display_environment() {
        let args = |plan| {
            let mut argv = Vec::new();
            append_env(&mut argv, plan);
            argv
        };
        assert_eq!(args(DesktopLaunch::Disabled), Vec::<String>::new());
        assert_eq!(
            args(DesktopLaunch::RefusedNeedsIsolation),
            Vec::<String>::new()
        );
        assert_eq!(
            args(DesktopLaunch::Enabled),
            [
                "--setenv",
                "DISPLAY",
                ":10",
                "--setenv",
                "XAUTHORITY",
                "/tmp/wefton-desktop/Xauthority",
                "--setenv",
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/tmp/wefton-desktop/run/bus.sock",
                "--setenv",
                "GDK_BACKEND",
                "x11",
                "--setenv",
                "WEFTON_DESKTOP_DISPLAY",
                "10",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn wrap_covers_only_shared_enabled_launches() {
        let helper = Path::new("/bin/wefton");
        let runtime = vec!["/opt/wefton/codex".to_owned(), "app-server".to_owned()];
        let wrapped = wrap_runtime(helper, runtime.clone(), DesktopLaunch::Enabled, false);
        assert_eq!(
            wrapped,
            vec![
                "/bin/wefton".to_owned(),
                LANDLOCK_EXEC_FLAG.to_owned(),
                "/opt/wefton/codex".to_owned(),
                "app-server".to_owned(),
            ]
        );
        // Isolated network needs no scoping; every other plan is untouched.
        assert_eq!(
            wrap_runtime(helper, runtime.clone(), DesktopLaunch::Enabled, true),
            runtime
        );
        for plan in [
            DesktopLaunch::Disabled,
            DesktopLaunch::RefusedNeedsIsolation,
        ] {
            assert_eq!(wrap_runtime(helper, runtime.clone(), plan, false), runtime);
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn shared_network_wrap_scopes_every_turn_once() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "shared_network_wrap_scopes_every_turn_once",
        ) {
            return;
        }
        let helper = Path::new("/bin/wefton");
        let runtime = vec!["/opt/wefton/codex".to_owned(), "app-server".to_owned()];
        // An isolated network needs no scoping.
        assert_eq!(
            wrap_shared_network_runtime(helper, runtime.clone(), true),
            Ok(runtime.clone())
        );
        // Without kernel scoping the argv is unchanged: older kernels run
        // exactly as before.
        // SAFETY: this test runs in a process of its own (see above).
        unsafe {
            std::env::set_var(FORCE_NO_LANDLOCK_ENV, "1");
        }
        assert_eq!(
            wrap_shared_network_runtime(helper, runtime.clone(), false),
            Ok(runtime.clone())
        );
        unsafe {
            std::env::remove_var(FORCE_NO_LANDLOCK_ENV);
        }
        // With kernel scoping the helper argv leads, exactly once, even
        // over argv the desktop wrap already scoped.
        if landlock_scoping_available() {
            let wrapped = wrap_shared_network_runtime(helper, runtime.clone(), false)
                .expect("a usable helper wraps");
            assert_eq!(
                wrapped,
                vec![
                    "/bin/wefton".to_owned(),
                    LANDLOCK_EXEC_FLAG.to_owned(),
                    "/opt/wefton/codex".to_owned(),
                    "app-server".to_owned(),
                ]
            );
            assert_eq!(
                wrap_shared_network_runtime(helper, wrapped.clone(), false),
                Ok(wrapped)
            );
            // An unusable helper path refuses with its reason instead of
            // running the turn unscoped.
            assert_eq!(
                wrap_shared_network_runtime(Path::new(""), runtime.clone(), false),
                Err("shared_network_helper_unusable")
            );
        } else {
            // Without kernel scoping even an unusable helper leaves the
            // argv unchanged: older kernels run exactly as before.
            assert_eq!(
                wrap_shared_network_runtime(Path::new(""), runtime.clone(), false),
                Ok(runtime)
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn exec_argv_splits_executable_and_rest() {
        let argv = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        let args = argv(&["/bin/sh", "-c", "true"]);
        let (executable, rest) = landlocked_exec_argv(&args).unwrap();
        assert_eq!(executable, &OsString::from("/bin/sh"));
        assert_eq!(rest, argv(&["-c", "true"]).as_slice());
        assert!(landlocked_exec_argv(&argv(&[])).is_err());
        assert!(landlocked_exec_argv(&argv(&[""])).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn linked_record_masks_with_the_link_reason() {
        // A symlink never lends its target's record: even a link to a
        // good record masks.
        for target in [Some("desktop"), Some("plain"), None] {
            let pointed = match target {
                Some(variant) => data_dir_with(Some(variant)),
                None => Scratch::new("desktop-launch").unwrap(),
            };
            if target.is_none() {
                std::fs::write(pointed.join("context.json"), "not json").unwrap();
            }
            let linked = Scratch::new("desktop-launch").unwrap();
            std::os::unix::fs::symlink(pointed.join("context.json"), linked.join("context.json"))
                .unwrap();
            let decision = plan_for(&linked, "worker", "rw", true, Path::new("/bin/wefton"));
            assert_eq!(decision.plan, DesktopLaunch::Disabled);
            assert_eq!(decision.reason, "context_not_regular");
        }
    }

    #[test]
    #[cfg(unix)]
    fn unreadable_record_masks_with_the_read_reason() {
        use std::os::unix::fs::PermissionsExt as _;
        let data = data_dir_with(Some("desktop"));
        std::fs::set_permissions(&*data, std::fs::Permissions::from_mode(0o0)).unwrap();
        let decision = plan_for(&data, "worker", "rw", true, Path::new("/bin/wefton"));
        std::fs::set_permissions(&*data, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(decision.plan, DesktopLaunch::Disabled);
        assert_eq!(decision.reason, "context_unreadable");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[allow(unsafe_code)]
    fn landlock_probe_agrees_with_the_override() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "landlock_probe_agrees_with_the_override",
        ) {
            return;
        }
        // SAFETY: this test runs in a process of its own (see above).
        unsafe {
            std::env::set_var(FORCE_NO_LANDLOCK_ENV, "1");
        }
        assert!(!landlock_scoping_available());
        unsafe {
            std::env::remove_var(FORCE_NO_LANDLOCK_ENV);
        }
        // The real probe runs the syscall; either answer is fine here (the
        // matrix test above branches on it), it must just not crash.
        let _ = landlock_scoping_available();
    }

    fn record_root() -> Scratch {
        let root = Scratch::new("desktop-record").unwrap();
        std::fs::create_dir_all(&*root).unwrap();
        root
    }

    #[test]
    fn record_paths_hash_the_canonical_dir() {
        let root = record_root();
        let data = data_dir_with(Some("desktop"));
        let direct = record_path_in(&root, &data).unwrap();
        assert!(direct.starts_with(&*root));
        assert!(
            direct
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("display-")
        );
        // Another spelling of the same dir (a trailing dot component)
        // lands on the same record.
        let dotted = data.join(".");
        assert_eq!(record_path_in(&root, &dotted).unwrap(), direct);
        // Another dir lands elsewhere.
        let other = data_dir_with(Some("desktop"));
        assert_ne!(record_path_in(&root, &other).unwrap(), direct);
        // A dir that cannot be canonicalized has no record.
        assert!(record_path_in(&root, Path::new("/nonexistent-wefton-dir-7f3a")).is_none());
    }

    #[test]
    fn record_round_trip_keeps_decision_and_reason() {
        let root = record_root();
        let data = data_dir_with(Some("desktop"));
        let identity = data.canonicalize().unwrap();
        let identity = identity.to_str().unwrap().to_owned();
        let decision = DesktopDecision {
            plan: DesktopLaunch::Enabled,
            reason: "desktop_allowed",
        };
        // No such pid: the record keeps the decision with no cgroup.
        write_session_record_in(&root, &identity, &decision, u32::MAX).unwrap();
        let back = read_session_record_in(&root, &data).unwrap();
        assert_eq!(back.decision, DesktopLaunch::Enabled);
        assert_eq!(back.reason, "desktop_allowed");
        assert!(!back.session_alive);
        // Overwriting replaces the decision (one record per space, latest
        // launch wins).
        let refused = DesktopDecision {
            plan: DesktopLaunch::RefusedNeedsIsolation,
            reason: "shared_network_no_scoping",
        };
        write_session_record_in(&root, &identity, &refused, u32::MAX).unwrap();
        let back = read_session_record_in(&root, &data).unwrap();
        assert_eq!(back.decision, DesktopLaunch::RefusedNeedsIsolation);
        assert_eq!(back.reason, "shared_network_no_scoping");
        assert!(!back.session_alive);
        // A record without the cgroup key at all reads the same as null.
        let path = record_path_in(&root, &data).unwrap();
        std::fs::write(
            &path,
            r#"{"version": 1, "decision": "allowed", "reason": "desktop_allowed"}"#,
        )
        .unwrap();
        let back = read_session_record_in(&root, &data).unwrap();
        assert_eq!(back.decision, DesktopLaunch::Enabled);
        assert!(!back.session_alive);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn record_alive_follows_the_recorded_cgroup() {
        let root = record_root();
        let data = data_dir_with(Some("desktop"));
        let identity = data.canonicalize().unwrap();
        let identity = identity.to_str().unwrap().to_owned();
        let decision = DesktopDecision {
            plan: DesktopLaunch::Enabled,
            reason: "desktop_allowed",
        };
        // Our own pid: the record names our cgroup, and aliveness agrees
        // with a direct read of its procs file.
        write_session_record_in(&root, &identity, &decision, std::process::id()).unwrap();
        let path = record_path_in(&root, &data).unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let cgroup = stored.get("cgroup").and_then(serde_json::Value::as_str);
        let back = read_session_record_in(&root, &data).unwrap();
        match cgroup {
            Some(cgroup) => {
                let oracle = std::fs::read_to_string(Path::new(cgroup).join("cgroup.procs"))
                    .is_ok_and(|text| !text.trim().is_empty());
                assert_eq!(back.session_alive, oracle);
            }
            None => assert!(!back.session_alive),
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn role_without_display_leaves_a_live_allowed_record_alone() {
        let root = record_root();
        let data = data_dir_with(Some("desktop"));
        let identity = data.canonicalize().unwrap();
        let identity = identity.to_str().unwrap().to_owned();
        let allowed = DesktopDecision {
            plan: DesktopLaunch::Enabled,
            reason: "desktop_allowed",
        };
        // Our own pid: the record names our cgroup, which holds us, so
        // the worker's session reads alive.
        write_session_record_in(&root, &identity, &allowed, std::process::id()).unwrap();
        let back = read_session_record_in(&root, &data).unwrap();
        assert!(
            back.session_alive,
            "the test host cannot prove its own cgroup alive"
        );
        // A reviewer joining the space must not wipe the live record.
        let reviewer = DesktopDecision {
            plan: DesktopLaunch::Disabled,
            reason: "role_no_display",
        };
        write_session_record_in(&root, &identity, &reviewer, std::process::id()).unwrap();
        let back = read_session_record_in(&root, &data).unwrap();
        assert_eq!(back.decision, DesktopLaunch::Enabled);
        assert_eq!(back.reason, "desktop_allowed");
        assert!(back.session_alive);
    }

    #[test]
    fn record_missing_is_disabled_without_a_session() {
        let root = record_root();
        let data = data_dir_with(Some("desktop"));
        assert_eq!(
            read_session_record_in(&root, &data),
            Err("no_session_recorded")
        );
        let display = read_session_display(&data);
        // The public read uses the real root, which holds no record for a
        // fresh scratch dir either.
        assert_eq!(display.decision, DesktopLaunch::Disabled);
        assert_eq!(display.reason, "no_session_recorded");
        assert!(!display.session_alive);
    }

    #[test]
    fn record_bad_shapes_are_invalid() {
        let root = record_root();
        let data = data_dir_with(Some("desktop"));
        let path = record_path_in(&root, &data).unwrap();
        std::fs::create_dir_all(&*root).unwrap();
        let bodies = [
            "not json",
            r#"{"version": 2, "decision": "allowed", "reason": "desktop_allowed", "cgroup": null}"#,
            r#"{"version": 1, "decision": "maybe", "reason": "desktop_allowed", "cgroup": null}"#,
            r#"{"version": 1, "decision": "allowed", "reason": "Desktop Allowed", "cgroup": null}"#,
            r#"{"version": 1, "decision": "allowed", "reason": "", "cgroup": null}"#,
            r#"{"version": 1, "decision": "allowed", "reason": "desktop_allowed", "cgroup": "/etc/passwd"}"#,
            r#"{"version": 1, "decision": "allowed", "reason": "desktop_allowed", "cgroup": "/sys/fs/cgroup/../x"}"#,
            r#"{"version": 1, "decision": "allowed", "reason": "desktop_allowed", "cgroup": 42}"#,
        ];
        for (index, body) in bodies.iter().enumerate() {
            std::fs::write(&path, body).unwrap();
            assert_eq!(
                read_session_record_in(&root, &data),
                Err("session_record_invalid"),
                "body {index}"
            );
        }
    }

    #[test]
    fn reason_tokens_are_short_snake_case() {
        assert!(is_reason_token("desktop_allowed"));
        assert!(is_reason_token("context_not_found"));
        assert!(!is_reason_token(""));
        assert!(!is_reason_token("Desktop Allowed"));
        assert!(!is_reason_token("has-dash"));
        assert!(!is_reason_token(&"x".repeat(65)));
    }

    #[test]
    fn cgroup_shape_rejects_escapes() {
        assert!(cgroup_shape_ok("/sys/fs/cgroup/user.slice/x.scope"));
        assert!(!cgroup_shape_ok("/sys/fs/cgroup/"));
        assert!(!cgroup_shape_ok("/sys/fs/cgroup"));
        assert!(!cgroup_shape_ok("/etc/passwd"));
        assert!(!cgroup_shape_ok("/sys/fs/cgroup/../x"));
        assert!(!cgroup_shape_ok("/sys/fs/cgroup/x\0"));
        assert!(!cgroup_shape_ok(""));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn own_cgroup_matches_proc() {
        let pid = std::process::id();
        let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
        match text.lines().find_map(|line| line.strip_prefix("0::")) {
            Some(suffix) => {
                assert_eq!(session_cgroup(pid), Some(format!("/sys/fs/cgroup{suffix}")))
            }
            // No unified hierarchy (cgroup v1): no cgroup to record.
            None => assert_eq!(session_cgroup(pid), None),
        }
        assert_eq!(session_cgroup(u32::MAX), None);
    }

    #[test]
    fn decision_names_cover_the_status_words() {
        assert_eq!(decision_name(DesktopLaunch::Enabled), "allowed");
        assert_eq!(decision_name(DesktopLaunch::Disabled), "disabled");
        assert_eq!(
            decision_name(DesktopLaunch::RefusedNeedsIsolation),
            "refused"
        );
    }
}

//! Linux desktop engine: the display runs inside the agent's own sandbox as
//! ordinary processes (no bwrap of its own, no host registry, no cgroup
//! placement). `start` spawns Xvfb, a private D-Bus session, and the optional
//! app directly; when the session's tree ends, the kernel ends them. All
//! state lives under the sandbox-private runtime dir; only a small state
//! file is mirrored to the agent state bind so host `status` can verify the
//! display live.
use crate::{messages, state};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

mod a11y;
mod activation;
pub use activation::Activation;
pub use session::running;
mod display;
mod feedback;
mod lifecycle;
mod session;

pub use lifecycle::{act, act_with_value, batch, find, shot, shot_area, start, stop, tree};
use session::{SessionRecord, atomic_write};
#[cfg(test)]
use session::{
    SharedDirAction, acquire_desktop_lock_for, bus_files_ready, ensure_shared_dir_with_warn,
    fresh_cookie, read_session, shared_dir_policy,
};

const SCREEN_PIXELS: usize = crate::WIDTH as usize * crate::HEIGHT as usize;
const TREE_CAP_BYTES: usize = 8192;
const START_WAIT_MS: u64 = 10_000;

/// Guest runtime dir for the in-sandbox display, created by the host at
/// launch for enabled sandboxes only. Mirrored in
/// `wefton_isolation_backends::desktop_launch` (`RUNTIME_DIR` there).
pub const RUNTIME_DIR: &str = "/tmp/wefton-desktop";
/// Guest X11 socket dir (private `/tmp` per sandbox).
pub const X11_DIR: &str = "/tmp/.X11-unix";
/// Guest dir holding the desktop mode markers, one read-only `/dev/null`
/// bind each, made by the host at launch. Mirrored in
/// `wefton_isolation_backends::desktop_launch` (`MODE_DIR` there).
pub const MODE_DIR: &str = "/run/wefton-desktop";
/// Marker below [`MODE_DIR`] meaning the sandbox holds a display.
pub const ENABLED_MARKER: &str = "enabled";
/// Marker below [`MODE_DIR`] meaning desktop was refused for a missing
/// isolation primitive. The explicit-roots test shape below reuses the
/// name for a `refused` subdir; production never creates one.
pub const REFUSED_MARKER: &str = "refused";

/// Paths the engine works on. `runtime` and `x11` are sandbox-private;
/// `state` is the host-visible agent state bind when one is mounted.
#[derive(Debug, Clone)]
pub struct DesktopRoots {
    pub runtime: PathBuf,
    pub x11: PathBuf,
    pub state: Option<PathBuf>,
}

/// Resolve the production roots from the launcher's own facts: the
/// read-only mode markers, each verified as a read-only mount (a plain
/// file or dir the sandbox itself made never counts). The refused marker
/// refuses with the reason, the enabled marker resolves the roots, and
/// anything else refuses as disabled.
pub fn sandbox_roots() -> Result<DesktopRoots, WeftonError> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    roots_from_mountinfo(&info)
}

/// The roots named by a mount table: the refused marker refuses with the
/// reason (it wins when both markers are somehow present), the enabled
/// marker resolves the fixed roots, and anything else refuses as disabled.
/// Pure over the table so tests pin the decision without a sandbox.
fn roots_from_mountinfo(mountinfo: &str) -> Result<DesktopRoots, WeftonError> {
    let refused = format!("{MODE_DIR}/{REFUSED_MARKER}");
    if marker_mounted(mountinfo, &refused) {
        return Err(messages::needs_isolation());
    }
    let enabled = format!("{MODE_DIR}/{ENABLED_MARKER}");
    if !marker_mounted(mountinfo, &enabled) {
        return Err(messages::not_enabled());
    }
    Ok(DesktopRoots {
        runtime: PathBuf::from(RUNTIME_DIR),
        x11: PathBuf::from(X11_DIR),
        state: state_dir(),
    })
}

/// `true` iff `path` is a read-only mount in the table: the mount point
/// matches exactly and its first mount option is `ro`.
fn marker_mounted(mountinfo: &str, path: &str) -> bool {
    mountinfo.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.nth(4) == Some(path)
            && fields
                .next()
                .is_some_and(|options| options.split(',').next() == Some("ro"))
    })
}

/// Resolve explicit roots (the test shape: unit and live tests drive the
/// engine on temp dirs, where no launcher mount exists): the refused
/// subdir refuses with the reason, a missing runtime dir refuses as
/// disabled.
pub fn resolve_roots(runtime: &Path, x11: &Path) -> Result<DesktopRoots, WeftonError> {
    if runtime.join(REFUSED_MARKER).is_dir() {
        return Err(messages::needs_isolation());
    }
    if !runtime.is_dir() {
        return Err(messages::not_enabled());
    }
    Ok(DesktopRoots {
        runtime: runtime.to_owned(),
        x11: x11.to_owned(),
        state: state_dir(),
    })
}

/// The host-visible agent state bind, when mounted: the first launch
/// destination (the single list the launch mounts, read here, never
/// copied) that is an actual mount. A plain dir any sandbox process could
/// have made does not count.
fn state_dir() -> Option<PathBuf> {
    let info = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    state_dir_from(&info)
}

/// The state bind named by a mount table: the first launch destination
/// mounted. Pure over the table so tests pin the destinations without a
/// sandbox.
fn state_dir_from(mountinfo: &str) -> Option<PathBuf> {
    use wefton_execution_ports::linux_launch_inputs::GUEST_STATE_DESTINATIONS;
    for candidate in GUEST_STATE_DESTINATIONS {
        let mounted = mountinfo
            .lines()
            .any(|line| line.split_whitespace().nth(4) == Some(candidate));
        if mounted {
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

fn io_error(detail: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: detail,
        details: Default::default(),
    }
}

fn invalid_bilingual(english: &str, chinese: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{english} / {chinese}"),
        details: [(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String(reason.to_owned()),
        )]
        .into_iter()
        .collect(),
    }
}

fn session_path(runtime: &Path) -> PathBuf {
    runtime.join("session.json")
}

fn xauthority_path(runtime: &Path) -> PathBuf {
    runtime.join("Xauthority")
}

/// The X server lock for a display: next to the X11 dir, per the X
/// convention (`/tmp/.X<N>-lock` for the default dir).
fn lock_path(x11: &Path, number: u32) -> PathBuf {
    x11.parent()
        .unwrap_or(Path::new("/tmp"))
        .join(format!(".X{number}-lock"))
}

/// The X paths the server itself binds, fixed by the X convention whatever
/// roots name: the socket below `/tmp/.X11-unix` and the lock beside it.
/// Production roots name these same paths; explicit (temp) roots name
/// their own for the wait, but a spawned server still binds here — so a
/// stale pair here is cleared here too, and a stop takes it away.
fn fixed_socket(number: u32) -> PathBuf {
    Path::new("/tmp/.X11-unix").join(format!("X{number}"))
}

fn fixed_lock(number: u32) -> PathBuf {
    Path::new("/tmp").join(format!(".X{number}-lock"))
}

fn run_dir(runtime: &Path) -> PathBuf {
    runtime.join("run")
}

fn bus_addr_path(runtime: &Path) -> PathBuf {
    run_dir(runtime).join("bus.addr")
}

fn bus_sock_path(runtime: &Path) -> PathBuf {
    run_dir(runtime).join("bus.sock")
}

fn dbus_pid_path(runtime: &Path) -> PathBuf {
    run_dir(runtime).join("dbus.pid")
}

fn session_conf_path(runtime: &Path) -> PathBuf {
    run_dir(runtime).join("session.conf")
}

/// Sandbox-private home for the display's children (bus, apps): keeps their
/// caches off the host-visible state home the worker itself inherits.
fn home_dir(runtime: &Path) -> PathBuf {
    runtime.join("home")
}

fn shots_dir(runtime: &Path) -> PathBuf {
    runtime.join("shots")
}

fn tree_dir(runtime: &Path) -> PathBuf {
    runtime.join("tree")
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Percent-encode a socket path for a D-Bus address (`unix:path=`): any byte
/// outside the unescaped set must be `%XX`, or the daemon refuses to listen.
/// Paths with spaces or metacharacters would otherwise never start a bus.
fn dbus_escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'/' | b'.' | b'-') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decode `%XX` in a D-Bus address path back to the filesystem path.
/// Malformed sequences stay literal, so a tampered address simply fails the
/// socket comparison instead of matching something else.
fn dbus_unescape(text: &str) -> String {
    fn hex(byte: u8) -> Option<u8> {
        (byte as char).to_digit(16).map(|digit| digit as u8)
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(high << 4 | low);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Resolve a display binary from its fixed system paths only. `PATH` is
/// never consulted (the sandbox owns its environment), and the file must be a
/// regular executable; anything else reads as missing, with the bilingual
/// reason.
fn require_binary(name: &str) -> Result<PathBuf, WeftonError> {
    for dir in ["/usr/bin", "/bin"] {
        let path = Path::new(dir).join(name);
        if is_executable_file(&path) {
            return Ok(path);
        }
    }
    let detail = match crate::packages::package_of(name) {
        Some(package) => format!(
            "missing {name}; run: {}",
            crate::packages::install_line(&[package])
        ),
        None => format!("missing {name}"),
    };
    Err(messages::engine_unavailable(&detail))
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `true` iff the X socket for `:<N>` exists in our X11 dir.
fn fs_served(x11: &Path, number: u32) -> bool {
    x11.join(format!("X{number}")).exists()
}

/// `true` iff the pid is alive and not a zombie (an unreaped dead Xvfb must
/// neither hold its number nor match an own-server scan).
fn proc_running(pid: u32) -> bool {
    state::pid_alive(pid)
}

/// Displays with a live (non-zombie) `Xvfb` server, in one `/proc` scan.
/// Displays served by one command line, when it belongs to an X server
/// (`Xvfb`, `Xorg`, or `Xwayland`): every `:<N>` word it carries. Pure over
/// the text so tests pin the attribution without live servers.
fn xserver_cmdline_displays(cmdline: &[u8]) -> Vec<u32> {
    let text = String::from_utf8_lossy(cmdline).replace('\0', " ");
    let mut words = text.split_whitespace();
    let program = words.next().unwrap_or_default();
    let base = program.rsplit('/').next().unwrap_or(program);
    if !matches!(base, "Xvfb" | "Xorg" | "Xwayland") {
        return Vec::new();
    }
    words
        .filter_map(|word| word.strip_prefix(':').and_then(|n| n.parse::<u32>().ok()))
        .collect()
}

fn live_xserver_displays() -> std::collections::BTreeSet<u32> {
    let mut displays = std::collections::BTreeSet::new();
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return displays;
    };
    for entry in procs.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if !proc_running(pid) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        displays.extend(xserver_cmdline_displays(&cmdline));
    }
    displays
}

/// `true` iff a live X server serves `:<N>` (ours or a foreign one):
/// binding is taken either way. A stale socket with no server reads as
/// free; our own spawn removes it before binding.
fn any_xserver_on(number: u32) -> bool {
    live_xserver_displays().contains(&number)
}

/// Guest variable preset by the launch for an enabled sandbox, naming
/// the display number every plain command of the turn already has in its
/// DISPLAY. Mirrored in `wefton_isolation_backends::desktop_launch`
/// (`DISPLAY_NUMBER_ENV` there).
const DISPLAY_NUMBER_ENV: &str = "WEFTON_DESKTOP_DISPLAY";

/// The launch-preset display number, when it parses and sits in range;
/// anything else (unset, garbage, out of range) reads as no preset, never
/// as an error. Only this variable is ever a default: the person's DISPLAY
/// must never steer the engine.
fn preset_display() -> Option<u32> {
    std::env::var(DISPLAY_NUMBER_ENV)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|number| (1..100).contains(number))
}

fn pick_display(requested: Option<u32>) -> Result<u32, WeftonError> {
    if let Some(number) = requested {
        if !(1..100).contains(&number) {
            return Err(invalid_bilingual(
                &format!("Display :{number} is out of range 1-99"),
                &format!("顯示 :{number} 超出範圍 1-99"),
                "desktop_display_busy",
            ));
        }
        if any_xserver_on(number) {
            return Err(invalid_bilingual(
                &format!("Display :{number} is already in use; choose another"),
                &format!("顯示 :{number} 已被使用；請選擇其他"),
                "desktop_display_busy",
            ));
        }
        return Ok(number);
    }
    let taken = live_xserver_displays();
    for number in 10..100 {
        if !taken.contains(&number) {
            return Ok(number);
        }
    }
    Err(messages::engine_unavailable("no free display number 10-99"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_dir_names_the_launches_destinations_only() {
        // The launch mounts the agent state at the profile's destination
        // (Codex/Pi: /var/lib/wefton-state; others: /home/agent). The old
        // /var/lib/mesh-state name must never resolve, even when mounted.
        let table = |points: &[&str]| {
            points
                .iter()
                .enumerate()
                .map(|(index, point)| format!("{index} 1 0:1 / {point} rw - ext4 /dev/sda rw"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            state_dir_from(&table(&["/", "/var/lib/wefton-state"])),
            Some(PathBuf::from("/var/lib/wefton-state"))
        );
        assert_eq!(
            state_dir_from(&table(&["/", "/home/agent"])),
            Some(PathBuf::from("/home/agent"))
        );
        assert_eq!(state_dir_from(&table(&["/", "/var/lib/mesh-state"])), None);
        assert_eq!(state_dir_from(&table(&["/", "/tmp"])), None);
        // A name prefix without the full mount point proves nothing.
        assert_eq!(
            state_dir_from(&table(&["/", "/var/lib/wefton-state-backup"])),
            None
        );
    }

    #[test]
    fn mode_markers_decide_roots_as_read_only_mounts_only() {
        // Synthetic mount tables: the markers count only as read-only
        // mounts. A writable mount (or a forged plain file, which is no
        // mount at all) never enables, and refused wins over enabled.
        let table = |points: &[(&str, &str)]| {
            points
                .iter()
                .enumerate()
                .map(|(index, (point, options))| {
                    format!("{index} 1 0:1 / {point} {options} - devtmpfs none rw")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let enabled = format!("{MODE_DIR}/{ENABLED_MARKER}");
        let refused = format!("{MODE_DIR}/{REFUSED_MARKER}");
        let reason = |error: &WeftonError| {
            error
                .details
                .get("reason")
                .cloned()
                .unwrap_or(wefton_foundation::core_error::JsonValue::Null)
        };
        // Read-only mounts decide.
        let roots = roots_from_mountinfo(&table(&[("/", "rw"), (enabled.as_str(), "ro")]))
            .expect("enabled marker resolves");
        assert_eq!(roots.runtime, PathBuf::from(RUNTIME_DIR));
        let error =
            roots_from_mountinfo(&table(&[("/", "rw"), (refused.as_str(), "ro")])).unwrap_err();
        assert_eq!(
            reason(&error),
            wefton_foundation::core_error::JsonValue::String("desktop_needs_isolation".into())
        );
        // Refused wins when both are somehow present.
        let error = roots_from_mountinfo(&table(&[
            ("/", "rw"),
            (enabled.as_str(), "ro"),
            (refused.as_str(), "ro"),
        ]))
        .unwrap_err();
        assert_eq!(
            reason(&error),
            wefton_foundation::core_error::JsonValue::String("desktop_needs_isolation".into())
        );
        // A writable mount is not the launcher's marker: still disabled.
        for points in [
            vec![("/", "rw")],
            vec![("/", "rw"), (enabled.as_str(), "rw")],
            vec![("/", "rw"), (refused.as_str(), "rw")],
            vec![("/", "rw"), ("/run/wefton-desktop/enabled2", "ro")],
        ] {
            let error = roots_from_mountinfo(&table(&points)).unwrap_err();
            assert_eq!(
                reason(&error),
                wefton_foundation::core_error::JsonValue::String("desktop_not_enabled".into()),
                "{points:?}"
            );
        }
    }

    #[test]
    fn missing_binary_is_a_bilingual_engine_error() {
        // No such binary under the fixed paths: the bilingual reason, never
        // a bare I/O error and never anything from PATH.
        let error = require_binary("definitely-not-a-wefton-binary").unwrap_err();
        assert!(!error.message.contains('\n'), "{}", error.message);
        assert!(error.message.contains(" / "), "{}", error.message);
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "engine_unavailable".into()
            ))
        );
    }

    #[test]
    fn executable_check_rejects_dirs_masks_and_plain_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let runnable = dir.path().join("runnable");
        std::fs::write(&runnable, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&runnable, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&runnable));
        let plain = dir.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_file(&plain));
        assert!(!is_executable_file(dir.path()));
        assert!(!is_executable_file(&dir.path().join("missing")));
        // A symlink to an executable resolves (the alternatives shape);
        // /dev/null (the mask shape: a character device) never does.
        std::os::unix::fs::symlink(&runnable, dir.path().join("linked")).unwrap();
        assert!(is_executable_file(&dir.path().join("linked")));
        assert!(!is_executable_file(Path::new("/dev/null")));
    }

    #[test]
    fn bus_rendezvous_needs_address_and_pid() {
        // The holder writes the address before the pid: an address alone
        // must not read as ready (the old wait did).
        let dir = tempfile::tempdir().unwrap();
        let addr = dir.path().join("bus.addr");
        let pid = dir.path().join("dbus.pid");
        assert!(!bus_files_ready(&addr, &pid));
        std::fs::write(&addr, "unix:path=/tmp/bus.sock\n").unwrap();
        assert!(!bus_files_ready(&addr, &pid));
        std::fs::write(&pid, "not-a-pid\n").unwrap();
        assert!(!bus_files_ready(&addr, &pid));
        std::fs::write(&pid, "4242\n").unwrap();
        assert!(bus_files_ready(&addr, &pid));
    }

    #[test]
    fn x_server_scan_covers_xvfb_xorg_and_xwayland() {
        let displays = |words: &[&str]| xserver_cmdline_displays(words.join("\0").as_bytes());
        assert_eq!(
            displays(&["/usr/bin/Xvfb", ":10", "-nolisten", "tcp"]),
            [10]
        );
        assert_eq!(displays(&["/usr/bin/Xorg", ":0", "vt1"]), [0]);
        assert_eq!(displays(&["Xwayland", ":2"]), [2]);
        assert!(displays(&["/bin/sleep", "60"]).is_empty());
        assert!(displays(&["/usr/bin/Xvfb"]).is_empty());
        assert!(displays(&["/usr/bin/Xvfb.foo", ":10"]).is_empty());
        assert_eq!(displays(&["Xvfb", ":10"]), [10]);
    }

    #[test]
    fn session_display_number_must_fit_u32_exactly() {
        // `as u32` truncation once wrapped 2^32+5 into display :5; only an
        // exact id parses now.
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(
            runtime.join("session.json"),
            serde_json::json!({
                "display": ":5",
                "display_number": 4_294_967_301u64,
                "bus_address": "unix:path=/tmp/bus.sock",
            })
            .to_string(),
        )
        .unwrap();
        assert!(read_session(&runtime).is_none());
    }

    #[test]
    fn atomic_write_lands_exactly_with_no_tmp_left() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("session.json");
        atomic_write(&record, "{\"ok\":true}").unwrap();
        assert_eq!(std::fs::read_to_string(&record).unwrap(), "{\"ok\":true}");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, ["session.json".to_owned()]);
        // A stale tmp from a crashed writer is swept by the next write;
        // a fresh one (a concurrent writer's) is left alone.
        let stale = dir.path().join(".session.json.tmp-1-1");
        std::fs::write(&stale, "stale").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let fresh = dir.path().join(".session.json.tmp-1-2");
        std::fs::write(&fresh, "fresh").unwrap();
        atomic_write(&record, "{\"ok\":true,\"n\":2}").unwrap();
        assert!(!stale.exists());
        assert!(fresh.exists());
    }

    #[test]
    fn desktop_lock_serializes_and_releases_on_drop() {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let quick = Duration::from_millis(200);
        let held = acquire_desktop_lock_for(&runtime, quick).expect("first holder wins");
        // The lock names are literals here, so this test also runs
        // against the former design and shows it red there.
        assert!(runtime.join(".lockfile").is_file());
        // A second waiter times out fast instead of breaking a live lock.
        let error = acquire_desktop_lock_for(&runtime, quick).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "engine_unavailable".into()
            ))
        );
        drop(held);
        // Released: the next waiter proceeds.
        let held = acquire_desktop_lock_for(&runtime, quick).expect("released lock frees");
        drop(held);
    }

    #[test]
    fn desktop_lock_takes_away_former_lock_dir() {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        // The former mkdir form, left mid-write by a crash (no pid
        // note at all): the next start takes it away and proceeds.
        let old = runtime.join(".lock");
        std::fs::create_dir(&old).unwrap();
        let held = acquire_desktop_lock_for(&runtime, Duration::from_millis(200))
            .expect("former lock dir never blocks");
        assert!(!old.exists());
        drop(held);
    }

    #[test]
    fn shell_quoting_is_literal_for_spaces_quotes_and_metachars() {
        assert_eq!(sh_quote("/tmp/plain"), "'/tmp/plain'");
        assert_eq!(sh_quote("/tmp/with space/x"), "'/tmp/with space/x'");
        assert_eq!(sh_quote("/tmp/o'clock"), "'/tmp/o'\\''clock'");
        assert_eq!(
            sh_quote("/tmp/$(touch PWNED);`id`"),
            "'/tmp/$(touch PWNED);`id`'"
        );
        // The quoted form runs literally through a real shell: no execution.
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join("x;touch PWNED");
        let script = format!("echo hi >{}", sh_quote(&probe.to_string_lossy()));
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(&script)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(probe.is_file(), "quoted redirect must land verbatim");
        assert!(!dir.path().join("PWNED").exists());
        assert!(!dir.path().join("x").exists());
    }

    #[test]
    fn xml_escape_covers_config_specials() {
        assert_eq!(xml_escape("/tmp/a&b<c>d\"e"), "/tmp/a&amp;b&lt;c&gt;d\"e");
    }

    #[test]
    fn dbus_address_escaping_round_trips_metachars() {
        let raw = "/tmp/g21 with space &'$(x)/run/bus.sock";
        let escaped = dbus_escape(raw);
        assert!(!escaped.contains(' '), "{escaped}");
        assert!(escaped.contains("%20"), "{escaped}");
        assert_eq!(dbus_unescape(&escaped), raw);
        assert_eq!(dbus_unescape("/tmp/plain.sock"), "/tmp/plain.sock");
        // Malformed sequences stay literal (fail closed on compare).
        assert_eq!(dbus_unescape("/tmp/a%2.sock"), "/tmp/a%2.sock");
        assert_eq!(dbus_unescape("/tmp/a%zz.sock"), "/tmp/a%zz.sock");
    }

    #[test]
    fn fresh_cookie_is_32_hex_chars() {
        // Regression: reading urandom to EOF hangs forever; exactly 16
        // bytes (32 hex chars), and two draws differ.
        let first = fresh_cookie().unwrap();
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
        let second = fresh_cookie().unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn zombies_count_as_dead() {
        // An unreaped child is a zombie while its parent lives: the engine
        // treats it as dead (holds no display, serves no socket).
        let mut child = std::process::Command::new("/bin/true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut saw_zombie = false;
        while std::time::Instant::now() < deadline {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            saw_zombie = stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().next())
                == Some("Z");
            if saw_zombie {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(saw_zombie, "child {pid} never became a zombie");
        assert!(!state::pid_alive(pid), "zombie {pid} reads as alive");
        // Even with its true starttime recorded, a zombie never verifies.
        let mut starts = std::collections::BTreeMap::new();
        if let Some((_, start)) = state::proc_identity(pid) {
            starts.insert(pid, start);
        }
        assert!(!state::pid_verified(pid, &starts, None));
        let _ = child.wait();
        assert!(!state::pid_alive(pid));
        // The living self reads as alive.
        assert!(state::pid_alive(std::process::id()));
    }

    #[test]
    fn shared_dir_accepts_root_1777_and_refuses_root_unwritable() {
        let euid = rustix::process::geteuid().as_raw();
        let mut warnings = Vec::new();
        // /tmp is root-owned 1777 on standard Linux/Ubuntu/WSL: stand-in for
        // "already right" without needing root.
        // In a user namespace its owner may be unknown: refused, never guessed.
        let owner_of =
            |path: &str| std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(path).unwrap());
        let tmp_owner = owner_of("/tmp");
        let answer = ensure_shared_dir_with_warn(Path::new("/tmp"), 0o1777, euid, &mut |w| {
            warnings.push(w.to_owned());
        });
        if tmp_owner == 0 || tmp_owner == euid {
            answer.expect("/tmp must be accepted without chmod");
        } else {
            assert!(answer.unwrap_err().message.contains("sudo install"));
        }
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // /usr is root-owned and not writable by an ordinary user.
        if euid != 0 {
            // Inside a user namespace the host's root shows as the overflow
            // id: /usr is then a stranger's folder and refused as such.
            let usr_owner = owner_of("/usr");
            let expected = if usr_owner == 0 {
                "desktop_shared_dir_not_writable"
            } else {
                "desktop_shared_dir_owner"
            };
            let mut usr_warnings = Vec::new();
            let err = ensure_shared_dir_with_warn(Path::new("/usr"), 0o1777, euid, &mut |w| {
                usr_warnings.push(w.to_owned());
            })
            .unwrap_err();
            assert!(
                usr_warnings.is_empty(),
                "unwritable root dir must not warn: {usr_warnings:?}"
            );
            assert!(
                err.message.contains("sudo install -d -m 1777 /usr"),
                "{}",
                err.message
            );
            assert!(err.message.contains(" / ") && !err.message.contains('\n'));
            assert_eq!(
                err.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    expected.into()
                ))
            );
        }
    }

    #[test]
    fn shared_dir_fixes_own_wrong_mode_and_creates_missing() {
        use std::os::unix::fs::PermissionsExt;
        let euid = rustix::process::geteuid().as_raw();
        let temp = tempfile::tempdir().unwrap();

        // Missing directory (and nested parent): created with exact 1777.
        let missing = temp.path().join("nested").join("x11");
        let mut warnings = Vec::new();
        ensure_shared_dir_with_warn(&missing, 0o1777, euid, &mut |w| {
            warnings.push(w.to_owned());
        })
        .expect("missing dir should be created");
        assert!(warnings.is_empty());
        assert_eq!(
            std::fs::symlink_metadata(&missing)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o1777
        );

        // Own directory with wrong mode (0755, 0777, 0000): fixed to 1777.
        for bad_mode in [0o755, 0o777, 0o000] {
            let own = temp.path().join(format!("own-{bad_mode:o}"));
            std::fs::create_dir(&own).unwrap();
            std::fs::set_permissions(&own, std::fs::Permissions::from_mode(bad_mode)).unwrap();
            let mut own_warnings = Vec::new();
            ensure_shared_dir_with_warn(&own, 0o1777, euid, &mut |w| {
                own_warnings.push(w.to_owned());
            })
            .unwrap_or_else(|e| panic!("own mode {bad_mode:o} should be fixed: {e:?}"));
            assert!(own_warnings.is_empty());
            assert_eq!(
                std::fs::symlink_metadata(&own)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o7777,
                0o1777
            );
        }

        // Own directory already 1777: accepted as-is without warning.
        ensure_shared_dir_with_warn(&missing, 0o1777, euid, &mut |w| {
            warnings.push(w.to_owned());
        })
        .expect("already-1777 own dir should pass");
        assert!(warnings.is_empty());
    }

    #[test]
    fn shared_dir_refuses_symlinks_trailing_slash_and_files() {
        let euid = rustix::process::geteuid().as_raw();
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        std::fs::create_dir(&real).unwrap();

        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let dangling = temp.path().join("dangling");
        std::os::unix::fs::symlink(temp.path().join("gone"), &dangling).unwrap();
        let slashed = PathBuf::from(format!("{}/", link.display()));
        for candidate in [&link, &dangling, &slashed] {
            let err =
                ensure_shared_dir_with_warn(candidate, 0o1777, euid, &mut |_| {}).unwrap_err();
            assert_eq!(
                err.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "desktop_shared_dir_symlink".into()
                )),
                "{candidate:?}: {err:?}"
            );
            assert!(
                err.message.contains("sudo install -d -m 1777"),
                "{}",
                err.message
            );
            assert!(err.message.contains(" / ") && !err.message.contains('\n'));
        }

        let file = temp.path().join("plain-file");
        std::fs::write(&file, b"x").unwrap();
        let err = ensure_shared_dir_with_warn(&file, 0o1777, euid, &mut |_| {}).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_shared_dir_not_dir".into()
            ))
        );
        assert!(
            err.message.contains("sudo install -d -m 1777"),
            "{}",
            err.message
        );
        assert!(err.message.contains(" / ") && !err.message.contains('\n'));
    }

    #[test]
    fn shared_dir_policy_covers_wsl_root_0777_and_foreign_owner() {
        let path = Path::new(X11_DIR);
        let repair = "sudo install -d -m 1777 /tmp/.X11-unix";

        // Root-owned 1777 writable: use as-is, no warning.
        assert_eq!(
            shared_dir_policy(path, 0, 0o1777, 1000, 0o1777, true).unwrap(),
            SharedDirAction::UseAsIs
        );
        // Root-owned 0777 writable (WSL): use as-is with one warning line.
        match shared_dir_policy(path, 0, 0o0777, 1000, 0o1777, true).unwrap() {
            SharedDirAction::UseWithWarning(line) => {
                assert!(!line.contains('\n') && line.contains(" / "), "{line}");
                assert!(line.contains("0777"), "{line}");
            }
            other => panic!("expected warning for root 0777, got {other:?}"),
        }
        // Root-owned 0755 not writable: refused with repair command.
        let err = shared_dir_policy(path, 0, 0o0755, 1000, 0o1777, false).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_shared_dir_not_writable".into()
            ))
        );
        assert!(err.message.contains(repair), "{}", err.message);
        // Foreign non-root owner: refused with owner reason and repair command.
        let err = shared_dir_policy(path, 2000, 0o1777, 1000, 0o1777, true).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_shared_dir_owner".into()
            ))
        );
        assert!(err.message.contains(repair), "{}", err.message);
        // Own folder with wrong mode: chmod to desired mode.
        assert_eq!(
            shared_dir_policy(path, 1000, 0o0755, 1000, 0o1777, true).unwrap(),
            SharedDirAction::ChmodTo(0o1777)
        );
        // Own folder with right mode on read-only fs: refused.
        let err = shared_dir_policy(path, 1000, 0o1777, 1000, 0o1777, false).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_shared_dir_not_writable".into()
            ))
        );
        assert!(err.message.contains(repair), "{}", err.message);
    }

    #[test]
    #[allow(unsafe_code)]
    fn launch_preset_names_the_default_display_only_when_sane() {
        // One test owns the variable end to end (no other lib test reads
        // it), so parallel tests cannot observe a half-set value.
        for (value, want) in [
            ("10", Some(10)),
            (" 42 ", Some(42)),
            ("1", Some(1)),
            ("99", Some(99)),
            ("0", None),
            ("100", None),
            ("", None),
            (":10", None),
            ("ten", None),
        ] {
            // SAFETY: no other test in this binary reads or writes this
            // variable, and production reads it once per start; a parallel
            // test cannot observe a half-set value.
            unsafe { std::env::set_var(DISPLAY_NUMBER_ENV, value) };
            assert_eq!(preset_display(), want, "value {value:?}");
        }
        unsafe { std::env::remove_var(DISPLAY_NUMBER_ENV) };
        assert_eq!(preset_display(), None);
    }
}

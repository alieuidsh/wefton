//! Windows Subsystem for Linux host facts: the Windows-drive mounts and the
//! case folding their filesystem needs.
//!
//! On WSL every Windows drive is a 9p mount whose super options carry
//! `aname=drvfs` (WSL1 shows the `drvfs` filesystem instead), usually under
//! `/mnt/<letter>` but possibly under a custom automount root. DrvFs looks
//! up names without regard to letter case while Linux spells the mount
//! point itself case-sensitively, so a `/mnt/<letter>/...` path matches
//! only when both sides fold case below the drive root. Everything here is
//! decided by what is mounted, never by names alone.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// Mount points on this host that are Windows drives: 9p mounts with
/// `aname=drvfs` in their super options, or `drvfs` mounts (WSL1).
/// Empty on plain Linux and everywhere the mount table is unreadable.
pub fn host_windows_drives() -> Vec<PathBuf> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .map(|table| windows_drives_from_mountinfo(&table))
        .unwrap_or_default()
}

/// [`host_windows_drives`] over given mountinfo text, so tests pin the
/// parsing without depending on the machine they run on.
pub(crate) fn windows_drives_from_mountinfo(mountinfo: &str) -> Vec<PathBuf> {
    let mut drives = Vec::new();
    for line in mountinfo.lines() {
        let Some((before, after)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = before.split(' ');
        // id parent major:minor root mountpoint...
        let point = fields.nth(4);
        let mut rest = after.split(' ');
        let (Some(filesystem), Some(_source)) = (rest.next(), rest.next()) else {
            continue;
        };
        let options: Vec<&str> = rest.collect();
        let is_drive = filesystem == "drvfs"
            || (filesystem == "9p"
                && options.iter().any(|item| {
                    item.split(',')
                        .any(|option| option == "aname=drvfs" || option.starts_with("aname=drvfs;"))
                }));
        if !is_drive {
            continue;
        }
        if let Some(point) = point {
            let path = unescape_mountinfo_field(point);
            if path.is_absolute() && !drives.contains(&path) {
                drives.push(path);
            }
        }
    }
    drives.sort();
    drives
}

/// A mountinfo path field: space, tab, newline and backslash are written as
/// three-digit octal escapes.
fn unescape_mountinfo_field(field: &str) -> PathBuf {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = bytes.get(index + 1..index + 4).filter(|digits| {
            bytes[index] == b'\\' && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
        });
        if let Some(digits) = escape {
            out.push(
                digits
                    .iter()
                    .fold(0u8, |value, digit| value * 8 + (digit - b'0')),
            );
            index += 4;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        PathBuf::from(std::ffi::OsString::from_vec(out))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(&out).into_owned())
    }
}

/// Whether `text` names a path on one of the drives, ignoring letter case:
/// for spellings a person typed, where the drive prefix itself may have the
/// wrong case (`/MNT/D/...`). Component boundaries count as in
/// [`under_drives`].
pub(crate) fn under_drives_case_insensitive(text: &str, drives: &[PathBuf]) -> bool {
    drive_for_text(text, drives).is_some()
}

/// The drive `text` names a path on (see
/// [`under_drives_case_insensitive`]), as the mount table spells it, so
/// callers reuse the on-disk prefix case.
pub(crate) fn drive_for_text<'d>(text: &str, drives: &'d [PathBuf]) -> Option<&'d str> {
    let trimmed = text.trim_end_matches('/');
    drives.iter().find_map(|drive| {
        let prefix = drive.to_str()?;
        let matches = trimmed.eq_ignore_ascii_case(prefix)
            || (trimmed.len() > prefix.len()
                && trimmed.is_char_boundary(prefix.len())
                && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
                && trimmed[prefix.len()..].starts_with('/'));
        matches.then_some(prefix)
    })
}

/// Lowercase the drive content of `text` when it names a path on one of
/// the drives (see [`under_drives_case_insensitive`]); anywhere else it
/// passes through untouched. The mount-point prefix keeps the mount
/// table's spelling (Linux resolves it case-sensitively), so rules and
/// candidates folded with the same drives compare equal however the
/// drive content is cased, and folded rules still resolve on disk.
pub(crate) fn fold_drive_text<'a>(text: &'a str, drives: &[PathBuf]) -> Cow<'a, str> {
    if drives.is_empty() {
        return Cow::Borrowed(text);
    }
    let Some(prefix) = drive_for_text(text, drives) else {
        return Cow::Borrowed(text);
    };
    // The prefix matched case-insensitively at a char boundary, so the
    // cut below is safe; only the tail (possibly just slashes) folds.
    let mut folded = String::with_capacity(text.len());
    folded.push_str(prefix);
    folded.push_str(&text[prefix.len()..].to_lowercase());
    Cow::Owned(folded)
}

/// Whether this host routes Windows programs to the Windows side: an
/// enabled binfmt rule matches the `MZ` magic, so executing such a file
/// runs it as the Windows user, outside every sandbox limit. Decided by
/// what the kernel has mounted, never by names.
pub fn windows_interop_active() -> bool {
    interop_active_in(Path::new("/proc/sys/fs/binfmt_misc"))
}

/// [`windows_interop_active`] over a given binfmt directory, so tests pin
/// the decision without depending on the machine they run on.
pub(crate) fn interop_active_in(binfmt_dir: &Path) -> bool {
    // A disabled handler answers nothing, and the file name alone never
    // decides: systemd registers the same rule under a late name, while
    // disabling a rule keeps its file with `disabled` as its first line.
    if let Ok(status) = std::fs::read_to_string(binfmt_dir.join("status"))
        && status
            .lines()
            .next()
            .is_some_and(|line| line.trim() == "disabled")
    {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(binfmt_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_type().is_ok_and(|kind| kind.is_file())
            && std::fs::read_to_string(entry.path()).is_ok_and(|text| {
                text.lines().next() == Some("enabled") && text.contains("magic 4d5a")
            })
    })
}

/// Whether this process runs in a real WSL distro rather than a plain
/// container under the WSL kernel: at least one distro-level fact holds
/// (a mounted Windows drive, the live interop rule, or the distro
/// runtime folder). A container shares the kernel release with its WSL
/// host but has none of these, so distro-only items (systemd and memory
/// advice, the Windows-side leader block) stay out of its reports and
/// the suite's exact step and fault assertions hold on every host.
/// Decided by mounts and the filesystem, never by names or the
/// environment (fixtures own the environment).
pub fn distro_signals_present() -> bool {
    signals_present_in(
        &std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(),
        Path::new("/proc/sys/fs/binfmt_misc"),
        Path::new("/run/WSL"),
    )
}

/// [`distro_signals_present`] over given inputs, so tests pin the
/// decision without depending on the machine they run on.
pub(crate) fn signals_present_in(mountinfo: &str, binfmt_dir: &Path, run_wsl: &Path) -> bool {
    !windows_drives_from_mountinfo(mountinfo).is_empty()
        || interop_active_in(binfmt_dir)
        || run_wsl.is_dir()
}

/// Whether an open file starts with the `MZ` magic that the
/// `WSLInterop` binfmt rule matches on: executing it on a host where
/// [`windows_interop_active`] holds runs a Windows program. Reads through
/// a cloned descriptor, so the caller's file offset never moves.
pub fn file_starts_windows_executable(file: &std::fs::File) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut probe = match file.try_clone() {
        Ok(probe) => probe,
        Err(_) => return false,
    };
    if probe.seek(SeekFrom::Start(0)).is_err() {
        return false;
    }
    let mut magic = [0u8; 2];
    matches!(probe.read_exact(&mut magic), Ok(())) && magic == *b"MZ"
}

/// Which Windows Subsystem for Linux hosts this process, if any: WSL1
/// runs a translation kernel without the namespaces sandboxes need, WSL2
/// a real Linux VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WslVersion {
    V1,
    V2,
}

impl WslVersion {
    /// The version number for status output.
    pub fn number(self) -> u8 {
        match self {
            WslVersion::V1 => 1,
            WslVersion::V2 => 2,
        }
    }
}

/// Which WSL hosts this process, from the kernel release text:
/// `microsoft-standard-WSL2` is WSL2, any other `Microsoft` release is
/// WSL1, anything else is not WSL.
pub fn detect_from_osrelease(osrelease: &str) -> Option<WslVersion> {
    let folded = osrelease.to_lowercase();
    if folded.contains("microsoft-standard-wsl2") {
        Some(WslVersion::V2)
    } else if folded.contains("microsoft") {
        Some(WslVersion::V1)
    } else {
        None
    }
}

/// [`detect_from_osrelease`] over the running kernel.
pub fn detect() -> Option<WslVersion> {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .and_then(|text| detect_from_osrelease(text.trim()))
}

/// Whether PID 1 is systemd: `/run/systemd/system` exists only then.
/// Sandbox cgroup limits need it; without it launches are refused, as on
/// any Linux without systemd.
pub fn systemd_running() -> bool {
    systemd_running_under(Path::new("/"))
}

/// [`systemd_running`] under a given root, so tests pin it with fixtures.
pub(crate) fn systemd_running_under(root: &Path) -> bool {
    root.join("run/systemd/system").is_dir()
}

/// Total host memory in MiB, from `/proc/meminfo`.
pub fn total_memory_mib() -> Option<u64> {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| memory_mib_from_meminfo(&text))
}

/// [`total_memory_mib`] over given meminfo text, so tests pin the parsing.
pub(crate) fn memory_mib_from_meminfo(meminfo: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix("MemTotal:")?;
        let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
        Some(kb / 1024)
    })
}

/// Whether a path targets a Windows drive: spelled under one (in any
/// letter case, since the spelling may be typed), or resolving under one
/// through a symlink. Fail-closed: a path that cannot be resolved is
/// judged by its spelling alone.
pub fn path_targets_windows_drive(path: &Path, drives: &[PathBuf]) -> bool {
    resolved_drive_path(path, drives).is_some()
}

/// The drive-absolute spelling of `path` when it targets a Windows
/// drive: the longest existing ancestor resolved with the missing tail
/// reattached when that lands on a drive (so a symlink is judged by
/// where it goes), else the path itself when spelled under one. `None`
/// when the path is on no drive. The one primitive behind both the
/// targeting check and the launch refusal, so the two never disagree.
pub(crate) fn resolved_drive_path(path: &Path, drives: &[PathBuf]) -> Option<PathBuf> {
    if drives.is_empty() {
        return None;
    }
    // Where the path really goes comes first: a link on a drive may lead to
    // another folder of a drive, and that folder is the one to compare.
    let on_drive = |real: &Path| {
        drives.iter().any(|drive| real.starts_with(drive))
            || under_drives_case_insensitive(&real.to_string_lossy(), drives)
    };
    resolve_existing(path)
        .filter(|real| on_drive(real))
        .or_else(|| {
            under_drives_case_insensitive(&path.to_string_lossy(), drives)
                .then(|| path.to_path_buf())
        })
}

/// A path with its longest existing ancestor resolved (symlinks
/// included) and the missing tail reattached: `/link/data` where `link`
/// points at `/mnt/d` becomes `/mnt/d/data`. `None` when nothing up to
/// the root resolves.
fn resolve_existing(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsString;
    let mut tail: Vec<OsString> = Vec::new();
    let mut probe = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(probe) {
            let mut out = real;
            tail.into_iter().rev().for_each(|part| out.push(part));
            return Some(out);
        }
        tail.push(probe.file_name()?.to_owned());
        probe = probe.parent()?;
    }
}

/// A `C:\...` or `C:/...` spelling split into its drive letter and the rest
/// (either separator, kept verbatim). `None` for anything else, including
/// Unix paths and bare `C:`.
pub fn split_drive_prefix(text: &str) -> Option<(char, &str)> {
    let bytes = text.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        Some((bytes[0].to_ascii_lowercase() as char, &text[2..]))
    } else {
        None
    }
}

/// Translate a `C:\...` or `C:/...` spelling to the Linux path of that
/// drive's mount (`/mnt/c/...` by default, or a custom automount root):
/// the mounted drive whose mount point ends in the letter. `None` when the
/// text is no drive spelling or that drive is not mounted here.
pub fn translate_drive_path(text: &str, drives: &[PathBuf]) -> Option<String> {
    let (letter, rest) = split_drive_prefix(text)?;
    let drive = drives.iter().find(|drive| {
        drive
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.len() == 1 && name.to_ascii_lowercase() == letter.to_string())
    })?;
    let mut out = drive.to_string_lossy().into_owned();
    let rest = rest.replace('\\', "/");
    if rest != "/" {
        out.push_str(rest.trim_end_matches('/'));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mount lines in this file's own format: WSL2 9p drives under the
    /// default root, one under a custom automount root, the WSL1 `drvfs`
    /// spelling, and 9p mounts that are not drives.
    #[cfg(target_os = "linux")]
    const MOUNTINFO: &str = "\
30 1 0:27 / /mnt/wsl rw - tmpfs none rw
31 1 0:28 / /mnt/c rw - 9p C:\\134 ro,aname=drvfs;path=C:\\;uid=2001;cache=0x5
32 1 0:29 / /mnt/d rw - 9p D:\\134 rw,aname=drvfs;path=D:\\;uid=2001;cache=0x5
33 1 0:30 / /windrives/e rw - 9p E:\\134 rw,aname=drvfs;path=E:\\
34 1 0:31 / /mnt/f rw - drvfs F:\\134 rw
35 1 0:32 / /usr/lib/wsl/drivers ro - 9p drivers ro,aname=drivers;fmask=222
36 1 0:33 / /mnt/wslg rw - tmpfs none rw
37 1 0:34 / /mnt/g rw - 9p G:\\134 rw,aname=drvfsx;path=G:\\
38 1 0:35 / /data rw - ext4 /dev/sda rw
bad line without separator
";

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn drive_mounts_are_found_by_filesystem_and_super_options() {
        assert_eq!(
            windows_drives_from_mountinfo(MOUNTINFO),
            [
                PathBuf::from("/mnt/c"),
                PathBuf::from("/mnt/d"),
                PathBuf::from("/mnt/f"),
                PathBuf::from("/windrives/e"),
            ]
        );
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn drive_mounts_deduplicate_and_sort() {
        let doubled = format!("{MOUNTINFO}{MOUNTINFO}");
        let drives = windows_drives_from_mountinfo(&doubled);
        assert_eq!(drives.len(), 4);
        let mut sorted = drives.clone();
        sorted.sort();
        assert_eq!(drives, sorted);
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn under_checks_respect_component_boundaries() {
        let drives = windows_drives_from_mountinfo(MOUNTINFO);
        assert!(under_drives_case_insensitive("/mnt/d/proj", &drives));
        assert!(under_drives_case_insensitive("/MNT/D/Proj", &drives));
        assert!(under_drives_case_insensitive("/mnt/d", &drives));
        assert!(!under_drives_case_insensitive("/mnt/d2/proj", &drives));
        assert!(!under_drives_case_insensitive("/mnt", &drives));
        assert!(!under_drives_case_insensitive("/home/x", &drives));
    }

    #[test]
    fn under_check_survives_non_ascii_candidates() {
        // A candidate that splits a char at the prefix length is simply
        // not under the drive, never a panic (72 lands inside 'í' here).
        let drives = [PathBuf::from(
            "/tmp/neutral-drive-scan-boundary-fixture-0123456789abcdef012345678/mnt-d",
        )];
        assert_eq!(drives[0].as_os_str().len(), 72);
        assert!(!under_drives_case_insensitive(
            "/usr/share/ca-certificates/mozilla/NetLock_Arany_=Class_Gold=_Főtanúsítvány.crt",
            &drives
        ));
        assert!(!under_drives_case_insensitive("/mnt/d/Főtanúsítvány", &[]));
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn folding_only_touches_drive_paths() {
        let drives = windows_drives_from_mountinfo(MOUNTINFO);
        assert_eq!(
            fold_drive_text("/MNT/D/Proj/Secret", &drives),
            "/mnt/d/proj/secret"
        );
        assert_eq!(fold_drive_text("/mnt/d", &drives), "/mnt/d");
        assert_eq!(fold_drive_text("/WINDRIVES/E/X", &drives), "/windrives/e/x");
        // A mixed-case automount root keeps the mount table's spelling:
        // only the drive content below it folds.
        let rooted = [PathBuf::from("/WinDrives/d")];
        assert_eq!(
            fold_drive_text("/WINDRIVES/D/Proj/Secret", &rooted),
            "/WinDrives/d/proj/secret"
        );
        assert_eq!(fold_drive_text("/windrives/d/x", &rooted), "/WinDrives/d/x");
        assert_eq!(fold_drive_text("/mnt/d2/Proj", &drives), "/mnt/d2/Proj");
        assert_eq!(fold_drive_text("/home/X", &drives), "/home/X");
        assert_eq!(fold_drive_text("**/Secret", &drives), "**/Secret");
        let none: Vec<PathBuf> = Vec::new();
        assert_eq!(fold_drive_text("/MNT/D/Proj", &none), "/MNT/D/Proj");
    }

    #[test]
    fn version_detection_reads_the_kernel_release() {
        use super::WslVersion::{V1, V2};
        assert_eq!(
            detect_from_osrelease("6.18.33.2-microsoft-standard-WSL2"),
            Some(V2)
        );
        assert_eq!(detect_from_osrelease("4.4.0-19041-Microsoft"), Some(V1));
        assert_eq!(detect_from_osrelease("5.15.0-113-generic"), None);
        assert_eq!(detect_from_osrelease(""), None);
        // The live host agrees with its own release file.
        assert_eq!(
            detect(),
            std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .ok()
                .and_then(|text| detect_from_osrelease(text.trim()))
        );
    }

    #[test]
    fn systemd_detection_reads_the_runtime_dir() {
        let dir = std::env::temp_dir().join(format!("wefton-wsl-sysd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!systemd_running_under(&dir));
        std::fs::create_dir_all(dir.join("run/systemd/system")).unwrap();
        assert!(systemd_running_under(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(systemd_running(), Path::new("/run/systemd/system").is_dir());
    }

    #[test]
    fn memory_detection_reads_mem_total() {
        let meminfo = "MemTotal:       16384000 kB\nMemFree:         8000000 kB\n";
        assert_eq!(memory_mib_from_meminfo(meminfo), Some(16000));
        assert_eq!(memory_mib_from_meminfo("MemFree: 8 kB\n"), None);
        assert_eq!(memory_mib_from_meminfo(""), None);
        assert_eq!(
            total_memory_mib(),
            std::fs::read_to_string("/proc/meminfo")
                .ok()
                .and_then(|text| memory_mib_from_meminfo(&text))
        );
    }

    /// A live interop rule, as the kernel lists it.
    const INTEROP_ENABLED: &[u8] = b"enabled\ninterpreter /init\nflags: PF\noffset 0\nmagic 4d5a\n";
    /// A disabled rule stays listed with `disabled` as its first line.
    const INTEROP_DISABLED: &[u8] =
        b"disabled\ninterpreter /init\nflags: PF\noffset 0\nmagic 4d5a\n";

    #[test]
    fn interop_decision_follows_the_binfmt_mount() {
        let dir = std::env::temp_dir().join(format!("wefton-wsl-binfmt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!interop_active_in(&dir));
        std::fs::write(dir.join("WSLInterop"), INTEROP_ENABLED).unwrap();
        assert!(interop_active_in(&dir));
        // systemd registers the same rule under a late name; the file
        // name alone never decides.
        std::fs::remove_file(dir.join("WSLInterop")).unwrap();
        std::fs::write(dir.join("WSLInterop-late"), INTEROP_ENABLED).unwrap();
        assert!(interop_active_in(&dir));
        // A present-but-disabled rule answers nothing.
        std::fs::write(dir.join("WSLInterop-late"), INTEROP_DISABLED).unwrap();
        assert!(!interop_active_in(&dir));
        // An enabled rule for another magic is not the interop rule.
        std::fs::write(
            dir.join("WSLInterop-late"),
            b"enabled\ninterpreter /sbin/other\nflags: PF\noffset 0\nmagic 7f454c46\n",
        )
        .unwrap();
        assert!(!interop_active_in(&dir));
        // A disabled binfmt answers nothing even with a live-looking entry.
        std::fs::write(dir.join("WSLInterop-late"), INTEROP_ENABLED).unwrap();
        std::fs::write(dir.join("status"), b"disabled\n").unwrap();
        assert!(!interop_active_in(&dir));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        assert!(!interop_active_in(&dir.join("sub")));
        assert!(!interop_active_in(&dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
        // The live host agrees with the filesystem.
        assert_eq!(windows_interop_active(), live_interop_expected());
    }

    /// The live expectation, read straight from the mount.
    fn live_interop_expected() -> bool {
        let dir = Path::new("/proc/sys/fs/binfmt_misc");
        if std::fs::read_to_string(dir.join("status")).is_ok_and(|text| {
            text.lines()
                .next()
                .is_some_and(|line| line.trim() == "disabled")
        }) {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|entry| {
            std::fs::read_to_string(entry.path()).is_ok_and(|text| {
                text.lines().next() == Some("enabled") && text.contains("magic 4d5a")
            })
        })
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn distro_signals_tell_a_distro_from_a_container() {
        let root = std::env::temp_dir().join(format!("wefton-wsl-signals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let binfmt = root.join("binfmt");
        let run_wsl = root.join("run-wsl");
        std::fs::create_dir_all(&binfmt).unwrap();
        // A container under the WSL kernel: no drives, no interop rule,
        // no distro runtime folder.
        assert!(!signals_present_in("", &binfmt, &run_wsl));
        // Each signal alone is enough.
        assert!(signals_present_in(MOUNTINFO, &binfmt, &run_wsl));
        std::fs::write(binfmt.join("WSLInterop"), INTEROP_ENABLED).unwrap();
        assert!(signals_present_in("", &binfmt, &run_wsl));
        std::fs::remove_file(binfmt.join("WSLInterop")).unwrap();
        std::fs::create_dir_all(&run_wsl).unwrap();
        assert!(signals_present_in("", &binfmt, &run_wsl));
        let _ = std::fs::remove_dir_all(&root);
        // The live host agrees with its own facts.
        assert_eq!(
            distro_signals_present(),
            !host_windows_drives().is_empty()
                || windows_interop_active()
                || Path::new("/run/WSL").is_dir()
        );
    }

    #[test]
    fn windows_magic_matches_mz_alone() {
        let dir = std::env::temp_dir().join(format!("wefton-wsl-magic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let check = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::File::open(&path).unwrap();
            file_starts_windows_executable(&file)
        };
        assert!(check("a.exe", b"MZrest-of-header"));
        assert!(check("noext", b"MZ"));
        assert!(!check("elf", b"\x7fELFrest"));
        assert!(!check("script", b"#!/bin/sh\n"));
        assert!(!check("short", b"M"));
        assert!(!check("empty", b""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn drive_targeting_covers_spellings_and_links() {
        let root = std::env::temp_dir().join(format!("wefton-wsl-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let drive = root.join("mnt-d");
        std::fs::create_dir_all(drive.join("sub")).unwrap();
        let drives = [drive.clone()];
        assert!(path_targets_windows_drive(&drive.join("sub/data"), &drives));
        assert!(path_targets_windows_drive(
            Path::new(&drive.join("sub").display().to_string().to_uppercase()),
            &drives
        ));
        assert!(!path_targets_windows_drive(&root.join("other"), &drives));
        assert!(!path_targets_windows_drive(&drive.join("sub"), &[]));
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&drive, &link).unwrap();
            assert!(path_targets_windows_drive(&link.join("data"), &drives));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn drive_resolution_spells_symlinks_onto_the_drive() {
        let raw = std::env::temp_dir().join(format!("wefton-wsl-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(raw.join("mnt-d/sub")).unwrap();
        // Compare under the canonical spelling: the system temp dir
        // itself may arrive through a symlink.
        let root = raw.canonicalize().unwrap();
        let drive = root.join("mnt-d");
        let drives = [drive.clone()];
        // Spelled under the drive: as-is, however cased.
        assert_eq!(
            resolved_drive_path(&drive.join("SUB/x"), &drives),
            Some(drive.join("SUB/x"))
        );
        // A symlink into the drive resolves before comparing.
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(drive.join("sub"), &link).unwrap();
            assert_eq!(
                resolved_drive_path(&link.join("secret"), &drives),
                Some(drive.join("sub/secret"))
            );
        }
        // A link that lies on the drive resolves too.
        #[cfg(unix)]
        {
            let link = drive.join("ws-link");
            std::os::unix::fs::symlink(drive.join("sub"), &link).unwrap();
            assert_eq!(resolved_drive_path(&link, &drives), Some(drive.join("sub")));
        }
        // Elsewhere: none, with or without drives around.
        assert_eq!(resolved_drive_path(&root.join("elsewhere"), &drives), None);
        assert_eq!(resolved_drive_path(&drive.join("sub"), &[]), None);
        let _ = std::fs::remove_dir_all(&raw);
    }

    // WSL mount paths and resolution use Linux filesystem semantics.
    #[cfg(target_os = "linux")]
    #[test]
    fn drive_spellings_translate_to_their_mount() {
        let drives = windows_drives_from_mountinfo(MOUNTINFO);
        assert_eq!(split_drive_prefix(r"C:\Users\x"), Some(('c', r"\Users\x")));
        assert_eq!(split_drive_prefix("C:/Users/x"), Some(('c', "/Users/x")));
        assert_eq!(split_drive_prefix("/mnt/c/x"), None);
        assert_eq!(split_drive_prefix("C:"), None);
        assert_eq!(
            translate_drive_path(r"C:\Users\x", &drives).as_deref(),
            Some("/mnt/c/Users/x")
        );
        assert_eq!(
            translate_drive_path("E:/t", &drives).as_deref(),
            Some("/windrives/e/t")
        );
        assert_eq!(translate_drive_path("Z:/t", &drives), None);
        assert_eq!(translate_drive_path("/mnt/c/t", &drives), None);
    }
}

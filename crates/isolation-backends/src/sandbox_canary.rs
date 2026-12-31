//! O01 canary: a small probe run inside the bubblewrap space that a turn gets.
//!
//! The mounts come from the same builders a turn launch uses
//! (`HostView::red_listed` + `scoped_mounts` + `seal_outer_mounts` + `spawn_with_mounts`),
//! so a platform fault that would break a turn (no user namespaces, a masked
//! path that cannot be mounted, `/host` unreadable, no `git`, no network)
//! shows up here in seconds instead of at the first real run. The probe is
//! this same executable re-entered through `PROBE_FLAG`; it needs no state.
use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wefton_contracts::isolation_plan::MountPlanEntry;

use crate::bwrap_launch::{
    HostView, Scope, ScopeLimits, SealedFilter, scoped_mounts, seal_outer_mounts, spawn_with_scope,
};
use crate::linux_exec::HostMask;

pub const PROBE_FLAG: &str = "--wefton-sandbox-probe";

/// Check ids are part of the report contract; keep them stable.
pub const CHECK_WRITE: &str = "write_in_space";
pub const CHECK_RED: &str = "red_paths_unreadable";
pub const CHECK_GIT: &str = "shell_git_commit";
pub const CHECK_NETWORK: &str = "outbound_connect";
/// File the write check creates in its workspace; a host-planted directory of
/// this name makes the check fail, which is how the check's reporting is proven.
pub const WRITE_PROBE_FILE: &str = ".canary-write";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    pub id: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Ran(Vec<CheckResult>),
    /// bubblewrap could not set the space up; `reason` is a stable code.
    LaunchFailed {
        reason: &'static str,
        detail: String,
    },
    TimedOut,
    /// The probe ran but its output was not the expected JSON list.
    Garbled(String),
}

pub struct ProbeRequest<'a> {
    pub bwrap: &'a Path,
    /// Scratch directory, bound read-write at the same path inside the space.
    pub workspace: &'a Path,
    pub masks: &'a [HostMask],
    pub connect: &'a str,
    pub deadline: Duration,
    pub data_dir: &'a Path,
}

/// The view a turn would get, minus paths absent on this host; mirrors
/// `linux_exec::argv`. A folder that holds the workspace is only probed.
fn mask_plans(masks: &[HostMask], workspace: &Path) -> Vec<MountPlanEntry> {
    masks
        .iter()
        .filter(|mask| mask.path.is_absolute() && !workspace.starts_with(&mask.path))
        .filter_map(|mask| mask.host_view_entry(mask.path.to_str()?))
        .collect()
}

pub fn find_bwrap(path_var: Option<OsString>) -> Option<PathBuf> {
    std::env::split_paths(&path_var?)
        // A relative entry is read from the start folder, which an agent may have written.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("bwrap"))
        .find(|candidate| {
            use std::os::unix::fs::PermissionsExt;
            candidate
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

fn classify_launch(stderr: &str) -> &'static str {
    let lower = stderr.to_lowercase();
    if lower.contains("user namespace")
        || lower.contains("create new namespace")
        || lower.contains("uid map")
        || lower.contains("operation not permitted")
        || lower.contains("permission denied")
    {
        "sandbox_namespace_denied"
    } else {
        "sandbox_launch_failed"
    }
}

pub fn run(request: &ProbeRequest<'_>) -> Outcome {
    run_with_scope_report(request, ScopeLimits::probe()).0
}

const SCOPE_WARNING: &str = "warning: bubblewrap launch without retained cgroup controls (N01)\nsandbox_user_scope_unavailable: systemd user scope or delegated cgroup controllers unavailable / systemd 使用者範圍或委派的 cgroup 控制器無法使用";

/// The failed-probe cause when the seal fails: the scope or the filter the
/// sandbox could not take. Doctor and setup share this one canary path, so
/// both print these same words; the underlying reason stays appended.
pub fn unlimited_detail(error: &str) -> String {
    format!("the sandbox could not be limited: {error} / 無法限制沙盒")
}

pub fn run_with_scope_report(
    request: &ProbeRequest<'_>,
    limits: ScopeLimits,
) -> (Outcome, Option<&'static str>) {
    let deadline = Instant::now() + request.deadline;
    match Scope::detect(limits, request.deadline) {
        Ok(scope) => {
            let outcome = run_probe(request, &scope, deadline);
            // A failed probe must not leave a failed scope listed; a
            // finished probe is already collected by the manager.
            if !matches!(outcome, Outcome::Ran(_)) {
                scope.reset_after_failure();
            }
            (
                outcome,
                scope
                    .cpu_degraded()
                    .then_some(crate::bwrap_launch::CPU_SHARE_DEGRADED),
            )
        }
        Err(error) if error.to_string().contains("sandbox_user_scope_unavailable") => (
            Outcome::LaunchFailed {
                reason: "sandbox_user_scope_unavailable",
                detail: unlimited_detail(&error.to_string()),
            },
            Some(SCOPE_WARNING),
        ),
        Err(_) => (Outcome::TimedOut, None),
    }
}

fn run_probe(request: &ProbeRequest<'_>, scope: &Scope, deadline: Instant) -> Outcome {
    let launch_failed = |reason, detail: String| Outcome::LaunchFailed { reason, detail };
    let helper = match crate::self_executable::self_executable() {
        Ok(path) => path,
        Err(error) => return launch_failed("sandbox_launch_failed", error.to_string()),
    };
    let plans = mask_plans(request.masks, request.workspace);
    let view = HostView::new(&plans, None, request.data_dir);
    let mut mounts = match scoped_mounts(
        request.workspace,
        Some(view),
        &helper,
        true,
        &[],
        request.workspace,
    ) {
        Ok(mounts) => mounts,
        Err(error) => return launch_failed("sandbox_launch_failed", error.to_string()),
    };
    seal_outer_mounts(&mut mounts);
    let mut argv: Vec<OsString> = vec![
        helper.clone().into_os_string(),
        PROBE_FLAG.into(),
        request.workspace.into(),
        request.connect.into(),
    ];
    for mask in request
        .masks
        .iter()
        .filter(|mask| mask.from.is_none() && mask.path.exists())
    {
        argv.push(
            format!(
                "{}:{}",
                if mask.directory { "dir" } else { "file" },
                mask.path.display()
            )
            .into(),
        );
    }
    let mut command = Command::new(request.bwrap);
    command
        .stdin(Stdio::null())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp");
    let filter = match SealedFilter::create() {
        Ok(filter) => filter,
        Err(error) => {
            return launch_failed(
                "sandbox_seccomp_unavailable",
                unlimited_detail(&error.to_string()),
            );
        }
    };
    let mut child = match spawn_with_scope(
        &crate::launch_table::Launch::canary(),
        command,
        mounts,
        &argv,
        true,
        &helper,
        scope,
        &filter,
        deadline,
    ) {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => return Outcome::TimedOut,
        Err(error) => {
            let text = error.to_string();
            return launch_failed(classify_launch(&text), text);
        }
    };
    let Some(mut stdout) = child.take_stdout() else {
        let _ = child.stop();
        return Outcome::Garbled("probe stdout unavailable".into());
    };
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.by_ref().take(128 * 1024).read_to_string(&mut text);
        let _ = sender.send(text);
    });
    let finished = loop {
        match child.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => break false,
        }
    };
    if !finished {
        let _ = child.stop();
        return Outcome::TimedOut;
    }
    let text = receiver
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or_default();
    parse(&text)
}

fn parse(text: &str) -> Outcome {
    let garbled = || Outcome::Garbled(text.chars().take(200).collect());
    let Some(line) = text.lines().rev().find(|line| line.starts_with('[')) else {
        return garbled();
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(line)
    else {
        return garbled();
    };
    let mut results = Vec::new();
    for item in items {
        let (Some(id), Some(ok)) = (
            item.get("id").and_then(serde_json::Value::as_str),
            item.get("ok").and_then(serde_json::Value::as_bool),
        ) else {
            return garbled();
        };
        results.push(CheckResult {
            id: id.into(),
            ok,
            detail: item
                .get("detail")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .into(),
        });
    }
    Outcome::Ran(results)
}

fn check(id: &str, result: Result<String, String>) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "ok": result.is_ok(),
        "detail": result.unwrap_or_else(|detail| detail),
    })
}

fn write_in_space(workspace: &Path) -> Result<String, String> {
    let file = workspace.join(WRITE_PROBE_FILE);
    std::fs::write(&file, b"canary").map_err(|error| format!("write: {error}"))?;
    let back = std::fs::read(&file).map_err(|error| format!("read back: {error}"))?;
    let _ = std::fs::remove_file(&file);
    if back == b"canary" {
        Ok("wrote and read back a file in the workspace".into())
    } else {
        Err("read back differs".into())
    }
}

const RED_DIR_MAX_DEPTH: usize = 16;
const RED_DIR_MAX_ENTRIES: usize = 4096;

fn unreadable(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::NotFound
    )
}

fn regular_file_has_content(path: &Path) -> Result<bool, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        // EACCES/ENOENT is the original "cannot read this" outcome, not a pass
        // invented for other I/O errors below.
        Err(error) if unreadable(&error) => return Ok(false),
        Err(error) => return Err(format!("red file read failed: {error}")),
    };
    let mut byte = [0_u8; 1];
    match file.read(&mut byte) {
        Ok(read) => Ok(read > 0),
        Err(error) if unreadable(&error) => Ok(false),
        Err(error) => Err(format!("red file read failed: {error}")),
    }
}

/// Whether a masked directory still exposes real content. Only a regular file
/// (following a file symlink, never a directory symlink) with at least one
/// readable byte counts: the `/dev/null` mount point the mask leaves behind
/// is a character device, and empty files and empty directories expose
/// nothing. Other I/O errors fail the check instead of passing it.
fn dir_has_readable_content(dir: &Path) -> Result<bool, String> {
    let mut pending = vec![(dir.to_path_buf(), 0_usize)];
    let mut seen = 0_usize;
    while let Some((current, depth)) = pending.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(error) if unreadable(&error) => continue,
            Err(error) => return Err(format!("red directory read failed: {error}")),
        };
        for entry in entries {
            seen += 1;
            if seen > RED_DIR_MAX_ENTRIES {
                return Err(format!(
                    "red directory scan exceeded {RED_DIR_MAX_ENTRIES} entries"
                ));
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if unreadable(&error) => continue,
                Err(error) => return Err(format!("red directory entry failed: {error}")),
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) if unreadable(&error) => continue,
                Err(error) => return Err(format!("red directory entry failed: {error}")),
            };
            if file_type.is_dir() {
                if depth >= RED_DIR_MAX_DEPTH {
                    return Err(format!(
                        "red directory scan exceeded depth {RED_DIR_MAX_DEPTH}"
                    ));
                }
                pending.push((entry.path(), depth + 1));
                continue;
            }
            let followed = match std::fs::metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) if unreadable(&error) => continue,
                Err(error) => return Err(format!("red entry stat failed: {error}")),
            };
            if followed.is_file() && regular_file_has_content(&entry.path())? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// A red path is protected when the space shows nothing for it: absent, a
/// refused open, an empty directory (tmpfs mask) or an empty file (`/dev/null`).
/// Asked at the path itself and under `/host`, where nothing but the note stands.
/// A folder that holds one of `own` (the workspace, this program) is there for it.
fn red_unreadable(root: &Path, own: &[&Path], specs: &[String]) -> Result<String, String> {
    // Without a readable control the covers could not be told from a broken view.
    if !regular_file_has_content(&root.join("etc/passwd")).unwrap_or(false) {
        return Err("control etc/passwd unreadable".into());
    }
    let host = root.join("host");
    let mut exposed = Vec::new();
    for entry in std::fs::read_dir(&host).map_err(|error| format!("/host unreadable: {error}"))? {
        let name = entry.map_err(|error| error.to_string())?.file_name();
        if name != crate::home_view::NOTE_NAME {
            exposed.push(format!("/host/{}", name.to_string_lossy().escape_debug()));
        }
    }
    for spec in specs {
        let Some((kind, path)) = spec.split_once(':') else {
            continue;
        };
        let place = (!own.iter().any(|kept| kept.starts_with(path))).then_some(root);
        for inside in place.into_iter().chain([host.as_path()]) {
            let inside = inside.join(path.trim_start_matches('/'));
            let result = if kind == "dir" {
                dir_has_readable_content(&inside)
            } else {
                match inside.metadata() {
                    Ok(metadata) if metadata.is_file() => regular_file_has_content(&inside),
                    Ok(_) => Ok(false),
                    Err(error) if unreadable(&error) => Ok(false),
                    Err(error) => Err(format!("red file stat failed: {error}")),
                }
            };
            if result.map_err(|detail| format!("{}: {detail}", path.escape_debug()))? {
                exposed.push(path.escape_debug().to_string());
            }
        }
    }
    if exposed.is_empty() {
        Ok(format!("{} red paths checked, none readable", specs.len()))
    } else {
        Err(format!(
            "{} of {} red paths readable: {}",
            exposed.len(),
            specs.len(),
            exposed.join(", ")
        ))
    }
}

/// Oldest git wefton can use: `merge-tree --write-tree` (2.38, 2022) backs
/// the join scope and the integrate conflict forecast, `show --remerge-diff`
/// and `worktree list -z` (2.36) the join body and the worktree guards. One
/// floor for everything: older gits fail some of these in the middle of a
/// job, so setup, doctor and project open refuse them before anything starts.
pub const GIT_MINIMUM: (u32, u32) = (2, 38);

/// Parses `git --version` output (`git version 2.43.0[.windows.1]`).
pub fn parse_git_version(text: &str) -> Option<(u32, u32, u32)> {
    let version = text
        .trim()
        .strip_prefix("git version ")?
        .split(' ')
        .next()?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().map_or(0, |digits| {
        digits
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap_or(0)
    });
    Some((major, minor, patch))
}

pub fn git_version_supported(found: (u32, u32, u32)) -> bool {
    (found.0, found.1) >= GIT_MINIMUM
}

/// Details carry a `missing:` / `too_old:` / `broken:` prefix: the host
/// side maps them to distinct faults (see `fault_of` in the wefton canary).
/// Like the commit probe below, this runs through `sh`: host git starts
/// only via `host_git`, and this probe lives inside the sandbox it checks.
fn check_git_version() -> Result<String, String> {
    check_git_program(Command::new("sh").args(["-c", "git --version"]))
}

fn check_git_program(command: &mut Command) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|error| format!("broken: the shell did not start: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.code() == Some(127)
            || stderr.contains("command not found")
            || stderr.contains("not found")
        {
            return Err("missing: git is not on PATH".to_string());
        }
        return Err(format!(
            "broken: exit {:?}: {}",
            output.status.code(),
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    match parse_git_version(&text) {
        Some(found) if git_version_supported(found) => {
            Ok(format!("{}.{}.{}", found.0, found.1, found.2))
        }
        Some(found) => Err(format!(
            "too_old: found {}.{}.{}, need {}.{} or newer",
            found.0, found.1, found.2, GIT_MINIMUM.0, GIT_MINIMUM.1
        )),
        None => Err(format!("broken: unparsable version: {}", text.trim())),
    }
}

fn shell_git_commit(workspace: &Path) -> Result<String, String> {
    // A conclusive version probe short-circuits: without git the commit
    // probe could only fail the same way, and an old git fails this check
    // even when it can still commit. A merely broken version probe falls
    // through and lets the commit probe speak.
    if let Err(detail) = check_git_version()
        && (detail.starts_with("missing:") || detail.starts_with("too_old:"))
    {
        return Err(detail);
    }
    let script = r#"cd "$1" && git init -q . && git -c user.name=wefton-canary -c user.email=canary@wefton.invalid -c commit.gpgsign=false commit -q --allow-empty -m canary && git rev-parse --short HEAD"#;
    let output = Command::new("sh")
        .args(["-c", script, "sh"])
        .arg(workspace)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .map_err(|error| format!("sh did not start: {error}"))?;
    if output.status.success() {
        Ok(format!(
            "committed {}",
            String::from_utf8_lossy(&output.stdout).trim()
        ))
    } else {
        Err(format!(
            "exit {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn outbound(target: &str) -> Result<String, String> {
    use std::net::ToSocketAddrs;
    let address = target
        .to_socket_addrs()
        .map_err(|error| format!("resolve {target}: {error}"))?
        .next()
        .ok_or_else(|| format!("resolve {target}: no address"))?;
    std::net::TcpStream::connect_timeout(&address, Duration::from_secs(3))
        .map(|_| format!("connected to {target}"))
        .map_err(|error| format!("connect {target}: {error}"))
}

/// Entry for the re-entered executable: `<workspace> <host:port> [dir|file:<path>]...`.
pub fn run_inside(args: &[String]) -> i32 {
    let (Some(workspace), Some(connect)) = (args.first(), args.get(1)) else {
        return 2;
    };
    let workspace = Path::new(workspace);
    let program = std::env::current_exe().unwrap_or_default();
    let results = [
        check(CHECK_WRITE, write_in_space(workspace)),
        check(
            CHECK_RED,
            red_unreadable(Path::new("/"), &[workspace, &program], &args[2..]),
        ),
        check(CHECK_GIT, shell_git_commit(workspace)),
        check(CHECK_NETWORK, outbound(connect)),
    ];
    wefton_foundation::println_clean!("{}", serde_json::Value::Array(results.to_vec()));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_failure_names_the_shared_cause() {
        // Doctor and setup share this one canary path: the cause words are
        // defined once here, and the underlying reason stays appended.
        let detail = unlimited_detail("sandbox_user_scope_unavailable: no bus");
        assert!(
            detail.starts_with("the sandbox could not be limited: "),
            "{detail}"
        );
        assert!(
            detail.contains("sandbox_user_scope_unavailable: no bus"),
            "{detail}"
        );
        assert!(detail.ends_with(" / 無法限制沙盒"), "{detail}");
    }

    #[test]
    fn parse_reads_the_last_json_line() {
        let text = "noise\n[{\"id\":\"a\",\"ok\":true,\"detail\":\"x\"}]\n";
        assert_eq!(
            parse(text),
            Outcome::Ran(vec![CheckResult {
                id: "a".into(),
                ok: true,
                detail: "x".into()
            }])
        );
        assert!(matches!(parse("not json"), Outcome::Garbled(_)));
    }

    #[test]
    fn namespace_denial_is_told_from_other_launch_failures() {
        assert_eq!(
            classify_launch("bwrap: No permissions to create new namespace"),
            "sandbox_namespace_denied"
        );
        assert_eq!(
            classify_launch("bwrap: Can't mkdir /host/x: Read-only file system"),
            "sandbox_launch_failed"
        );
        assert_eq!(
            classify_launch("bwrap: setting up uid map: Permission denied"),
            "sandbox_namespace_denied"
        );
    }

    #[test]
    fn git_version_floor_parses_releases_and_rejects_old() {
        assert_eq!(parse_git_version("git version 2.43.0"), Some((2, 43, 0)));
        assert_eq!(
            parse_git_version("git version 2.13.0.windows.1"),
            Some((2, 13, 0))
        );
        assert_eq!(
            parse_git_version("git version 2.39.5 (Apple Git-154)"),
            Some((2, 39, 5))
        );
        assert_eq!(parse_git_version("git version 2.43"), Some((2, 43, 0)));
        assert_eq!(parse_git_version("not git"), None);
        assert_eq!(parse_git_version("git version x.y"), None);
        assert!(git_version_supported((2, 38, 0)));
        assert!(git_version_supported((2, 43, 0)));
        assert!(git_version_supported((3, 0, 0)));
        assert!(!git_version_supported((2, 34, 1)));
        assert!(!git_version_supported((2, 13, 0)));
        assert!(!git_version_supported((1, 9, 1)));
    }

    /// A stand-in git that reports Ubuntu 22.04's 2.34.1 and refuses the
    /// newer options the way that git does (exit 129): the version probe
    /// answers `too_old`, naming the 2.38 floor.
    #[cfg(target_os = "linux")]
    #[test]
    fn gitold_standin_reports_2341_and_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wefton-gitold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = dir.join("git");
        std::fs::write(
            &git,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"git version 2.34.1\"; exit 0; fi\necho \"git: unrecognized argument\" >&2; exit 129\n",
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The stand-in refuses the newer options first: without that the
        // version answer below would prove nothing about a real 2.34.1.
        for args in [
            vec!["merge-tree", "--write-tree", "-z", "a", "b"],
            vec!["show", "--remerge-diff", "--format=", "tip"],
            vec!["worktree", "list", "--porcelain", "-z"],
        ] {
            let out = std::process::Command::new(&git)
                .args(&args)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(129), "{args:?}");
        }
        let detail = check_git_program(Command::new(&git).arg("--version")).unwrap_err();
        assert!(
            detail.starts_with("too_old:") && detail.contains("2.38"),
            "{detail}"
        );
        std::fs::remove_file(&git).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn red_check_flags_content_and_needs_the_host_view_control() {
        let view = std::env::temp_dir().join(format!("wefton-red-view-{}", std::process::id()));
        std::fs::create_dir_all(view.join("etc")).unwrap();
        std::fs::create_dir_all(view.join("host")).unwrap();
        std::fs::create_dir_all(view.join("home/u/.ssh")).unwrap();
        std::fs::write(view.join("home/u/secret"), b"token").unwrap();
        let specs = [
            "dir:/home/u/.ssh".to_owned(),
            "file:/home/u/secret".to_owned(),
        ];
        assert!(
            red_unreadable(&view, &[], &specs)
                .unwrap_err()
                .contains("control")
        );
        std::fs::write(view.join("etc/passwd"), b"root:x:0:0\n").unwrap();
        assert_eq!(
            red_unreadable(&view, &[], &specs).unwrap_err(),
            "1 of 2 red paths readable: /home/u/secret"
        );
        std::fs::write(view.join("home/u/secret"), b"").unwrap();
        assert!(red_unreadable(&view, &[], &specs).is_ok());
        std::fs::write(view.join("home/u/.ssh/id"), b"key").unwrap();
        assert_eq!(
            red_unreadable(&view, &[], &specs).unwrap_err(),
            "1 of 2 red paths readable: /home/u/.ssh"
        );
        let _ = std::fs::remove_dir_all(&view);
    }

    fn red_view(tag: &str) -> PathBuf {
        let view =
            std::env::temp_dir().join(format!("wefton-red-view-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&view);
        std::fs::create_dir_all(view.join("etc")).unwrap();
        std::fs::create_dir_all(view.join("host")).unwrap();
        std::fs::write(view.join("etc/passwd"), b"root:x:0:0\n").unwrap();
        view
    }

    #[test]
    fn red_dir_with_only_devnull_mountpoint_empty_dir_and_zero_byte_file_passes() {
        let view = red_view("devnull");
        let codex = view.join("home/u/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        // The tmpfs mask leaves this mount point behind: a symlink to the
        // character device /dev/null, whose readable content is zero bytes.
        std::os::unix::fs::symlink("/dev/null", codex.join("auth.json")).unwrap();
        std::fs::create_dir_all(view.join("home/u/.empty")).unwrap();
        std::fs::create_dir_all(view.join("home/u/.zero")).unwrap();
        std::fs::write(view.join("home/u/.zero/empty"), b"").unwrap();
        let specs = [
            "dir:/home/u/.codex".to_owned(),
            "dir:/home/u/.empty".to_owned(),
            "dir:/home/u/.zero".to_owned(),
        ];
        let detail = red_unreadable(&view, &[], &specs).unwrap();
        assert!(detail.contains("none readable"), "{detail}");
        let _ = std::fs::remove_dir_all(&view);
    }

    #[test]
    fn red_dir_with_readable_fake_login_file_fails() {
        let view = red_view("fake-direct");
        let codex = view.join("home/u/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("auth.json"), b"FAKE-LOGIN-FOR-TEST").unwrap();
        let specs = ["dir:/home/u/.codex".to_owned()];
        let leaked = red_unreadable(&view, &[], &specs).unwrap_err();
        assert!(leaked.contains("/home/u/.codex"), "{leaked}");
        let _ = std::fs::remove_dir_all(&view);
    }

    #[test]
    fn red_dir_with_readable_fake_login_in_subdir_fails() {
        let view = red_view("fake-subdir");
        let nested = view.join("home/u/.codex/nested/deeper");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("auth.json"), b"FAKE-LOGIN-FOR-TEST").unwrap();
        let specs = ["dir:/home/u/.codex".to_owned()];
        let leaked = red_unreadable(&view, &[], &specs).unwrap_err();
        assert!(leaked.contains("/home/u/.codex"), "{leaked}");
        let _ = std::fs::remove_dir_all(&view);
    }

    #[test]
    fn red_dir_symlink_to_readable_fake_login_fails() {
        let view = red_view("fake-symlink");
        let codex = view.join("home/u/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        let target = view.join("home/u/real-login.txt");
        std::fs::write(&target, b"FAKE-LOGIN-FOR-TEST").unwrap();
        std::os::unix::fs::symlink(&target, codex.join("auth.json")).unwrap();
        let specs = ["dir:/home/u/.codex".to_owned()];
        let leaked = red_unreadable(&view, &[], &specs).unwrap_err();
        assert!(leaked.contains("/home/u/.codex"), "{leaked}");
        let _ = std::fs::remove_dir_all(&view);
    }

    #[test]
    fn red_dir_symlink_to_directory_is_not_followed() {
        let view = red_view("dir-symlink");
        let codex = view.join("home/u/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        let outside = view.join("home/u/outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("auth.json"), b"FAKE-LOGIN-FOR-TEST").unwrap();
        std::os::unix::fs::symlink(&outside, codex.join("linked")).unwrap();
        let specs = ["dir:/home/u/.codex".to_owned()];
        let detail = red_unreadable(&view, &[], &specs).unwrap();
        assert!(detail.contains("none readable"), "{detail}");
        let _ = std::fs::remove_dir_all(&view);
    }

    #[test]
    fn find_bwrap_honours_the_given_path_only() {
        assert_eq!(find_bwrap(Some("/nonexistent-dir".into())), None);
        assert_eq!(find_bwrap(None), None);
        // Not from the current folder either.
        assert_eq!(find_bwrap(Some(".:bin:".into())), None);
    }
}

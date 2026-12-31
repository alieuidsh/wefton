use std::path::PathBuf;
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;

pub const SOCKET: &str = wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET;
pub const BIN_DIR: &str = "/run/wefton-worker/bin";
pub const CLI: &str = wefton_contracts::sandbox_role::WORKER_CHANNEL_CLI;

/// A channel parent opened and validated by handle: the folder is opened
/// with `O_DIRECTORY | O_NOFOLLOW` and every step below it (mkdir, open,
/// lock, removal) goes through [`ChannelParent::fd`], never through the
/// path again, so a swapped path cannot redirect any of them.
#[cfg(target_os = "linux")]
pub struct ChannelParent {
    path: PathBuf,
    fd: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl ChannelParent {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    pub fn fd(&self) -> &std::os::fd::OwnedFd {
        &self.fd
    }
}

/// Open a folder by handle, never following a final link.
#[cfg(target_os = "linux")]
fn open_dir_nofollow(dir: &std::path::Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    rustix::fs::open(
        dir,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)
}

/// Where a turn's channel folder lives: the user's runtime folder, which a
/// reboot (and sign-out) empties, so a killed turn's folder cannot pile up
/// across boots; `/tmp` when there is no usable runtime folder. The runtime
/// folder is opened with `O_DIRECTORY | O_NOFOLLOW` and must be a folder
/// owned by this user with no permission bit for group or others; anything
/// else (or a channel path too long for a socket) falls back to `/tmp`,
/// where each folder is made 0700 with a random name as before.
#[cfg(target_os = "linux")]
pub fn channel_parent() -> Option<ChannelParent> {
    if let Some(parent) = validated_runtime_parent() {
        return Some(parent);
    }
    tmp_parent()
}

/// The validated `$XDG_RUNTIME_DIR` parent, opened by handle.
#[cfg(target_os = "linux")]
fn validated_runtime_parent() -> Option<ChannelParent> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty())?;
    open_validated_parent(&PathBuf::from(dir))
}

/// `/tmp`, opened by handle: the last place. Only a folder is asked of it.
#[cfg(target_os = "linux")]
pub fn tmp_parent() -> Option<ChannelParent> {
    let fd = open_dir_nofollow(std::path::Path::new("/tmp")).ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    rustix::fs::FileType::from_raw_mode(stat.st_mode)
        .is_dir()
        .then(|| ChannelParent {
            path: PathBuf::from("/tmp"),
            fd,
        })
}

/// Open `dir` as a channel parent: absolute, no NUL, a real folder owned
/// by this user, `mode & 0o077 == 0`. A link is refused by `O_NOFOLLOW`.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn open_validated_parent(dir: &std::path::Path) -> Option<ChannelParent> {
    use std::os::unix::ffi::OsStrExt;
    if !dir.is_absolute() || dir.as_os_str().as_bytes().contains(&0) {
        return None;
    }
    let fd = open_dir_nofollow(dir).ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    // SAFETY: geteuid only reads the process credential.
    let own = unsafe { libc::geteuid() };
    if !rustix::fs::FileType::from_raw_mode(stat.st_mode).is_dir()
        || stat.st_uid != own
        || stat.st_mode & 0o077 != 0
    {
        return None;
    }
    Some(ChannelParent {
        path: dir.to_path_buf(),
        fd,
    })
}

/// Where a turn's channel folder lives, as a path: the validated runtime
/// folder, else `/tmp`. Handles come from [`channel_parent`].
#[cfg(target_os = "linux")]
pub fn channel_parent_dir() -> PathBuf {
    channel_parent().map_or_else(|| PathBuf::from("/tmp"), |parent| parent.path)
}

/// The validated `$XDG_RUNTIME_DIR`, if one is usable for channel folders.
#[cfg(target_os = "linux")]
fn validated_runtime_dir() -> Option<PathBuf> {
    validated_runtime_parent().map(|parent| parent.path)
}

/// The validation behind [`validated_runtime_dir`], over an explicit value
/// so tests need no environment.
#[cfg(all(target_os = "linux", test))]
fn validated_runtime_dir_value(dir: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    open_validated_parent(&PathBuf::from(dir?)).map(|parent| parent.path)
}

/// A channel socket lives directly below the channel parent folder: `/tmp`
/// as before, or the validated runtime folder.
#[cfg(target_os = "linux")]
pub(crate) fn channel_socket_allowed(socket: &std::path::Path) -> bool {
    if socket.starts_with("/tmp") {
        return true;
    }
    validated_runtime_dir().is_some_and(|dir| socket.starts_with(&dir))
}

#[cfg(target_os = "linux")]
pub(crate) fn running_executable() -> PathBuf {
    PathBuf::from(format!("/proc/{}/exe", std::process::id()))
}

pub struct WorkerPidNamespace(#[cfg(target_os = "linux")] std::fs::File);

#[cfg(target_os = "linux")]
impl WorkerPidNamespace {
    /// Pin a live pid namespace by path and expected inode. Public so
    /// the role boundary tests bind a real guest namespace.
    pub fn pin(path: &std::path::Path, expected_inode: u64) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;

        let namespace = std::fs::File::open(path).ok()?;
        (namespace.metadata().ok()?.ino() == expected_inode).then_some(Self(namespace))
    }

    pub fn contains(&self, pid: u32) -> bool {
        use std::os::unix::fs::MetadataExt;

        self.0.metadata().is_ok_and(|pinned| {
            std::fs::metadata(format!("/proc/{pid}/ns/pid"))
                .is_ok_and(|peer| peer.dev() == pinned.dev() && peer.ino() == pinned.ino())
        })
    }
}

type BindTree = dyn Fn(&ProcessTreeIdentity, WorkerPidNamespace) -> bool + Send + Sync;

pub struct WorkerCliMount {
    pub socket: PathBuf,
    pub executable: PathBuf,
    pub bind_tree: Box<BindTree>,
    /// Approved tool servers this turn's channel relays.
    pub tool_servers: Vec<String>,
}

/// The arguments that tell Codex, for this run only, to start the relay of
/// each server. No file of the user is changed.
#[must_use]
pub fn codex_server_args(relay: &str, servers: &[String]) -> Vec<String> {
    let mut args = Vec::new();
    for name in servers {
        // Names are lowercase letters, digits and dashes (checked at proposal).
        args.push("-c".into());
        args.push(format!("mcp_servers.{name}.command=\"{relay}\""));
        args.push("-c".into());
        args.push(format!(
            "mcp_servers.{name}.args=[\"mcp-bridge\",\"{name}\"]"
        ));
        // The host already passes only the approved tools; without this a
        // turn that may not ask anyone would refuse every call.
        args.push("-c".into());
        args.push(format!(
            "mcp_servers.{name}.default_tools_approval_mode=\"approve\""
        ));
    }
    args
}

/// Splice this run's relay arguments before Codex's `app-server` word, for
/// the Codex runtime only. Any other runtime, any argv without that word, or
/// an empty server list keeps its arguments.
pub fn splice_codex_server_args(
    argv: &mut Vec<String>,
    runtime_id: &str,
    relay: &str,
    servers: &[String],
) {
    if runtime_id != "openai.codex" {
        return;
    }
    if let Some(at) = argv.iter().rposition(|arg| arg == "app-server") {
        argv.splice(at..at, codex_server_args(relay, servers));
    }
}

#[cfg(target_os = "linux")]
impl WorkerCliMount {
    pub(crate) fn append(
        &self,
        args: &mut Vec<String>,
        workspace: &std::path::Path,
        binds: &[&wefton_execution_ports::linux_launch_inputs::LinuxBind],
    ) -> std::io::Result<()> {
        use std::io::ErrorKind;
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        use std::path::Path;
        let base = Path::new("/run/wefton-worker");
        let overlaps = |path: &Path| path.starts_with(base) || base.starts_with(path);
        let running = std::fs::metadata(running_executable())?;
        if overlaps(workspace)
            || workspace.starts_with("/host")
            || binds.iter().any(|bind| overlaps(&bind.destination))
            || !channel_socket_allowed(&self.socket)
            || !std::fs::symlink_metadata(&self.socket)
                .is_ok_and(|meta| meta.file_type().is_socket() && meta.mode() & 0o077 == 0)
            || !std::fs::metadata(&self.executable).is_ok_and(|meta| {
                meta.is_file()
                    && meta.mode() & 0o6000 == 0
                    && meta.mode() & 0o111 != 0
                    && meta.dev() == running.dev()
                    && meta.ino() == running.ino()
            })
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let socket = self.socket.to_str().ok_or(ErrorKind::InvalidInput)?;
        let executable = self
            .executable
            .to_str()
            .filter(|path| !path.chars().any(char::is_control))
            .ok_or(ErrorKind::InvalidInput)?;
        args.extend(
            [
                "--dir",
                "/run/wefton-worker",
                "--dir",
                BIN_DIR,
                "--ro-bind",
                socket,
                SOCKET,
                "--ro-bind",
                executable,
                CLI,
            ]
            .map(str::to_owned),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_dir_value_keeps_only_absolute_owned_folders() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::DirBuilderExt;
        let own = std::env::temp_dir().join(format!("wefton-xdg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&own);
        std::fs::DirBuilder::new().mode(0o700).create(&own).unwrap();
        let file = own.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            validated_runtime_dir_value(Some(own.as_os_str())),
            Some(own.clone())
        );
        assert_eq!(validated_runtime_dir_value(None), None);
        assert_eq!(
            validated_runtime_dir_value(Some(std::ffi::OsStr::new("relative"))),
            None
        );
        assert_eq!(validated_runtime_dir_value(Some(file.as_os_str())), None);
        assert_eq!(
            validated_runtime_dir_value(Some(own.join("missing").as_os_str())),
            None
        );
        let nul = std::ffi::OsStr::from_bytes(b"/tmp/\0x");
        assert_eq!(validated_runtime_dir_value(Some(nul)), None);
        let _ = std::fs::remove_dir_all(&own);
    }

    /// Lasting form of the review's `rvq_runtime_dir_open_to_all_or_a_link_is_refused`:
    /// a folder open to group or others, or a link, is never a channel parent.
    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_dir_open_to_all_or_a_link_is_refused() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let base = std::env::temp_dir().join(format!("wefton-xdg-r3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&base)
            .unwrap();
        // 0777 without the sticky bit: another user could swap our folder.
        let open = base.join("open");
        std::fs::DirBuilder::new()
            .mode(0o777)
            .create(&open)
            .unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(validated_runtime_dir_value(Some(open.as_os_str())), None);
        // Group-only bits are refused too.
        let group = base.join("group");
        std::fs::DirBuilder::new()
            .mode(0o770)
            .create(&group)
            .unwrap();
        std::fs::set_permissions(&group, std::fs::Permissions::from_mode(0o770)).unwrap();
        assert_eq!(validated_runtime_dir_value(Some(group.as_os_str())), None);
        // A link is refused, even to a private folder.
        let target = base.join("target");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&target)
            .unwrap();
        let link = base.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(validated_runtime_dir_value(Some(link.as_os_str())), None);
        // The private folder itself is kept.
        assert_eq!(
            validated_runtime_dir_value(Some(target.as_os_str())),
            Some(target)
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn codex_relay_keys_carry_command_args_and_approval() {
        let args = codex_server_args("/run/wefton-worker/bin/wefton", &["tickets".to_owned()]);
        assert_eq!(
            args,
            [
                "-c",
                "mcp_servers.tickets.command=\"/run/wefton-worker/bin/wefton\"",
                "-c",
                "mcp_servers.tickets.args=[\"mcp-bridge\",\"tickets\"]",
                "-c",
                "mcp_servers.tickets.default_tools_approval_mode=\"approve\"",
            ]
            .map(str::to_owned),
        );
        assert!(codex_server_args("relay", &[]).is_empty());
    }

    #[test]
    fn relay_arguments_land_before_the_last_app_server_for_codex_only() {
        let servers = ["tickets".to_owned()];
        let mut argv = vec!["codex".to_owned(), "app-server".to_owned()];
        splice_codex_server_args(&mut argv, "openai.codex", "relay", &servers);
        assert_eq!(
            argv,
            [
                vec!["codex".to_owned()],
                codex_server_args("relay", &servers),
                vec!["app-server".to_owned()],
            ]
            .concat(),
        );
        let mut argv = vec![
            "app-server".to_owned(),
            "codex".to_owned(),
            "app-server".to_owned(),
        ];
        splice_codex_server_args(&mut argv, "openai.codex", "relay", &servers);
        assert_eq!(argv[..2], ["app-server".to_owned(), "codex".to_owned()]);
        assert_eq!(argv[2], "-c");
        assert_eq!(argv.last().map(String::as_str), Some("app-server"));
        for (runtime, words) in [
            ("other.runtime", ["codex", "app-server"]),
            ("openai.codex", ["codex", "exec"]),
            // ACP and community runtimes keep
            // their arguments even when the words match; the relay
            // arguments are spliced for the Codex runtime only.
            ("github.copilot", ["codex", "app-server"]),
            ("community.acp", ["codex", "app-server"]),
        ] {
            let mut argv: Vec<String> = words.map(str::to_owned).to_vec();
            let before = argv.clone();
            splice_codex_server_args(&mut argv, runtime, "relay", &servers);
            assert_eq!(argv, before, "{runtime} {words:?}");
        }
        let mut argv = vec!["codex".to_owned(), "app-server".to_owned()];
        let before = argv.clone();
        splice_codex_server_args(&mut argv, "openai.codex", "relay", &[]);
        assert_eq!(argv, before);
    }
}

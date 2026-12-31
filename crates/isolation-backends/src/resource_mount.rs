use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxResourceMount};
use wefton_execution_ports::resource_grant::{BROKER_CLI, BROKER_CLI_DIR, BROKER_SOCKET};

pub(crate) fn identity(meta: &std::fs::Metadata) -> String {
    format!("{}:{}", meta.dev(), meta.ino())
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub(crate) fn verified_source(mount: &LinuxResourceMount) -> bool {
    let socket = &mount.binding.pinned_socket;
    let cli = &mount.cli;
    let metadata = std::fs::symlink_metadata(socket);
    let executable = std::fs::symlink_metadata(cli);
    socket.is_absolute()
        && cli.is_absolute()
        && socket.canonicalize().is_ok_and(|path| path == *socket)
        && cli.canonicalize().is_ok_and(|path| path == *cli)
        && metadata.is_ok_and(|meta| {
            meta.file_type().is_socket()
                && meta.mode() & 0o077 == 0
                && identity(&meta) == mount.binding.socket_identity
        })
        && executable.is_ok_and(|meta| {
            meta.is_file()
                && meta.mode() & 0o6022 == 0
                && meta.mode() & 0o111 != 0
                && identity(&meta) == mount.cli_identity
        })
}

pub fn append(
    argv: &mut Vec<String>,
    mount: &LinuxResourceMount,
    workspace: &Path,
    guest_work: &Path,
    data_root: &Path,
    binds: &[&LinuxBind],
) -> io::Result<()> {
    let target = Path::new("/run/wefton-resource");
    let protected = [
        Path::new("/run"),
        Path::new("/var/run"),
        &mount.binding.pinned_socket,
    ];
    let protected_overlap = |source: &Path| {
        !source.canonicalize().is_ok_and(|path| {
            !data_root.starts_with(&path)
                && !protected.iter().any(|protected| overlap(&path, protected))
        })
    };
    if !verified_source(mount)
        || overlap(workspace, target)
        || overlap(guest_work, target)
        || protected_overlap(workspace)
        || workspace.starts_with(data_root)
        || binds
            .iter()
            .any(|bind| overlap(&bind.destination, target) || protected_overlap(&bind.source))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let text = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or(io::ErrorKind::InvalidInput)
    };
    argv.extend([
        "--dir".into(),
        text(target)?,
        "--dir".into(),
        BROKER_CLI_DIR.into(),
        "--ro-bind".into(),
        text(&mount.binding.pinned_socket)?,
        BROKER_SOCKET.into(),
        "--ro-bind".into(),
        text(&mount.cli)?,
        BROKER_CLI.into(),
    ]);
    Ok(())
}

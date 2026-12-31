use std::io::{Read, Write};
use std::path::Path;
use wefton_execution_ports::process::{
    StatusExcludeOutcome as Outcome, StatusExcludeSkipReason as Reason,
};

pub(super) const EXCLUDE_READ_LIMIT: usize = 1024 * 1024;

#[cfg(target_os = "linux")]
pub(super) fn apply_exclude_under_common(common: &Path, entry: &str) -> Result<Outcome, Reason> {
    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
    use rustix::io::Errno;
    use std::os::unix::fs::MetadataExt;

    let common_fd = open(
        common,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| Reason::PathIdentityUnconfirmed)?;

    let info_fd = match openat(
        &common_fd,
        "info",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => {
            match mkdirat(&common_fd, "info", Mode::from_raw_mode(0o755)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(_) => return Err(Reason::CreateDirectoryFailed),
            }
            match openat(
                &common_fd,
                "info",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(Errno::LOOP | Errno::NOTDIR) => return Err(Reason::PathOutsideGitDir),
                Err(_) => return Err(Reason::CreateDirectoryFailed),
            }
        }
        Err(Errno::LOOP | Errno::NOTDIR) => return Err(Reason::PathOutsideGitDir),
        Err(_) => return Err(Reason::PathIdentityUnconfirmed),
    };

    let read_fd = match openat(
        &info_fd,
        "exclude",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::LOOP) => return Err(Reason::PathOutsideGitDir),
        Err(Errno::NOENT) => {
            let create_fd = openat(
                &info_fd,
                "exclude",
                OFlags::WRONLY
                    | OFlags::CREATE
                    | OFlags::EXCL
                    | OFlags::APPEND
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o644),
            )
            .map_err(|err| {
                if err == Errno::LOOP {
                    Reason::PathOutsideGitDir
                } else {
                    Reason::WriteFailed
                }
            })?;
            let mut file = std::fs::File::from(create_fd);
            let line = format!("{entry}\n");
            file.write_all(line.as_bytes())
                .map_err(|_| Reason::WriteFailed)?;
            return Ok(Outcome::Applied);
        }
        Err(_) => return Err(Reason::ReadFailed),
    };

    let read_file = std::fs::File::from(read_fd);
    let read_meta = read_file.metadata().map_err(|_| Reason::ReadFailed)?;
    if !read_meta.file_type().is_file() || read_meta.len() > EXCLUDE_READ_LIMIT as u64 {
        return Err(Reason::ReadFailed);
    }
    let mut bytes = Vec::new();
    (&read_file)
        .take(EXCLUDE_READ_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Reason::ReadFailed)?;
    if bytes.len() > EXCLUDE_READ_LIMIT {
        return Err(Reason::ReadFailed);
    }
    let current = std::str::from_utf8(&bytes).map_err(|_| Reason::ReadFailed)?;
    if current.split(['\r', '\n']).any(|line| line.trim() == entry) {
        return Ok(Outcome::AlreadyPresent);
    }
    let prefix = if current.is_empty() || current.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let write_fd = openat(
        &info_fd,
        "exclude",
        OFlags::WRONLY | OFlags::APPEND | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| {
        if err == Errno::LOOP {
            Reason::PathOutsideGitDir
        } else {
            Reason::WriteFailed
        }
    })?;
    let mut write_file = std::fs::File::from(write_fd);
    let write_meta = write_file
        .metadata()
        .map_err(|_| Reason::PathIdentityUnconfirmed)?;
    if !write_meta.file_type().is_file()
        || write_meta.dev() != read_meta.dev()
        || write_meta.ino() != read_meta.ino()
    {
        return Err(Reason::PathIdentityUnconfirmed);
    }
    let line = format!("{prefix}{entry}\n");
    write_file
        .write_all(line.as_bytes())
        .map_err(|_| Reason::WriteFailed)?;
    Ok(Outcome::Applied)
}

#[cfg(not(target_os = "linux"))]
fn is_reparse_or_symlink(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub(super) fn apply_exclude_under_common(common: &Path, entry: &str) -> Result<Outcome, Reason> {
    let info = common.join("info");
    match std::fs::symlink_metadata(&info) {
        Ok(meta) => {
            if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return Err(Reason::PathOutsideGitDir);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(&info).map_err(|_| Reason::CreateDirectoryFailed)?;
            let meta =
                std::fs::symlink_metadata(&info).map_err(|_| Reason::PathIdentityUnconfirmed)?;
            if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return Err(Reason::PathOutsideGitDir);
            }
        }
        Err(_) => return Err(Reason::PathIdentityUnconfirmed),
    }

    let file_path = info.join("exclude");
    match std::fs::symlink_metadata(&file_path) {
        Ok(meta) => {
            if is_reparse_or_symlink(&meta) {
                return Err(Reason::PathOutsideGitDir);
            }
            if !meta.file_type().is_file() || meta.len() > EXCLUDE_READ_LIMIT as u64 {
                return Err(Reason::ReadFailed);
            }
            let mut open_read = std::fs::OpenOptions::new();
            open_read.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
                open_read.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
            }
            // A link has no business here and a fifo must refuse, never wait: the kind is
            // checked again on the open handle below.
            #[cfg(all(unix, not(target_os = "linux")))]
            {
                use std::os::unix::fs::OpenOptionsExt;
                open_read.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let read_file = open_read.open(&file_path).map_err(|_| Reason::ReadFailed)?;
            let handle_meta = read_file.metadata().map_err(|_| Reason::ReadFailed)?;
            if is_reparse_or_symlink(&handle_meta) || !handle_meta.file_type().is_file() {
                return Err(Reason::PathOutsideGitDir);
            }
            let mut bytes = Vec::new();
            (&read_file)
                .take(EXCLUDE_READ_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| Reason::ReadFailed)?;
            if bytes.len() > EXCLUDE_READ_LIMIT {
                return Err(Reason::ReadFailed);
            }
            let current = std::str::from_utf8(&bytes).map_err(|_| Reason::ReadFailed)?;
            if current.split(['\r', '\n']).any(|line| line.trim() == entry) {
                return Ok(Outcome::AlreadyPresent);
            }
            let prefix = if current.is_empty() || current.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            let mut open_write = std::fs::OpenOptions::new();
            open_write.append(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
                open_write.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
            }
            #[cfg(all(unix, not(target_os = "linux")))]
            {
                use std::os::unix::fs::OpenOptionsExt;
                open_write.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let mut write_file = open_write
                .open(&file_path)
                .map_err(|_| Reason::WriteFailed)?;
            let write_meta = write_file
                .metadata()
                .map_err(|_| Reason::PathIdentityUnconfirmed)?;
            if is_reparse_or_symlink(&write_meta) || !write_meta.file_type().is_file() {
                return Err(Reason::PathOutsideGitDir);
            }
            let line = format!("{prefix}{entry}\n");
            write_file
                .write_all(line.as_bytes())
                .map_err(|_| Reason::WriteFailed)?;
            Ok(Outcome::Applied)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut create = std::fs::OpenOptions::new();
            create.create_new(true).append(true);
            #[cfg(all(unix, not(target_os = "linux")))]
            {
                use std::os::unix::fs::OpenOptionsExt;
                create.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let mut handle = create.open(&file_path).map_err(|_| Reason::WriteFailed)?;
            let line = format!("{entry}\n");
            handle
                .write_all(line.as_bytes())
                .map_err(|_| Reason::WriteFailed)?;
            Ok(Outcome::Applied)
        }
        Err(_) => Err(Reason::ReadFailed),
    }
}

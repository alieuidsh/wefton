//! Only lock identities captured after Git acknowledged prepare qualify for cleanup.
use super::*;
use std::fs::{File, OpenOptions};

pub(in super::super) fn head_lock_path(git: &Git<'_>, cwd: &Path) -> Option<PathBuf> {
    git.stdout(cwd, &["rev-parse", "--git-path", "HEAD.lock"])
        .map(|path| cwd.join(path))
}

pub(in super::super) fn lock_paths(
    git: &Git<'_>,
    repo: &Repo,
    reference: &str,
) -> Option<[PathBuf; 3]> {
    let common = repo
        .path
        .join(git.stdout(&repo.path, &["rev-parse", "--git-common-dir"])?);
    Some([
        common.join(format!("{}.lock", repo.main_ref())),
        common.join(format!("{reference}.lock")),
        head_lock_path(git, &repo.path)?,
    ])
}

pub(super) struct RefLocks {
    paths: [PathBuf; 3],
    identities: [Option<String>; 3],
    // Keep the opened inodes pinned throughout the live transaction.
    files: [Option<File>; 3],
}

impl RefLocks {
    pub(super) fn new(git: &Git<'_>, repo: &Repo, reference: &str) -> Result<Self, WeftonError> {
        if !git.valid_branch(&repo.path, reference) {
            return Err(reviewed_mismatch());
        }
        Ok(Self {
            paths: lock_paths(git, repo, reference).ok_or_else(repo_unavailable)?,
            identities: [None, None, None],
            files: [None, None, None],
        })
    }

    pub(super) fn capture(&mut self, prepared_head: bool) {
        let count = if prepared_head { self.paths.len() } else { 2 };
        for ((path, identity), file) in self
            .paths
            .iter()
            .zip(&mut self.identities)
            .zip(&mut self.files)
            .take(count)
        {
            if let Ok(opened) = open_lock(path, false)
                && let Some(id) = lock_identity(&opened)
            {
                *identity = Some(id);
                *file = Some(opened);
            }
        }
    }

    pub(super) fn encoded(&self) -> JsonValue {
        JsonValue::Array(
            self.identities
                .iter()
                .map(|id| {
                    id.as_ref()
                        .map_or(JsonValue::Null, |id| JsonValue::String(id.clone()))
                })
                .collect(),
        )
    }

    pub(super) fn recorded(
        git: &Git<'_>,
        repo: &Repo,
        reference: &str,
        encoded: &JsonValue,
    ) -> Result<Self, WeftonError> {
        let mut locks = Self::new(git, repo, reference)?;
        match encoded {
            JsonValue::Null => {}
            JsonValue::Array(ids) if ids.len() == locks.paths.len() => {
                for (target, id) in locks.identities.iter_mut().zip(ids) {
                    match id {
                        JsonValue::String(id) if id.len() <= 100 => *target = Some(id.clone()),
                        JsonValue::Null => {}
                        _ => return Err(repo_unavailable()),
                    }
                }
            }
            _ => return Err(repo_unavailable()),
        }
        Ok(locks)
    }

    pub(super) fn release(self) {
        for (path, id) in self.paths.iter().zip(&self.identities) {
            if let Some(id) = id
                && let Ok(file) = open_lock(path, true)
                && lock_identity(&file).as_ref() == Some(id)
            {
                remove_lock(path, &file);
            }
        }
    }
}

pub(in super::super) fn open_lock(path: &Path, _delete: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const DELETE: u32 = 0x0001_0000;
        const GENERIC_READ: u32 = 0x8000_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
        if _delete {
            options.access_mode(DELETE | GENERIC_READ);
        }
    }
    options.open(path)
}

fn lock_identity(file: &File) -> Option<String> {
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(windows)]
    let (device, inode) = {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return None;
        }
        let info = winapi_util::file::information(file).ok()?;
        (info.volume_serial_number(), info.file_index())
    };
    let birth = metadata
        .created()
        .ok()
        .and_then(|when| when.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    Some(format!("{device}:{inode}:{birth}"))
}

#[cfg(target_os = "linux")]
fn remove_lock(path: &Path, file: &File) {
    use rustix::fs::{AtFlags, Mode, OFlags, open, statat, unlinkat};
    use std::os::unix::fs::MetadataExt;
    let (Some(parent), Some(name), Ok(metadata)) =
        (path.parent(), path.file_name(), file.metadata())
    else {
        return;
    };
    if let Ok(dir) = open(
        parent,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    ) && statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|entry| entry.st_dev == metadata.dev() && entry.st_ino == metadata.ino())
    {
        // Git's exclusive-create protocol keeps this entry in place until
        // its owner removes it. The transaction and the directory are pinned.
        let _ = unlinkat(&dir, name, AtFlags::empty());
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn remove_lock(_path: &Path, file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let disposition = FILE_DISPOSITION_INFO {
        DeleteFile: windows::core::BOOL(1).into(),
    };
    // SAFETY: this is the checked, borrowed handle and a valid disposition buffer.
    let _ = unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::addr_of!(disposition).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    };
}

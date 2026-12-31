//! Community sign-in storage. The runtime ID is the only variable component.
//! A launch may inspect an existing store, but only admission or login creates it.
use std::path::{Path, PathBuf};

const UNSAFE: &str = "community_login_reserved";
pub const MISSING: &str = "community_login_required";

fn parts(id: &str) -> Result<[&str; 3], &'static str> {
    if !id.strip_prefix("unverified.").is_some_and(|s| {
        (1..=32).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        return Err(UNSAFE);
    }
    Ok(["logins", "community", id])
}

#[cfg(target_os = "linux")]
fn directory(root: &Path, id: &str, create: bool) -> Result<PathBuf, &'static str> {
    use rustix::fs::{Mode, OFlags, fstat, mkdirat, open, openat};
    use rustix::io::Errno;
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY;
    if !root.is_absolute() || root.canonicalize().map_err(|_| UNSAFE)? != root {
        return Err(UNSAFE);
    }
    let mut parent = open(root, flags, Mode::empty()).map_err(|_| UNSAFE)?;
    let mut path = root.to_owned();
    for name in parts(id)? {
        path.push(name);
        if create {
            match mkdirat(&parent, name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(_) => return Err(UNSAFE),
            }
        }
        parent = openat(&parent, name, flags, Mode::empty())
            .map_err(|e| if e == Errno::NOENT { MISSING } else { UNSAFE })?;
        let meta = fstat(&parent).map_err(|_| UNSAFE)?;
        if meta.st_uid != rustix::process::geteuid().as_raw()
            || meta.st_mode & 0o022 != 0
            || (name == id && meta.st_mode & 0o777 != 0o700)
        {
            return Err(UNSAFE);
        }
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
pub fn existing(root: &Path, id: &str) -> Result<PathBuf, &'static str> {
    directory(root, id, false)
}

#[cfg(target_os = "linux")]
pub fn ensure(root: &Path, id: &str) -> Result<PathBuf, &'static str> {
    directory(root, id, true)
}

#[cfg(windows)]
pub fn ensure(root: &Path, id: &str) -> Result<PathBuf, &'static str> {
    use crate::WindowsLoginFiles;
    let mut path = root.to_owned();
    let mut held = Vec::new();
    for name in parts(id)? {
        let files = WindowsLoginFiles::open(&path).map_err(|_| UNSAFE)?;
        let (dir, _) = files.open_directory(name).map_err(|_| UNSAFE)?;
        held.push(dir);
        path.push(name);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sign_in_store_reopens_privately_and_rejects_non_ids() {
        let root = tempfile::tempdir().unwrap();
        let id = "unverified.demo";
        let path = ensure(root.path(), id).unwrap();
        assert_eq!(path, root.path().join("logins/community/unverified.demo"));
        assert_eq!(ensure(root.path(), id).unwrap(), path);
        assert!(ensure(root.path(), "unverified../other").is_err());
        #[cfg(target_os = "linux")]
        {
            std::fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(root.path(), &path).unwrap();
            assert!(existing(root.path(), id).is_err());
            assert!(ensure(root.path(), id).is_err());
        }
    }
}

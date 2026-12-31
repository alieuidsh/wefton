//! Owned test roots shared by code-index and its installed CLI tests.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct ScratchDir {
    pub path: PathBuf,
}

impl ScratchDir {
    pub fn new(label: &str) -> Self {
        static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
        #[cfg(unix)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        let base = std::env::temp_dir();
        for _ in 0..1000 {
            let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("wefton-ci-{label}-{}-{seq}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => return Self { path },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create scratch directory {}: {e}", path.display()),
            }
        }
        panic!(
            "1000 scratch directories already exist for {label} in {}",
            base.display()
        );
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        restore_access(&self.path);
        if let Err(err) = fs::remove_dir_all(&self.path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            let message = format!("cannot remove test root {}: {err}", self.path.display());
            if std::thread::panicking() {
                eprintln!("{message}");
            } else {
                panic!("{message}");
            }
        }
    }
}

fn restore_access(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_symlink() {
        return;
    }
    #[cfg(windows)]
    if meta.permissions().readonly() {
        let mut permissions = meta.permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "Windows clears the read-only attribute without changing Unix mode bits"
        )]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
    if !meta.is_dir() {
        return;
    }
    // Unix unlink needs write access to the parent. Leave regular files
    // alone because Git can hard-link them to objects outside the fixture.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
    }
    if let Ok(children) = fs::read_dir(path) {
        for child in children.flatten() {
            restore_access(&child.path());
        }
    }
}

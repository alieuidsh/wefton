use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(crate) fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}
pub(crate) struct FixtureDataDir(PathBuf);

impl FixtureDataDir {
    pub(crate) fn new() -> Self {
        let parent = std::path::absolute(std::env::temp_dir())
            .expect("resolve fixture temp directory / 解析測試暫存目錄");
        let pid = std::process::id();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        // Several test files include this module, each with its own counter.
        // The counter's address keeps their names apart: a path is removed
        // twice (here and by `FixtureCleanup`), so a name that another copy
        // could take in between would have its live directory deleted.
        let copy = std::ptr::from_ref(&NEXT) as usize;
        for _ in 0..1000 {
            let suffix = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = parent.join(format!("wefton fixture 資料-{pid}-{copy:x}-{suffix}"));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    panic!("cannot create fixture data directory / 無法建立測試資料目錄: {error}")
                }
            }
        }
        panic!(
            "1000 fixture directories already exist for PID {pid} in {}",
            parent.display()
        );
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for FixtureDataDir {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

pub(crate) struct FixtureCleanup(PathBuf);
impl FixtureCleanup {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self(path)
    }
}
impl Drop for FixtureCleanup {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

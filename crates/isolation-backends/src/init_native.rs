use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const LINUX_BACKENDS: [(&str, &str); 1] = [("bubblewrap", "bwrap")];

pub fn linux_binary(backend: &str) -> Option<&'static str> {
    LINUX_BACKENDS
        .iter()
        .find_map(|(name, binary)| (*name == backend).then_some(*binary))
}

pub fn version_runs(path: &Path) -> bool {
    wefton_foundation::spawn_gate::exclusive(|| {
        std::process::Command::new(path)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    })
    .is_ok_and(|status| status.success())
}

pub fn select_linux(mut find: impl FnMut(&str) -> Option<PathBuf>) -> Option<(String, PathBuf)> {
    LINUX_BACKENDS
        .into_iter()
        .find_map(|(backend, binary)| find(binary).map(|path| (backend.to_owned(), path)))
}

/// Finds the Linux sandbox backend on PATH. Other platforms have no container backend: Windows
/// isolates with its native backend, so nothing is searched for or started there.
pub fn probe() -> Option<(String, PathBuf)> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    select_linux(|name: &str| {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter_map(|dir| dir.join(name).canonicalize().ok())
            .find(|path| version_runs(path))
    })
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}

fn create_owner_only_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}
pub fn write(data_dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), WeftonError> {
    let error = |e: std::io::Error| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    };
    create_owner_only_dir_all(data_dir).map_err(error)?;
    match wefton_foundation::durable::create(path, bytes) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(error(e)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linux_probe_order_and_failure() {
        let mut calls = Vec::new();
        let selected = select_linux(|name| {
            calls.push(name.to_owned());
            Some(PathBuf::from(format!("/bin/{name}")))
        });
        assert_eq!(selected, Some(("bubblewrap".into(), "/bin/bwrap".into())));
        assert_eq!(calls, ["bwrap"]);
        assert_eq!(select_linux(|_| None), None);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn no_container_probe_off_linux() {
        assert_eq!(probe(), None);
    }
}

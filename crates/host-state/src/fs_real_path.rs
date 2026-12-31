use std::path::{Component, Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::PathRefusal;

#[allow(dead_code)]
enum Observation {
    Resolved(PathBuf),
    Io(std::io::Error),
    InvalidInput,
    Unsafe(PathBuf, PathRefusal),
    Unavailable,
}

fn resolve(root: &Path, path: &Path) -> Observation {
    if path.as_os_str().is_empty() {
        return Observation::Io(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    if !path.is_absolute()
        && path
            .components()
            .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
    {
        return Observation::InvalidInput;
    }
    if path.is_absolute() {
        return observe_path(path);
    }
    let root = match observe_path(root) {
        Observation::Resolved(root) => root,
        error => return error,
    };
    match std::fs::metadata(&root) {
        Ok(metadata) if metadata.is_dir() => observe_path(&root.join(path)),
        Ok(_) => Observation::Io(std::io::Error::other("data root is not a directory")),
        Err(error) => Observation::Io(error),
    }
}

fn observe_path(path: &Path) -> Observation {
    match canonicalize(path) {
        Ok(path) => Observation::Resolved(path),
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            Observation::Unsafe(path.to_path_buf(), PathRefusal::Link)
        }
        #[cfg(windows)]
        Err(error)
            if error.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME as i32) =>
        {
            Observation::Unsafe(path.to_path_buf(), PathRefusal::Link)
        }
        Err(error) => Observation::Io(error),
    }
}

fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            for ancestor in path.ancestors().skip(1) {
                if let Ok(metadata) = std::fs::metadata(ancestor) {
                    if metadata.is_dir() {
                        break;
                    }
                    return Err(std::io::Error::other("path component is not a directory"));
                }
            }
            Err(error)
        }
        result => result,
    }
}

fn map_observation(observation: Observation) -> Result<PathBuf, WeftonError> {
    match observation {
        Observation::Resolved(path) => Ok(path),
        Observation::Io(error) => Err(crate::fs_identity::io_error(&error)),
        Observation::Unsafe(path, cause) => Err(cause.at(&path)),
        Observation::InvalidInput => Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "invalid path".to_string(),
            details: Default::default(),
        }),
        Observation::Unavailable => Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "filesystem boundary is unavailable".to_string(),
            details: [(
                "reason".to_string(),
                JsonValue::String("filesystem_boundary_unavailable".to_string()),
            )]
            .into_iter()
            .collect(),
        }),
    }
}

pub(crate) fn real_path(root: &Path, path: &Path) -> Result<PathBuf, WeftonError> {
    map_observation(resolve(root, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult<T> = Result<T, Box<dyn std::error::Error>>;
    type Snapshot = Vec<(PathBuf, Vec<u8>)>;

    fn snapshot(root: &Path) -> TestResult<Snapshot> {
        fn visit(root: &Path, dir: &Path, entries: &mut Snapshot) -> TestResult<()> {
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                let name = path.strip_prefix(root)?.to_path_buf();
                let metadata = std::fs::symlink_metadata(&path)?;
                if metadata.file_type().is_symlink() {
                    let target = std::fs::read_link(&path)?;
                    entries.push((name, format!("link:{target:?}").into_bytes()));
                } else if metadata.is_dir() {
                    entries.push((name, b"directory".to_vec()));
                    visit(root, &path, entries)?;
                } else {
                    entries.push((name, std::fs::read(path)?));
                }
            }
            Ok(())
        }
        let mut entries = Vec::new();
        visit(root, root, &mut entries)?;
        entries.sort();
        Ok(entries)
    }

    #[test]
    fn case_8_synthetic_observations() -> TestResult<()> {
        let root = std::env::temp_dir().join(format!(
            "wefton-real-path-observations-{}",
            std::process::id()
        ));
        std::fs::create_dir(&root)?;
        std::fs::create_dir(root.join("child"))?;
        std::fs::write(root.join("child/file"), b"fixture bytes")?;
        let before = snapshot(&root)?;
        let unavailable = WeftonError {
            code: ErrorCode::Unsupported,
            message: "filesystem boundary is unavailable".to_string(),
            details: [(
                "reason".to_string(),
                JsonValue::String("filesystem_boundary_unavailable".to_string()),
            )]
            .into_iter()
            .collect(),
        };
        // Io_error carries the cause.
        let io = WeftonError {
            code: ErrorCode::IoError,
            message: "checked path could not be opened".to_string(),
            details: [(
                "cause".to_string(),
                JsonValue::String("io_error".to_string()),
            )]
            .into_iter()
            .collect(),
        };
        let cause = PathRefusal::Changed;
        let path = root.join("child");
        let error = map_observation(Observation::Unsafe(path.clone(), cause)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(error.details["reason"], JsonValue::String("EUNSAFE".into()));
        assert!(error.message.contains(&*path.to_string_lossy()));
        assert_eq!(snapshot(&root)?, before);
        assert_eq!(map_observation(Observation::Unavailable), Err(unavailable));
        assert_eq!(snapshot(&root)?, before);
        assert_eq!(
            map_observation(Observation::Io(std::io::Error::other("injected"))),
            Err(io),
        );
        assert_eq!(snapshot(&root)?, before);
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }
}

use super::*;
#[cfg(target_os = "linux")]
pub(crate) fn recorded_bubblewrap(data_dir: &Path) -> Result<PathBuf, WeftonError> {
    recorded_bubblewrap_at(
        data_dir,
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    )
}

pub(crate) fn recorded_bubblewrap_at(
    data_dir: &Path,
    end: std::time::Instant,
) -> Result<PathBuf, WeftonError> {
    const MAX_CONFIG: u64 = 65536;
    let path = data_dir.join("sandbox.json");
    if std::time::Instant::now() >= end {
        return Err(refused(
            ErrorCode::InvalidInput,
            "sandbox configuration read timed out",
            "bubblewrap_config_unavailable",
        ));
    }
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refused(
                ErrorCode::IoError,
                "sandbox configuration is a link",
                "bubblewrap_config_unavailable",
            ));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(refused(
                ErrorCode::IoError,
                "sandbox configuration is not a regular file",
                "bubblewrap_config_unavailable",
            ));
        }
        Ok(_) => {}
        Err(e) => {
            return Err(refused(
                ErrorCode::IoError,
                &format!("cannot read {}: {e}", path.display()),
                "bubblewrap_config_unavailable",
            ));
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NONBLOCK: i32 = 0o4000;
        const O_NOFOLLOW: i32 = 0o400000;
        options.custom_flags(O_NONBLOCK | O_NOFOLLOW);
    }
    let file = options.open(&path).map_err(|e| {
        refused(
            ErrorCode::IoError,
            &format!("cannot read {}: {e}", path.display()),
            "bubblewrap_config_unavailable",
        )
    })?;
    if !file.metadata().map(|meta| meta.is_file()).unwrap_or(false) {
        return Err(refused(
            ErrorCode::IoError,
            "sandbox configuration is not a regular file",
            "bubblewrap_config_unavailable",
        ));
    }
    use std::io::Read as _;
    let mut capped = file.take(MAX_CONFIG.saturating_add(1));
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if std::time::Instant::now() >= end {
            return Err(refused(
                ErrorCode::InvalidInput,
                "sandbox configuration read timed out",
                "bubblewrap_config_unavailable",
            ));
        }
        let size = capped.read(&mut chunk).map_err(|e| {
            refused(
                ErrorCode::IoError,
                &format!("cannot read {}: {e}", path.display()),
                "bubblewrap_config_unavailable",
            )
        })?;
        if size == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..size]);
        if bytes.len() as u64 > MAX_CONFIG {
            return Err(refused(
                ErrorCode::IoError,
                "sandbox configuration exceeds the size limit",
                "bubblewrap_config_unavailable",
            ));
        }
    }
    let config: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        refused(
            ErrorCode::InvalidInput,
            &format!("cannot parse {}: {e}", path.display()),
            "bubblewrap_config_invalid",
        )
    })?;
    config["executable"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| {
            refused(
                ErrorCode::InvalidInput,
                "sandbox executable missing",
                "bubblewrap_config_invalid",
            )
        })
}

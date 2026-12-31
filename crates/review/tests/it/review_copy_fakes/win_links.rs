use std::path::{Path, PathBuf};

pub(super) fn entry_key(path: &Path) -> std::io::Result<PathBuf> {
    let parent = super::fake_key(
        path.parent()
            .ok_or_else(|| std::io::Error::other("missing parent"))?,
    )?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("missing name"))?;
    Ok(parent.join(name.to_string_lossy().to_ascii_lowercase()))
}

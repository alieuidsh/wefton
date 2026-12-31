//! Takes the named members out of a verified gzip tar. Each file lands
//! whole or not at all: written beside its place, then renamed into it.

use super::catalog::Member;
use std::path::Path;

/// The member path without the archive's first folder (`name-1.2/lib/x`
/// and `lib/x` both answer to `lib/x`).
fn matches(entry: &Path, from: &str) -> bool {
    let mut parts = entry
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)));
    let whole: std::path::PathBuf = parts.clone().collect();
    if whole == Path::new(from) {
        return true;
    }
    parts.next();
    parts.collect::<std::path::PathBuf>() == Path::new(from)
}

pub(super) fn unpack(archive: &Path, dest: &Path, members: &[Member]) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    let file = std::fs::File::open(archive)?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut left: Vec<&Member> = members.iter().collect();
    for entry in tar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let Some(index) = left.iter().position(|m| matches(&path, &m.from)) else {
            continue;
        };
        let member = left.swap_remove(index);
        let target = dest.join(&member.to);
        let staged = dest.join(format!(".{}.tmp", member.to));
        let mut out = std::fs::File::create(&staged)?;
        std::io::copy(&mut entry, &mut out)?;
        out.sync_all()?;
        std::fs::rename(&staged, &target)?;
        if left.is_empty() {
            return Ok(());
        }
    }
    Err(std::io::Error::other(format!(
        "archive holds no {}",
        left.iter()
            .map(|m| m.from.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

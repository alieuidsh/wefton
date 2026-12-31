use super::runtime_launch::mask_manifests;
use std::path::{Path, PathBuf};
use wefton_transports::acp_manifest::{AcpManifest, embedded_manifests, manifest_login_dirs};

fn resolve_path(path: &Path, directory: bool) -> Result<PathBuf, &'static str> {
    let mut cursor = path;
    loop {
        match cursor.symlink_metadata() {
            Ok(meta) => {
                let base = cursor
                    .canonicalize()
                    .map_err(|_| "community_login_reserved")?;
                if (directory || cursor != path) && !meta.is_dir() && !base.is_dir() {
                    return Err("community_login_reserved");
                }
                return Ok(base.join(
                    path.strip_prefix(cursor)
                        .map_err(|_| "community_login_reserved")?,
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                cursor = cursor.parent().ok_or("community_login_reserved")?;
            }
            Err(_) => return Err("community_login_reserved"),
        }
    }
}
fn resolve(path: &Path) -> Result<PathBuf, &'static str> {
    resolve_path(path, true)
}
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

use wefton_contracts::runtime_list::resolve::Refusal;
fn invalid(reason: &'static str) -> Refusal {
    Refusal::new(reason, "login")
}

pub(crate) fn reserved(home: &Path) -> Result<Vec<PathBuf>, Refusal> {
    let embedded = embedded_manifests();
    let dirs = embedded
        .iter()
        .flat_map(manifest_login_dirs)
        .collect::<Vec<_>>();
    let mut occupied = vec![];
    let mut reserved =
        wefton_contracts::acp_manifest_facts::reserved_login_paths().collect::<Vec<_>>();
    reserved.extend(dirs.iter().filter_map(|s| s.strip_prefix("~/")));
    for relative in reserved {
        let path = home.join(relative);
        occupied.push(
            resolve_path(&path, false)
                .map_err(|reason| Refusal::new(reason, format!("~/{relative}")))?,
        );
    }
    Ok(occupied)
}

pub(crate) fn validate(root: &Path, candidate: &AcpManifest, home: &Path) -> Result<(), Refusal> {
    mask_manifests(root, Some(&candidate.id))?;
    if manifest_login_dirs(candidate).is_empty() {
        return Ok(());
    }
    let home = home
        .canonicalize()
        .map_err(|_| invalid("community_login_reserved"))?;
    let data = resolve(root).map_err(invalid)?;
    let occupied = reserved(&home)?;
    // Each community ID has a separate store and guest home. A peer's
    // declaration does not reserve the same spelling in this guest.
    for dir in manifest_login_dirs(candidate) {
        let path = home.join(
            dir.strip_prefix("~/")
                .ok_or_else(|| invalid("community_login_reserved"))?,
        );
        let resolved = resolve(&path).map_err(invalid)?;
        if resolved != path
            || resolved == home
            || overlaps(&resolved, &data)
            || occupied.iter().any(|other| overlaps(&resolved, other))
        {
            return Err(invalid("community_login_reserved"));
        }
    }
    Ok(())
}

//! Read-only Linux bubblewrap exposure of a single repository's live code-index base,
//! optional own space overlay, and their two `CURRENT` pointer files.
//!
//! Only the exact live files are read-only bound under `/run/wefton-index`; nothing else
//! under `<data>/index` (neither sibling space overlays nor other repositories) is exposed.

#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};

/// Fixed read-only guest directory where a space's code-index files are mounted.
#[cfg(target_os = "linux")]
pub const INDEX_MOUNT_DIR: &str = "/run/wefton-index";

/// Environment variable telling in-space `wefton find` where the read-only index files live.
pub const INDEX_DIR_ENV: &str = "WEFTON_CODE_INDEX_DIR";

/// Environment variable carrying the mounted repository id inside the space.
pub const INDEX_REPO_ENV: &str = "WEFTON_CODE_INDEX_REPO_ID";

/// Environment variable carrying the mounted space id inside the space (when an overlay is exposed).
pub const INDEX_SPACE_ENV: &str = "WEFTON_CODE_INDEX_SPACE_ID";

/// Optional per-space overlay files exposed alongside the live base generation.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeIndexOverlayMount {
    pub space_id: String,
    pub pointer_name: String,
    pub pointer_path: PathBuf,
    pub db_name: String,
    pub db_path: PathBuf,
}

/// Verified host files for one space's read-only code-index exposure.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeIndexMount {
    pub repo_id: String,
    pub base_pointer: PathBuf,
    pub base_db_name: String,
    pub base_db: PathBuf,
    pub overlay: Option<CodeIndexOverlayMount>,
}

#[cfg(target_os = "linux")]
impl CodeIndexMount {
    /// Return every `(host_source, guest_destination)` read-only bind pair this mount creates.
    pub fn ro_binds(&self) -> Vec<(PathBuf, PathBuf)> {
        let dir = Path::new(INDEX_MOUNT_DIR);
        let mut binds = vec![
            (self.base_pointer.clone(), dir.join("CURRENT")),
            (self.base_db.clone(), dir.join(&self.base_db_name)),
        ];
        if let Some(ov) = &self.overlay {
            binds.push((ov.pointer_path.clone(), dir.join(&ov.pointer_name)));
            binds.push((ov.db_path.clone(), dir.join(&ov.db_name)));
        }
        binds
    }
}

#[cfg(target_os = "linux")]
fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[cfg(target_os = "linux")]
fn safe_hex(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(target_os = "linux")]
fn strip_optional_gen_suffix(stem: &str) -> &str {
    if let Some((left, right)) = stem.rsplit_once("-g")
        && !right.is_empty()
        && right.bytes().all(|b| b.is_ascii_digit())
    {
        return left;
    }
    stem
}

#[cfg(target_os = "linux")]
fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[cfg(target_os = "linux")]
fn verified_regular_in(path: &Path, expected_dir: &Path, expected_name: &str) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(canonical) = path.canonicalize() else {
        return false;
    };
    if canonical != path {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    path.parent() == Some(expected_dir)
        && path.file_name().and_then(|n| n.to_str()) == Some(expected_name)
}

#[cfg(target_os = "linux")]
fn pointer_matches_live_db(
    pointer_path: &Path,
    expected_repo_id: &str,
    expected_kind: &str,
    expected_space_id: Option<&str>,
    expected_filename: &str,
) -> bool {
    let Ok(raw) = std::fs::read_to_string(pointer_path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    val.get("repo_id").and_then(serde_json::Value::as_str) == Some(expected_repo_id)
        && val
            .get("generation_kind")
            .and_then(serde_json::Value::as_str)
            == Some(expected_kind)
        && val.get("filename").and_then(serde_json::Value::as_str) == Some(expected_filename)
        && val.get("space_id").and_then(serde_json::Value::as_str) == expected_space_id
}

/// Verify that `mount` is bound strictly to the authorized launch repository and space identity.
#[cfg(target_os = "linux")]
pub fn verified_scope(
    mount: &CodeIndexMount,
    expected_repo_id: &str,
    role: &str,
    agent_id: &str,
) -> bool {
    if !safe_segment(expected_repo_id) || mount.repo_id != expected_repo_id {
        return false;
    }
    if let Some(ov) = &mount.overlay {
        if !safe_segment(&ov.space_id) {
            return false;
        }
        if role != "reviewer" && ov.space_id != agent_id {
            return false;
        }
    }
    true
}

#[cfg(target_os = "linux")]
pub(crate) fn verified_source(mount: &CodeIndexMount, data_root: &Path) -> bool {
    if !safe_segment(&mount.repo_id) {
        return false;
    }
    let Ok(canon_data) = data_root.canonicalize() else {
        return false;
    };
    let expected_repo_dir = canon_data.join("index").join(&mount.repo_id);
    let Some(base_commit) = mount
        .base_db_name
        .strip_prefix("base-")
        .and_then(|s| s.strip_suffix(".db"))
        .map(strip_optional_gen_suffix)
    else {
        return false;
    };
    if !safe_hex(base_commit) {
        return false;
    }
    if !verified_regular_in(&mount.base_pointer, &expected_repo_dir, "CURRENT")
        || !verified_regular_in(&mount.base_db, &expected_repo_dir, &mount.base_db_name)
        || !pointer_matches_live_db(
            &mount.base_pointer,
            &mount.repo_id,
            "base",
            None,
            &mount.base_db_name,
        )
    {
        return false;
    }
    if let Some(ov) = &mount.overlay {
        if !safe_segment(&ov.space_id) {
            return false;
        }
        let expected_ptr = format!("CURRENT-{}", ov.space_id);
        let expected_prefix = format!("space-{}-", ov.space_id);
        let Some(ov_commit) = ov
            .db_name
            .strip_prefix(&expected_prefix)
            .and_then(|s| s.strip_suffix(".db"))
            .map(strip_optional_gen_suffix)
        else {
            return false;
        };
        if ov.pointer_name != expected_ptr || !safe_hex(ov_commit) {
            return false;
        }
        if !verified_regular_in(&ov.pointer_path, &expected_repo_dir, &ov.pointer_name)
            || !verified_regular_in(&ov.db_path, &expected_repo_dir, &ov.db_name)
            || !pointer_matches_live_db(
                &ov.pointer_path,
                &mount.repo_id,
                "overlay",
                Some(&ov.space_id),
                &ov.db_name,
            )
        {
            return false;
        }
    }
    true
}

#[cfg(target_os = "linux")]
pub fn append(
    argv: &mut Vec<String>,
    mount: &CodeIndexMount,
    workspace: &Path,
    guest_work: &Path,
    data_root: &Path,
    binds: &[&wefton_execution_ports::linux_launch_inputs::LinuxBind],
) -> io::Result<()> {
    let target = Path::new(INDEX_MOUNT_DIR);
    if !verified_source(mount, data_root)
        || overlap(workspace, target)
        || overlap(guest_work, target)
        || binds.iter().any(|bind| overlap(&bind.destination, target))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let text = |path: &Path| {
        path.to_str()
            .filter(|p| !p.chars().any(char::is_control))
            .map(str::to_owned)
            .ok_or(io::ErrorKind::InvalidInput)
    };
    argv.extend(["--tmpfs".into(), INDEX_MOUNT_DIR.into()]);
    for (src, dst) in mount.ro_binds() {
        argv.extend(["--ro-bind".into(), text(&src)?, text(&dst)?]);
    }
    argv.extend(["--remount-ro".into(), INDEX_MOUNT_DIR.into()]);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathKey {
    text: String,
}

pub fn paths_case_insensitive(platform: &str) -> bool {
    platform == "win32" || platform == "darwin"
}

pub fn path_key(path: &str, platform: &str) -> crate::core_path_key::PathKey {
    let text = if paths_case_insensitive(platform) {
        path.to_lowercase()
    } else {
        path.to_string()
    };
    PathKey { text }
}

pub fn path_key_text(key: &crate::core_path_key::PathKey) -> &str {
    &key.text
}

/// Canonical data-dir layout for writer worktrees: new trees live under
/// `<data>/worktrees/<project>/<leaf>`; trees created before that layout
/// live at the legacy `<data>/<project>/<leaf>`. This is the single place
/// that spells either layout.
pub const WORKTREES_DIR_NAME: &str = "worktrees";

/// The dispatcher's whole file view: `<data>/dispatch-packs/<project>/<agent>`, holding the pack
/// and the brief of its current turn. The host writes it; the dispatcher reads it and nothing else.
pub const DISPATCH_PACKS_DIR_NAME: &str = "dispatch-packs";

/// The mod store: `<data>/mods/<digest>/` holds one checked mod copy per content digest.
pub const MODS_DIR_NAME: &str = "mods";

pub fn dispatch_pack_dir(
    data_dir: &std::path::Path,
    project_id: &str,
    agent_id: &str,
) -> std::path::PathBuf {
    data_dir
        .join(DISPATCH_PACKS_DIR_NAME)
        .join(project_id)
        .join(agent_id)
}

/// True when `value` is exactly one normal path component: not empty, not `.` or `..`, and with
/// no separator, root or drive in it.
pub fn is_single_normal_component(value: &str) -> bool {
    let mut parts = std::path::Path::new(value).components();
    matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == value)
        && parts.next().is_none()
}

/// [`dispatch_pack_dir`] for a project id and an agent id that are each one normal path
/// component; `None` otherwise, so no id can steer the folder out of `dispatch-packs`. The host
/// that writes the pack and the policy that admits the launch both use it, so they cannot
/// disagree about the folder.
pub fn checked_dispatch_pack_dir(
    data_dir: &std::path::Path,
    project_id: &str,
    agent_id: &str,
) -> Option<std::path::PathBuf> {
    (is_single_normal_component(project_id) && is_single_normal_component(agent_id))
        .then(|| dispatch_pack_dir(data_dir, project_id, agent_id))
}

/// The store folder of one mod digest; `None` unless the digest is exactly
/// 64 lowercase hex digits, so no record value can steer the path elsewhere.
pub fn checked_mod_digest_dir(
    data_dir: &std::path::Path,
    digest: &str,
) -> Option<std::path::PathBuf> {
    let ok = digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    ok.then(|| data_dir.join(MODS_DIR_NAME).join(digest))
}

/// The host-only staging directory beside an automatically allocated worktree.
pub fn worker_copy_journal(leaf: &std::ffi::OsStr) -> String {
    let digest = crate::sha256_hex::sha256_hex(leaf.as_encoded_bytes());
    format!(".wefton-copy-{digest}")
}

pub fn writer_worktree_root(data_dir: &std::path::Path, project_id: &str) -> std::path::PathBuf {
    data_dir.join(WORKTREES_DIR_NAME).join(project_id)
}

pub fn writer_worktree_path(
    data_dir: &std::path::Path,
    project_id: &str,
    leaf: &str,
) -> std::path::PathBuf {
    writer_worktree_root(data_dir, project_id).join(leaf)
}

pub fn legacy_writer_worktree_root(
    data_dir: &std::path::Path,
    project_id: &str,
) -> std::path::PathBuf {
    data_dir.join(project_id)
}

/// Whether a data-dir-relative path belongs to the worktrees store: the
/// canonical `worktrees/` tree, or a legacy `<project_id>/<leaf>/...` tree
/// (project ids are the only valid opaque ids used as top-level dirs).
pub fn is_worktree_store_path(rel: &std::path::Path) -> bool {
    let mut parts = rel.iter();
    let Some(first) = parts.next().and_then(|part| part.to_str()) else {
        return false;
    };
    first == WORKTREES_DIR_NAME
        || (crate::core_ids::validate_id(first).is_ok() && parts.next().is_some())
}

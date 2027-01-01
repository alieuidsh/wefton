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

/// A fresh allocation identifies its seat, starting commit and one attempt.
/// Neither an old leaf nor a branch supplied by the user becomes a path.
pub fn fresh_worktree_leaf(agent: &str, base: &str, id: &str) -> String {
    let owner = crate::sha256_hex(agent.as_bytes());
    format!("wefton-fresh-{}-{base}-{id}", &owner[..16])
}

/// Return the starting commit and allocation id only for our exact naming.
pub fn fresh_worktree_parts(leaf: &str) -> Option<(&str, &str, &str)> {
    let (owner, rest) = leaf.strip_prefix("wefton-fresh-")?.split_once('-')?;
    let (base, id) = rest.split_once('-')?;
    let hex = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
    };
    (owner.len() == 16
        && hex(owner)
        && matches!(base.len(), 40 | 64)
        && hex(base)
        && id.starts_with("fresh_")
        && crate::core_ids::validate_id(id).is_ok())
    .then_some((owner, base, id))
}

pub fn fresh_worktree_for(leaf: &str, agent: &str) -> bool {
    fresh_worktree_parts(leaf)
        .is_some_and(|(owner, _, _)| crate::sha256_hex(agent.as_bytes()).starts_with(owner))
}

/// Allocation and retention must exclude each other even before a seat owns the path.
pub fn worker_copy_lock(path: &str) -> std::path::PathBuf {
    let identity = crate::sha256_hex(path.as_bytes());
    format!("locks/worker-copy-{identity}.lock").into()
}

#[cfg(test)]
mod freshnew {
    use super::*;

    #[test]
    fn only_the_allocated_seat_and_exact_attempt_are_recognized() {
        let base = "b".repeat(40);
        let id = "fresh_123456789abcdef0123456789abcdef0";
        let name = fresh_worktree_leaf("seat", &base, id);
        assert!(fresh_worktree_for(&name, "seat"));
        assert!(!fresh_worktree_for(&name, "another seat"));
        let (_, start, attempt) = fresh_worktree_parts(&name).unwrap();
        assert_eq!(start, base);
        assert_eq!(attempt, id);
        for wrong in [
            format!("{name}-2"),
            format!("{name}/work"),
            name.replace("fresh_", "other_"),
            name.replace(&base, "main"),
            name.to_uppercase(),
        ] {
            assert!(fresh_worktree_parts(&wrong).is_none());
        }
    }
}

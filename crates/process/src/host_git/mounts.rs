use super::*;

/// What kind of git subcommand is running (governs the narrow Wall 1 exception).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubcommandKind {
    Ordinary,
    WorktreeAdd,
    Submodule,
}

/// Role of one git admin folder in reach.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminKind {
    Primary,
    WorktreeAdmin,
    ModuleAdmin,
}

/// One git admin folder discovered in reach of a confined command.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub(crate) struct AdminTarget {
    pub path: PathBuf,
    pub kind: AdminKind,
}

/// Existing instruction entries bound read-only in every git admin folder
/// by Wall 1. Absent entries are left absent: nothing of ours ever creates
/// files or folders inside a person's `.git`.
#[cfg(target_os = "linux")]
pub(crate) const WALL1_RO_ENTRIES: &[&str] = &[
    "config",
    "config.worktree",
    "commondir",
    "gitdir",
    "hooks",
    "info",
];

/// Bounds of the admin discovery below: at most 512 worktree entries per
/// admin folder, 512 visited module entries, depth 16. A breached bound
/// refuses the confined command by name instead of protecting half.
#[cfg(target_os = "linux")]
const WALL1_DISCOVERY_LIMIT: usize = 512;
#[cfg(target_os = "linux")]
const WALL1_DISCOVERY_DEPTH: usize = 16;

/// Refuse the confined command because a Wall 1 discovery bound was
/// breached: the message names the command, so the person knows what to run
/// themselves. Starts with `cannot run git in` like the other boundary
/// refusals, so the runners show it as the message itself.
#[cfg(target_os = "linux")]
pub(super) fn discovery_refusal(root: &Path, subcommand: &str, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "cannot run git in {}: git {subcommand} refused: {what}; split the repository or run this step yourself / 無法在 {} 執行 git：已拒絕 git {subcommand}：{what}；請拆分儲存庫或親自執行此步驟",
            root.display(),
            root.display()
        ),
    )
}

/// Classify the git subcommand for the narrow Wall 1 exception.
#[cfg(target_os = "linux")]
pub(super) fn subcommand_kind(args: &[OsString]) -> SubcommandKind {
    use wefton_execution_ports::process::git_subcommand_at;
    let spelled: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let refs: Vec<&str> = spelled.iter().map(|word| word.as_ref()).collect();
    let at = git_subcommand_at(&refs);
    match (refs.get(at).copied(), refs.get(at + 1).copied()) {
        (Some("worktree"), Some("add")) => SubcommandKind::WorktreeAdd,
        (Some("submodule"), _) => SubcommandKind::Submodule,
        _ => SubcommandKind::Ordinary,
    }
}

/// Recursively discover existing submodule git admin directories under `modules_dir`.
/// Fail-closed: a breached bound is an error, never a silent truncation.
#[cfg(target_os = "linux")]
fn discover_module_admins(
    modules_dir: &Path,
    out: &mut std::collections::BTreeMap<PathBuf, AdminKind>,
    root: &Path,
    subcommand: &str,
) -> io::Result<()> {
    let mut stack = vec![(modules_dir.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > WALL1_DISCOVERY_DEPTH {
            return Err(discovery_refusal(
                root,
                subcommand,
                "submodule nesting exceeds depth 16",
            ));
        }
        if visited >= WALL1_DISCOVERY_LIMIT {
            return Err(discovery_refusal(
                root,
                subcommand,
                "more than 512 submodule folders",
            ));
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > WALL1_DISCOVERY_LIMIT {
                return Err(discovery_refusal(
                    root,
                    subcommand,
                    "more than 512 submodule folders",
                ));
            }
            let path = entry.path();
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if !meta.is_dir() || meta.is_symlink() {
                continue;
            }
            let is_admin = path.join("HEAD").symlink_metadata().is_ok()
                || path.join("config").symlink_metadata().is_ok()
                || (path
                    .join("objects")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
                    && path
                        .join("refs")
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_dir()));
            if is_admin {
                let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                out.entry(canon).or_insert(AdminKind::ModuleAdmin);
                let nested = path.join("modules");
                if nested
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !m.is_symlink())
                {
                    stack.push((nested, depth + 1));
                }
            } else {
                stack.push((path, depth + 1));
            }
        }
    }
    Ok(())
}

/// Add a primary git admin folder plus all of its existing `worktrees/<id>`
/// and `modules/**` admin folders. Fail-closed: a breached bound refuses
/// the confined command by name instead of protecting half.
#[cfg(target_os = "linux")]
pub(super) fn add_admin_with_children(
    admin: &Path,
    kind: AdminKind,
    out: &mut std::collections::BTreeMap<PathBuf, AdminKind>,
    root: &Path,
    subcommand: &str,
) -> io::Result<()> {
    let Ok(meta) = admin.symlink_metadata() else {
        return Ok(());
    };
    if !meta.is_dir() || meta.is_symlink() {
        return Ok(());
    }
    let canon = std::fs::canonicalize(admin).unwrap_or_else(|_| admin.to_path_buf());
    out.entry(canon.clone()).or_insert(kind);
    let worktrees = canon.join("worktrees");
    if worktrees
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !m.is_symlink())
        && let Ok(entries) = std::fs::read_dir(&worktrees)
    {
        let mut seen = 0usize;
        for entry in entries.flatten() {
            seen += 1;
            if seen > WALL1_DISCOVERY_LIMIT {
                return Err(discovery_refusal(
                    root,
                    subcommand,
                    "more than 512 linked worktrees",
                ));
            }
            let wt = entry.path();
            if wt
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && !m.is_symlink())
            {
                let wt_canon = std::fs::canonicalize(&wt).unwrap_or(wt);
                out.entry(wt_canon.clone())
                    .or_insert(AdminKind::WorktreeAdmin);
                let wt_modules = wt_canon.join("modules");
                if wt_modules
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !m.is_symlink())
                {
                    discover_module_admins(&wt_modules, out, root, subcommand)?;
                }
            }
        }
    }
    let modules = canon.join("modules");
    if modules
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !m.is_symlink())
    {
        discover_module_admins(&modules, out, root, subcommand)?;
    }
    Ok(())
}

/// Emit Wall 1 mounts for every git admin folder in reach, symlink targets
/// inside the workspace/admin, and `core.hooksPath` / `include.path` entries
/// pointing strictly into the worktree. Every admin folder is bound onto
/// itself first so it cannot be renamed away.
#[cfg(target_os = "linux")]
pub(super) fn emit_wall1_mounts(
    args: &mut Vec<OsString>,
    root: &Path,
    spelled: Option<&Path>,
    admins: &[AdminTarget],
    subcommand: SubcommandKind,
    ro_symlink_targets: &[PathBuf],
    ro_worktree_instructions: &[PathBuf],
) {
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let bind_with_spelled = |args: &mut Vec<OsString>, flag: &str, path: &Path| {
        args.extend([flag.into(), path.into(), path.into()]);
        if let Some(sp) = spelled
            && let Ok(rel) = path.strip_prefix(&root_canon)
        {
            let mirror = sp.join(rel);
            if mirror != path {
                args.extend([flag.into(), path.into(), mirror.into()]);
            }
        }
    };
    let mut ro_bound = std::collections::BTreeSet::new();
    for admin in admins {
        if !admin.path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        // Make each admin folder a mount point of its own so it cannot be renamed away.
        bind_with_spelled(args, "--bind", &admin.path);
        for &name in WALL1_RO_ENTRIES {
            if admin.kind == AdminKind::ModuleAdmin
                && subcommand == SubcommandKind::Submodule
                && name == "config"
            {
                continue;
            }
            let sub = admin.path.join(name);
            let Ok(meta) = sub.symlink_metadata() else {
                continue;
            };
            if meta.is_symlink() {
                // Do not touch a symlink: an existing link is the person's
                // own and stays as it is, while targets inside the
                // workspace/admin are bound read-only below.
                continue;
            }
            bind_with_spelled(args, "--ro-bind", &sub);
            ro_bound.insert(sub);
        }
        // Existing objects/info/alternates file stays read-only too.
        let alternates = admin.path.join("objects/info/alternates");
        if alternates
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !m.is_symlink())
        {
            bind_with_spelled(args, "--ro-bind", &alternates);
            ro_bound.insert(alternates);
        }
    }
    let safe_ro_target = |target: &Path| -> bool {
        if !target.symlink_metadata().is_ok() {
            return false;
        }
        let Ok(canon) = std::fs::canonicalize(target) else {
            return false;
        };
        if root_canon.starts_with(&canon) {
            return false;
        }
        if admins
            .iter()
            .any(|adm| adm.path == canon || adm.path.starts_with(&canon))
        {
            return false;
        }
        canon.starts_with(&root_canon) || admins.iter().any(|adm| canon.starts_with(&adm.path))
    };
    for target in ro_symlink_targets.iter().chain(ro_worktree_instructions) {
        if safe_ro_target(target)
            && let Ok(canon) = std::fs::canonicalize(target)
            && ro_bound.insert(canon.clone())
        {
            bind_with_spelled(args, "--ro-bind", &canon);
        }
    }
}

/// The targets of existing instruction entries that are symbolic links:
/// candidates for a read-only bind when they resolve inside the work tree
/// or an admin folder (checked again by the mounts).
#[cfg(target_os = "linux")]
pub(super) fn wall1_symlink_targets(admins: &[AdminTarget]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for admin in admins {
        for &name in WALL1_RO_ENTRIES {
            let sub = admin.path.join(name);
            if sub.symlink_metadata().is_ok_and(|m| m.is_symlink())
                && let Ok(target) = std::fs::read_link(&sub)
            {
                let abs = if target.is_absolute() {
                    target
                } else {
                    admin.path.join(target)
                };
                out.push(abs);
            }
        }
    }
    out
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::host_git::test_support::*;
    use wefton_foundation::git_repo::GitRepo;

    /// The person's own checkout confines existing instruction entries
    /// read-only — config, hooks, info — over the writable workspace bind,
    /// while absent entries (config.worktree, commondir, gitdir) are left
    /// absent and never created.
    #[test]
    fn person_checkout_confines_git_instruction_entries() {
        let base = folder("ownro");
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(repo.join(".git/info")).unwrap();
        std::fs::write(repo.join(".git/config"), "[core]\n").unwrap();
        let prepared = repo_direct_with(true, &repo, &["status"]).unwrap();
        assert!(prepared.confined, "person checkout is confined");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let root = repo.canonicalize().unwrap().to_string_lossy().into_owned();
        let bind_at = words
            .windows(3)
            .position(|trio| trio[0] == "--bind" && trio[1] == root && trio[2] == root)
            .expect("the workspace bind");
        for name in ["config", "hooks", "info"] {
            let sub = repo.join(".git").join(name).to_string_lossy().into_owned();
            let ro_at = words
                .windows(3)
                .position(|trio| trio[0] == "--ro-bind" && trio[1] == sub && trio[2] == sub)
                .unwrap_or_else(|| panic!("{name} rides read-only: {words:?}"));
            assert!(
                ro_at > bind_at,
                "{name} mounts over the writable bind: {words:?}"
            );
        }
        for absent in ["config.worktree", "commondir", "gitdir"] {
            assert!(
                !repo.join(".git").join(absent).exists(),
                "{absent} must be left absent"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Absent instruction entries are left absent: nothing of ours ever
    /// creates files or folders inside a person's `.git`. Existing entries
    /// stay bound read-only.
    #[test]
    fn missing_instruction_entries_are_made_with_their_kind() {
        let base = folder("ownmask");
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/config"), "[core]\n").unwrap();
        let prepared = repo_direct_with(true, &repo, &["status"]).unwrap();
        assert!(prepared.confined, "person checkout is confined");
        for absent in ["hooks", "info", "config.worktree", "commondir", "gitdir"] {
            assert!(
                !repo.join(".git").join(absent).exists(),
                "{absent} must be left absent"
            );
        }
        assert!(
            has_bind(&prepared, "--ro-bind", &repo.join(".git/config")),
            "existing config rides read-only: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The known common folder of a seat's worktree binds existing
    /// instruction entries read-only and leaves absent entries absent.
    #[test]
    // gitrepo-reviewed: known_common_masks_missing_instruction_entries
    // HOSTGITB unit and integration fixtures supply their own temporary
    // repository arguments and the linked seat's verified common directory.
    fn known_common_masks_missing_instruction_entries() {
        let base = folder("knownmask");
        let (_main, common, wt) = seat_fixture(&base);
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(common.join("config"), "[core]\n").unwrap();
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(common.join("refs")).unwrap();
        let repo = GitRepo::seat_record(&wt, &verified(&common));
        let known = known_from_repo(&repo).expect("seat record names its folder");
        let prepared = confined_or_direct_with(
            &wt,
            ["status"].iter().map(OsString::from).collect(),
            &BTreeMap::new(),
            Some(&known),
            false,
            None,
            true,
        )
        .unwrap();
        assert!(prepared.confined, "seat worktree is confined");
        for absent in ["config.worktree", "commondir", "gitdir", "hooks", "info"] {
            assert!(
                !common.join(absent).exists(),
                "{absent} must be left absent in common folder"
            );
        }
        assert!(
            has_bind(&prepared, "--ro-bind", &common.join("config")),
            "existing config rides read-only: {:?}",
            prepared.args
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

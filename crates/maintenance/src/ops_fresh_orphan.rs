//! Only fresh siblings whose contents still agree with their starting commit
//! qualify. Every unproved case returns to the ordinary keep-and-tell path.
use super::{PreLock, copy_keep::CopyBudget, inventory};
use crate::ops_cleanup::git_output_at;
use std::path::Path;
use wefton_feature_ports::{agents::AgentService, main_ref};
use wefton_foundation::core_path_key::{fresh_worktree_parts, worker_copy_lock};
use wefton_foundation::git_repo::GitRepo;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};
use wefton_state_ports::store::{LockOptions, default_lock_options};

pub(super) fn remove(
    pass: &PreLock<'_>,
    agents: &dyn AgentService,
    path: &Path,
    budget: &mut CopyBudget,
) -> Option<()> {
    let leaf = path.file_name()?.to_str()?;
    let (_, base, id) = fresh_worktree_parts(leaf)?;
    let project = &pass.request.project.id;
    let repo = Path::new(pass.request.project.repo.as_deref()?);
    let name = path.to_str()?;
    let fs = pass.state.filesystem();
    let options = LockOptions {
        timeout: std::time::Duration::ZERO,
        ..default_lock_options()
    };
    // The same lock as spawn and fresh, held from before mkdir through
    // publication. An inventory taken before this lock can be stale.
    let _allocation = pass
        .state
        .store()
        .acquire_file_lock(&worker_copy_lock(name), &options)
        .ok()?;
    if fs.real_path(path).ok()? != path
        || inventory(pass.state, agents, project)
            .ok()?
            .contains_key(path)
        || pass.process.folder_in_use(path)
        || !budget.available()
    {
        return None;
    }
    let identity = fs.checked_path(path, false).ok()?.identity()?;
    let root = fs.real_path(Path::new(".")).ok()?;
    let copy = pass.copy(&root, path).ok()?;
    let git = |args: &[&str]| git_output_at(pass.process, &root, repo, args, &copy.record).ok();
    let row = pass.state.store().get("projects", project).ok()??;
    let main = main_ref::effective_main_ref(main_ref::stored_main_ref(&row.fields).ok()?).ok()?;
    git(&["merge-base", "--is-ancestor", base, &main])?;
    let list = git(&["worktree", "list", "--porcelain", "-z"])?;
    let prefix = format!("worktree {name}\0");
    let mut entries = list
        .split("\0\0")
        .filter_map(|entry| entry.strip_prefix(&prefix));
    let entry = entries.next();
    if entries.next().is_some() {
        return None;
    }
    let parent = path.parent()?;
    let directory = fs
        .acquire(&AcquisitionRequest {
            registered_source: parent.into(),
            authorized_identity: fs.checked_path(parent, false).ok()?.identity()?,
        })
        .ok()?;
    let relative = Path::new(leaf);
    let check = || (directory.stat(relative).ok()?? == identity).then_some(());
    check()?;
    let pointer = relative.join(".git");
    let dotgit = directory.stat(&pointer).ok()?;
    let fresh_ref = format!("refs/heads/wefton/fresh/{id}");
    let normal = format!("HEAD {base}\0branch {fresh_ref}");
    let initializing = entry.and_then(|record| record.strip_suffix("\0locked initializing"));
    let seat = GitRepo::seat_or_made(path, copy.record.verified());
    let here = |args: &[&str]| git_output_at(pass.process, &root, path, args, &seat).ok();
    let remove_empty = || {
        if !directory
            .list_entries_bounded(relative, 1, 512)
            .ok()?
            .is_empty()
        {
            return None;
        }
        check()?;
        directory
            .acquire_owned(relative, &identity, "fresh")
            .ok()?
            .remove()
            .ok()
    };

    if entry.is_none() && dotgit.is_none() {
        // rmdir refuses even one late file.
        budget.take().then_some(())?;
        return remove_empty();
    }
    let private = entry.is_none() && dotgit.as_ref()?.kind == EntryKind::Directory;
    if private {
        // A private copy owns its history too. Even one extra branch, stash,
        // linked checkout or earlier commit in a reflog keeps it.
        if !copy.is_independent().ok()? {
            return None;
        }
        let refs = here(&["for-each-ref", "--format=%(refname) %(objectname)"])?;
        if refs.is_empty() {
            // Before checkout, init and the local fetch have no refs or
            // index. Keep even an unreachable object absent from main.
            if directory.stat(&pointer.join("index")).ok()?.is_some()
                || directory.stat(&pointer.join("logs")).ok()?.is_some()
                || directory.stat(&pointer.join("index.lock")).ok()?.is_some()
                || directory.stat(&pointer.join("worktrees")).ok()?.is_some()
                || here(&["symbolic-ref", "HEAD"])?.trim().is_empty()
                || !here(&["ls-files", "--others", "-z"])?.is_empty()
            {
                return None;
            }
            let objects = here(&[
                "cat-file",
                "--batch-all-objects",
                "--batch-check=%(objectname)",
            ])?;
            if !objects.is_empty() {
                let history = git(&["rev-list", "--objects", "--no-object-names", base])?;
                let known: std::collections::BTreeSet<_> = history.lines().collect();
                if objects.lines().any(|oid| !known.contains(oid)) {
                    return None;
                }
            }
            budget.take().then_some(())?;
            check()?;
            return crate::ops_retention_removal::remove_copy(
                pass.state,
                project,
                &pass.request.data_dir,
                path,
                &identity,
            )
            .ok();
        }
        let branch = here(&["symbolic-ref", "HEAD"])?;
        if copy
            .held_back(&pass.request.project.policy, None, pass.request.now)
            .ok()?
            .is_some()
            || !branch.trim().starts_with("refs/heads/wefton/")
            || !branch.trim().ends_with(&format!("/{id}"))
            || refs.trim() != format!("{} {base}", branch.trim())
            || !here(&[
                "rev-list",
                "--max-count=1",
                "--reflog",
                "--all",
                "--not",
                base,
            ])?
            .is_empty()
        {
            return None;
        }
    } else if initializing
        .is_some_and(|row| row == format!("HEAD {}\0detached", "0".repeat(base.len())))
    {
        // Git wrote the backlink but not HEAD. It cannot validate the
        // gitfile yet. Only an exact pointer in an otherwise empty folder
        // can be unlinked, through the same acquired handle used to read it.
        let admin = copy.record.verified()?.path().join("worktrees").join(leaf);
        if git(&["rev-parse", "--verify", &fresh_ref])?.trim() != base {
            return None;
        }
        budget.take().then_some(())?;
        if let Some(file) = dotgit {
            let only = directory.list_entries_bounded(relative, 2, 512).ok()?;
            if only.len() != 1 || only[0].name != Path::new(".git") {
                return None;
            }
            let file = directory.acquire_owned(&pointer, &file, "fresh").ok()?;
            let bytes = file.read_bounded(4097).ok()?;
            if bytes.len() > 4096 {
                return None;
            }
            let target = std::str::from_utf8(&bytes)
                .ok()?
                .trim_end()
                .strip_prefix("gitdir: ")?;
            if fs.real_path(&path.join(target)).ok()? != admin {
                return None;
            }
            check()?;
            file.remove().ok()?;
        }
        remove_empty()?;
        git(&["worktree", "remove", "--force", "--force", "--", name])?;
        return Some(());
    } else if entry != Some(normal.as_str())
        && initializing != Some(normal.as_str())
        && !entry.is_some_and(|e| {
            e.strip_prefix(&normal)
                .is_some_and(|suffix| suffix.starts_with("\0prunable "))
        })
    {
        // The repo sandbox may see an outside seat as prunable. Verify
        // from inside the seat below. Never override a person's lock.
        return None;
    }

    let admin = here(&["rev-parse", "--absolute-git-dir"])?;
    let admin = Path::new(admin.trim_end());
    if !private
        && (admin != copy.record.verified()?.path().join("worktrees").join(leaf)
            || here(&["rev-parse", "--verify", "HEAD"])?.trim() != base
            || here(&["symbolic-ref", "HEAD"])?.trim() != fresh_ref)
    {
        return None;
    }
    let partial = !private && fs.probe_path(&admin.join("index")).ok()?.is_none();
    if partial {
        // A reset interrupted before committing its index may have checked
        // out only a prefix. Compare every present file to its original blob.
        partial_checkout(&here, base, &|file| {
            directory
                .stat(&relative.join(file))
                .ok()??
                .kind
                .eq(&EntryKind::File)
                .then_some(())
        })?;
    } else if here(&["ls-files", "-v", "-z"])?
        .split('\0')
        .any(|row| !row.is_empty() && !row.starts_with("H "))
        || !here(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
            "--ignore-submodules=none",
            "-uall",
        ])?
        .is_empty()
    {
        return None;
    }
    budget.take().then_some(())?;
    check()?;
    if private {
        crate::ops_retention_removal::remove_copy(
            pass.state,
            project,
            &pass.request.data_dir,
            path,
            &identity,
        )
        .ok()?;
    } else {
        if git(&["worktree", "list", "--porcelain", "-z"])? != list {
            return None;
        }
        check()?;
        if initializing.is_some() {
            git(&["worktree", "remove", "--force", "--force", "--", name])?;
        } else {
            git(&["worktree", "remove", "--force", "--", name])?;
        }
    }
    Some(())
}

fn partial_checkout(
    git: &dyn Fn(&[&str]) -> Option<String>,
    base: &str,
    regular: &dyn Fn(&str) -> Option<()>,
) -> Option<()> {
    let files = git(&["ls-files", "--others", "-z"])?;
    if files.is_empty() {
        return Some(());
    }
    let tree = git(&["ls-tree", "-rz", base])?;
    let mut blobs = std::collections::BTreeMap::new();
    for row in tree.split_terminator('\0') {
        let (info, path) = row.split_once('\t')?;
        if let Some(oid) = info
            .strip_prefix("100644 blob ")
            .or_else(|| info.strip_prefix("100755 blob "))
        {
            blobs.insert(path, oid);
        }
    }
    let names: Vec<_> = files.split_terminator('\0').take(2049).collect();
    if names.len() > 2048 {
        return None;
    }
    for name in &names {
        regular(name)?;
    }
    for group in names.chunks(128) {
        let mut args = vec!["hash-object", "--no-filters", "--"];
        args.extend_from_slice(group);
        let hashes = git(&args)?;
        if hashes.lines().count() != group.len()
            || group
                .iter()
                .zip(hashes.lines())
                .any(|(path, hash)| blobs.get(path).copied() != Some(hash))
        {
            return None;
        }
    }
    Some(())
}

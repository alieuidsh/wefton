use super::*;

#[allow(clippy::too_many_arguments)]
pub(in super::super) fn recover_checkout(
    repo: &Repo,
    git: &Git<'_>,
    dir: &std::path::Path,
    admin: &str,
    base: &str,
    tip: &str,
    main: &str,
    _owner: super::super::integrate::OwnerCap,
) -> Result<(), WeftonError> {
    if git
        .stdout(dir, &["rev-parse", "--absolute-git-dir"])
        .as_deref()
        != Some(admin)
        || git
            .stdout(
                dir,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .ok_or_else(repo_unavailable)?
            != git
                .stdout(
                    &repo.path,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )
                .ok_or_else(repo_unavailable)?
    {
        return Err(repo_unavailable());
    }
    let main_ref = repo.main_ref();
    let main_branch = repo.main_branch();
    if git.checked_out_here(&repo.path, main_ref)? {
        return if repo.path == dir {
            Ok(())
        } else {
            Err(main_moved_for(main_branch))
        };
    }
    if let Some(path) = git.listed_worktree(&repo.path, main_ref)? {
        return if path == dir {
            Ok(())
        } else {
            Err(main_moved_for(main_branch))
        };
    }
    let head = git
        .stdout(dir, &["rev-parse", "HEAD"])
        .ok_or_else(|| main_moved_for(main_branch))?;
    // A prior recovery can stop between detach and reattachment. Even if
    // main advances again, a clean checkout on the published history is
    // safe to advance. A detached side branch is never a recovery target.
    let ancestor = |a: &str, b: &str| git.ok(&repo.path, &["merge-base", "--is-ancestor", a, b]);
    let target = head == base
        || head == tip
        || (ancestor(base, &head)
            && ancestor(tip, &head)
            && (head == main || ancestor(&head, main)));
    if git.run(dir, &["symbolic-ref", "-q", "HEAD"])?.exit_code != 1
        || !target
        || (main != tip && main != base && !ancestor(tip, main))
        || !git.tracked_clean(dir)?
        || find_busy(git, repo, dir)?.is_some()
    {
        return Err(worktree_dirty(display_path(dir)?));
    }
    let config =
        hooks_config_value(std::path::Path::new("/dev/null")).ok_or_else(repo_unavailable)?;
    if (head != main
        && !git.ok(
            dir,
            &[
                "-c",
                &config,
                "checkout",
                "--no-overwrite-ignore",
                "--detach",
                main,
            ],
        ))
        || git.commit_ref(&repo.path, main_ref).as_deref() != Some(main)
        || !git.ok(dir, &["symbolic-ref", "HEAD", main_ref])
        || !git.tracked_clean(dir)?
    {
        return Err(main_moved_for(main_branch));
    }
    Ok(())
}

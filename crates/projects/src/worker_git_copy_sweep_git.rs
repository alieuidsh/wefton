use super::worker_git_copy_sweep::{KEEP_DIRTY, KEEP_GIT_UNAVAILABLE, git_in};
use std::path::Path;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::GitRunPort;

pub(crate) fn clean(
    git: &dyn GitRunPort,
    env: &ChildEnvironment,
    path: &Path,
    retained: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), String> {
    let flags = git_in(git, env, path, &["ls-files", "-v", "-z"], whose)
        .map_err(|_| KEEP_DIRTY.to_string())?;
    if flags.split(|b| *b == 0).any(|entry| {
        entry
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || *b == b'S')
    }) {
        return Err(KEEP_DIRTY.into());
    }
    let status = git_in(
        git,
        env,
        path,
        &[
            "-c",
            "status.showUntrackedFiles=all",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.ignoreStat=false",
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored=no",
            "--ignore-submodules=none",
        ],
        whose,
    )
    .map_err(|_| KEEP_DIRTY.to_string())?;
    if !status.is_empty() {
        return Err(KEEP_DIRTY.into());
    }

    let refs = git_in(
        git,
        env,
        path,
        &["for-each-ref", "--format=%(refname)"],
        whose,
    )
    .map_err(|_| KEEP_GIT_UNAVAILABLE.to_string())?;
    let refs = String::from_utf8(refs).map_err(|_| KEEP_GIT_UNAVAILABLE.to_string())?;
    for reference in std::iter::once("HEAD").chain(refs.lines()) {
        if reference != "HEAD" && !reference.starts_with("refs/") {
            return Err(KEEP_GIT_UNAVAILABLE.into());
        }
        let unique = git_in(
            git,
            env,
            path,
            &["rev-list", "--objects", reference, "--not", retained, "--"],
            whose,
        )
        .map_err(|_| KEEP_GIT_UNAVAILABLE.to_string())?;
        if !unique.is_empty() {
            return Err(format!("unpushed_ref:{reference}"));
        }
    }
    Ok(())
}

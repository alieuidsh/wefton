use super::status::{classify_status, tracked_dirty_refusal};
use super::{TaskLifecycle, oid, refuse, string, worker_path};
use std::path::Path;
use wefton_feature_ports::CheckError;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{EntryKind, PinnedEntry};
use wefton_state_ports::store::StoredRecord;

fn unconfirmed() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "worktree_unconfirmed",
        "Could not confirm the assigned worktree and commit / 無法確認指派的工作區與提交",
    )
}

fn wrong_branch() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "worktree_branch_mismatch",
        "The assigned worktree must be on its expected worker branch, not detached",
    )
}

fn branch_part(value: &str, max: usize) -> String {
    let mut result = String::new();
    let mut replacing = false;
    for c in value.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
            result.push(c);
            replacing = false;
        } else if !replacing {
            result.push('-');
            replacing = true;
        }
    }
    result.trim_matches(['-', '.']).chars().take(max).collect()
}

/// Full ref of the branch written down with the seat, when it names one.
fn stored_branch_ref(stored: Option<&str>) -> Option<String> {
    let stored = stored?.trim();
    if stored.is_empty() || stored.contains(['\0', '\n', '\r']) {
        return None;
    }
    if stored.starts_with("refs/heads/") {
        Some(stored.to_owned())
    } else {
        Some(format!("refs/heads/{stored}"))
    }
}

pub fn expected_branch(agent: &StoredRecord) -> Option<String> {
    // The branch written down with the seat when it was made wins; the
    // name-derived branch only serves a seat stored before that.
    if let Some(reference) = stored_branch_ref(string(&agent.fields, "branch")) {
        return Some(reference);
    }
    let project = branch_part(string(&agent.fields, "projectId")?, 16);
    let name = branch_part(string(&agent.fields, "name")?, 40);
    (!project.is_empty() && !name.is_empty()).then(|| format!("refs/heads/wefton/{project}/{name}"))
}

fn pin(tasks: &TaskLifecycle, path: &Path) -> Result<Box<dyn PinnedEntry>, CheckError> {
    if !path.is_absolute() {
        return Err(CheckError::refused(path, unconfirmed()));
    }
    let canonical = path.canonicalize()?;
    if canonical != path {
        return Err(CheckError::refused(&canonical, unconfirmed()));
    }
    let checked = tasks._state.filesystem().checked_path(path, false)?;
    let Some(identity) = checked.identity() else {
        return Err(CheckError::Machine(unconfirmed()));
    };
    if identity.kind != EntryKind::Directory {
        return Err(CheckError::refused(&identity.kind, unconfirmed()));
    }
    check_pin(checked.as_ref())?;
    Ok(checked)
}

fn check_pin(pin: &dyn PinnedEntry) -> Result<(), CheckError> {
    pin.check_parents()?;
    pin.check()?;
    Ok(())
}

pub(in crate::task_lifecycle) fn clean_tip(
    tasks: &TaskLifecycle,
    agent: &StoredRecord,
    task: &StoredRecord,
    enforce_clean: bool,
    expected: Option<&str>,
) -> Result<String, CheckError> {
    Ok(clean_tip_counted(tasks, agent, task, enforce_clean, expected)?.tip)
}

/// The verified seat HEAD, with what the seat holds beside the commit:
/// proven Python cache leftovers (counted) and untracked names (listed,
/// at most five, with the full count). Neither stops the report; the
/// filed report names them.
pub(in crate::task_lifecycle) struct SeatTip {
    pub tip: String,
    pub cache_leftovers: usize,
    pub untracked_shown: Vec<String>,
    pub untracked_count: usize,
}

/// The seat tip, plus how many proven Python cache leftovers the seat
/// holds and which untracked files it holds: none of them stop the
/// report, and the report names them. Only uncommitted changes to
/// tracked files still refuse it.
// gitrepo-reviewed: clean_tip_counted
pub(in crate::task_lifecycle) fn clean_tip_counted(
    tasks: &TaskLifecycle,
    agent: &StoredRecord,
    task: &StoredRecord,
    enforce_clean: bool,
    expected: Option<&str>,
) -> Result<SeatTip, CheckError> {
    // enforce_clean=false re-verifies the branch and tip after the report's
    // own checks ran in the seat: files the check itself made are no dirt,
    // so only a moved tip still fails. The first check always enforces.
    let path = worker_path(agent).ok_or_else(|| CheckError::refused(agent, unconfirmed()))?;
    let project_id = string(&agent.fields, "projectId")
        .ok_or_else(|| CheckError::refused(agent, unconfirmed()))?;
    let project = tasks
        .report_root
        .store()
        .get("projects", project_id)?
        .ok_or_else(|| CheckError::refused(project_id, unconfirmed()))?;
    let repo_text = string(&project.fields, "repo")
        .ok_or_else(|| CheckError::refused(&project, unconfirmed()))?;
    let repo_path = Path::new(repo_text);
    let root = pin(tasks, path)?;
    let repo = pin(tasks, repo_path)?;
    let branch =
        expected_branch(agent).ok_or_else(|| CheckError::refused(agent, wrong_branch()))?;
    let git = tasks
        .git
        .as_ref()
        .ok_or_else(|| CheckError::Machine(unconfirmed()))?;
    let env: std::collections::BTreeMap<String, String> = [
        ("GIT_DIR".into(), ".git".into()),
        ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
        ("GIT_NO_LAZY_FETCH".into(), "1".into()),
        ("GIT_GRAFT_FILE".into(), "/dev/null".into()),
        ("GIT_SHALLOW_FILE".into(), "/dev/null".into()),
    ]
    .into_iter()
    .collect();
    // The seat plus the project record it verifies against: git runs in the worker's
    // own path, never in the project's repository itself. A linked worktree at the
    // recorded path still verifies against it (and is then refused as not-a-private-copy
    // by the checker's own verdict); a private clone carries its own folder, as before.
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields);
    let whose = super::super::with_project_repair(
        wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(path, verified, repo_path),
        tasks.machine_store(),
        &project,
        repo_path,
    );
    let run = |cwd: &Path, args: &[&str]| {
        let args = ["-c", "protocol.allow=never"]
            .into_iter()
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        git.run_git(cwd, &args, &env, None, &whose)
            .map_err(CheckError::Machine)
    };
    let revision = format!("{branch}^{{commit}}");
    let metadata = |cwd: &Path, revision: &str| -> Result<(String, String), CheckError> {
        let out = run(
            cwd,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
                "--verify",
                revision,
            ],
        )?;
        if out.exit_code != 0 {
            return Err(CheckError::Machine(unconfirmed()));
        }
        let Ok(value) = std::str::from_utf8(&out.stdout) else {
            return Err(CheckError::Machine(unconfirmed()));
        };
        let mut lines = value.lines();
        match (lines.next(), lines.next(), lines.next(), lines.next()) {
            (Some(top), Some(common), Some(head), None) => {
                if Path::new(top) == cwd && Path::new(common).is_absolute() && oid(head) {
                    Ok((common.into(), head.to_ascii_lowercase()))
                } else {
                    Err(CheckError::refused(value, unconfirmed()))
                }
            }
            _ => Err(CheckError::Machine(unconfirmed())),
        }
    };
    let check_branch = || {
        let out = run(path, &["symbolic-ref", "--quiet", "HEAD"])?;
        match out.exit_code {
            0 => {
                if out.stdout.strip_suffix(b"\n") == Some(branch.as_bytes()) {
                    Ok(())
                } else {
                    Err(CheckError::refused(&out.stdout, wrong_branch()))
                }
            }
            1 => Err(CheckError::refused(&out.exit_code, wrong_branch())),
            _ => Err(CheckError::Machine(unconfirmed())),
        }
    };
    // Whose Git metadata this is comes before any question about its branch: a
    // linked worktree of the repo is no private copy, whatever branch it names.
    let private_metadata = path.join(".git");
    let (own, _) = metadata(path, "HEAD^{commit}")?;
    if Path::new(&own) != private_metadata.as_path() {
        return Err(CheckError::refused(&own, unconfirmed()));
    }
    check_branch()?;
    let (common, before) = metadata(path, &revision)?;
    // Every Linux worker owns a private Git copy whose metadata lives inside
    // the worktree itself (<worktree>/.git), so the project repo's common
    // dir can never match. The copy's identity comes from the authoritative
    // store record instead: this path is the assignee's recorded worktree, the
    // branch checked below is the assigned branch, and the tip must be that
    // branch's HEAD in this copy. Anything else (a linked worktree of the
    // repo, another directory's metadata) stays unconfirmed.
    if Path::new(&common) != private_metadata.as_path() {
        return Err(CheckError::refused(&common, unconfirmed()));
    }
    require_observed_tip(expected, &before)?;
    check_branch()?;
    use wefton_feature_ports::review_freshness::{
        repair_commit, repair_merge_instructions, repair_return_tip,
    };
    let returned = repair_return_tip(&task.fields);
    if let Some(repair) = returned.or_else(|| repair_commit(&task.fields))
        && run(path, &["merge-base", "--is-ancestor", repair, &before])?.exit_code != 0
    {
        let command = repair_merge_instructions(&task.id, &task.fields).ok_or_else(unconfirmed)?;
        return Err(wefton_feature_ports::CheckError::refused(
            &before,
            refuse(
                ErrorCode::Conflict,
                "report_missing_repair",
                &format!(
                    "Run this command in your task sandbox before reporting again / 請在任務沙盒內執行下列指令後再回報。若分支已分歧，請保留自己的提交，使用 merge 或 rebase 整合修補，解決衝突並檢查結果後再回報。\n{command}"
                ),
            ),
        ));
    }
    let status = if enforce_clean {
        let out = run(
            path,
            &[
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "--no-renames",
            ],
        )?;
        if out.exit_code != 0 {
            return Err(CheckError::Machine(unconfirmed()));
        }
        Some(out.stdout)
    } else {
        None
    };
    check_pin(root.as_ref())?;
    check_pin(repo.as_ref())?;
    check_branch()?;
    let (after_common, after) = metadata(path, &revision)?;
    require_observed_tip(expected, &after)?;
    if after != before || after_common != common {
        return Err(CheckError::refused(&after, unconfirmed()));
    }
    // A sibling source is proven from the seat on disk, through the same
    // path the status names (no second handle to a different file).
    let source_exists = |sibling: &str| path.join(sibling).is_file();
    let empty = || SeatTip {
        tip: after.clone(),
        cache_leftovers: 0,
        untracked_shown: Vec::new(),
        untracked_count: 0,
    };
    if let Some(status) = &status {
        let classified = classify_status(status, &source_exists)?;
        if classified.tracked_count > 0 {
            return Err(tracked_dirty_refusal(&classified));
        }
        return Ok(SeatTip {
            tip: after,
            cache_leftovers: classified.caches,
            untracked_shown: classified.untracked_shown,
            untracked_count: classified.untracked_count,
        });
    }
    if let Ok(out) = run(
        path,
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--no-renames",
        ],
    ) {
        // Not enforcing here: only name the proven caches and the
        // untracked files for the report.
        if out.exit_code == 0
            && let Ok(classified) = classify_status(&out.stdout, &source_exists)
        {
            return Ok(SeatTip {
                tip: after,
                cache_leftovers: classified.caches,
                untracked_shown: classified.untracked_shown,
                untracked_count: classified.untracked_count,
            });
        }
    }
    Ok(empty())
}

fn require_observed_tip(expected: Option<&str>, branch_tip: &str) -> Result<(), CheckError> {
    if expected.is_some_and(|tip| tip != branch_tip) {
        // A stale observation leaves the result intent pending. The next
        // attempt reads the turn again and makes a fresh observation.
        return Err(CheckError::Machine(refuse(
            ErrorCode::Conflict,
            "worker_report_commit_moved",
            "The worker branch moved before filing; retrying the turn result / 登記前工作分支已變更，將重試回合結果",
        )));
    }
    Ok(())
}

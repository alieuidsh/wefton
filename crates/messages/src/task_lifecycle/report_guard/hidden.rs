//! A report refuses a commit that changes or deletes a file that was hidden from the agent: it
//! cannot have seen it. The hidden files are those of the start commit, by the same rule as the
//! launch.
//! 提交若修改或刪除對代理隱藏的檔案，回報會被拒絕：代理不可能看過它。

use super::{TaskLifecycle, TaskRecord, refuse, string, worker_path};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use wefton_contracts::guarded_set::{self, Commit, Entries, guarded_set};
use wefton_contracts::project_autorun as rule;
use wefton_feature_ports::CheckError;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::StoredRecord;

/// How many paths the refusal names.
const NAMED: usize = 8;

fn unconfirmed() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "worktree_unconfirmed",
        "Could not compare the commit with its start / 無法將提交與起點比對",
    )
}

type Git<'a> = dyn Fn(&Path, &[&str]) -> Result<Vec<u8>, WeftonError> + 'a;

fn entries(git: &Git<'_>, at: &Path, commit: &str) -> Result<Entries, WeftonError> {
    let raw = git(at, &["ls-tree", "-r", "-z", "--full-tree", commit])?;
    Ok(guarded_set::entries(&raw))
}

/// The commit this task's work started from.
fn start<'a>(task: &'a StoredRecord, worker: &'a StoredRecord) -> Option<&'a str> {
    let restacked = match task.fields.get("restackScope") {
        Some(wefton_foundation::core_error::JsonValue::Object(scope)) => string(scope, "newBase"),
        _ => None,
    };
    restacked
        .or_else(|| string(&task.fields, "assignedBase"))
        .or_else(|| string(&task.fields, "base"))
        .or_else(|| string(&worker.fields, "base"))
        .filter(|base| super::oid(base))
}

// gitrepo-reviewed: require_untouched
pub(in crate::task_lifecycle) fn require_untouched(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
    worker: &StoredRecord,
    tip: &str,
) -> Result<(), CheckError> {
    let row = tasks
        ._state
        .project_store(&task.project_id)?
        .get("tasks", &task.id)?
        .ok_or_else(unconfirmed)?;
    let Some(base) = start(&row, worker) else {
        return Ok(());
    };
    let path = worker_path(worker).ok_or_else(unconfirmed)?;
    let project = tasks
        .report_root
        .store()
        .get("projects", &task.project_id)?
        .ok_or_else(unconfirmed)?;
    let repo = string(&project.fields, "repo").map(Path::new);
    let runner = tasks.git.as_ref().ok_or_else(unconfirmed)?;
    let env: BTreeMap<String, String> = [
        ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
        ("GIT_NO_LAZY_FETCH".into(), "1".into()),
    ]
    .into();
    // The seat plus the project record it verifies against; without a record the
    // old no-record road runs, plain git in the seat's folder.
    let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&project.fields);
    let whose = match repo {
        Some(repo) => super::super::with_project_repair(
            wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(path, verified, repo),
            tasks.machine_store(),
            &project,
            repo,
        ),
        None => wefton_foundation::git_repo::GitRepo::wefton_made(),
    };
    let git = |at: &Path, args: &[&str]| {
        let args: Vec<String> = ["-c", "protocol.allow=never", "-c", "core.fsmonitor=false"]
            .iter()
            .chain(args)
            .map(|arg| (*arg).to_owned())
            .collect();
        match runner.run_git(at, &args, &env, None, &whose) {
            Ok(out) if out.exit_code == 0 => Ok(out.stdout),
            Ok(_) => Err(unconfirmed()),
            Err(error) => Err(error),
        }
    };
    let refused = refused(&git, path, repo, base, tip)?;
    if refused.is_empty() {
        return Ok(());
    }
    let named = refused
        .iter()
        .take(NAMED)
        .map(|file| file.escape_debug().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let count = refused.len();
    // A notice that cannot be written changes nothing for the worker, who has the answer.
    let _ = tell_leader(tasks, task, worker, tip, &named, count);
    let answer = refuse(
        ErrorCode::Forbidden,
        "report_changes_hidden",
        &format!(
            "Report refused: the commit changes or deletes files that were hidden from the agent, or adds a link at such a place that leads out of the project ({count} in all): {named}. Another report of this commit is refused the same way. Take them out of the commit (git reset {base} -- <path>, then commit) and report again; a person changes them in the project / 回報被拒絕：提交修改或刪除了對代理隱藏的檔案，或在這類位置加入了指向專案外的連結（共 {count} 個）：{named}。以同一個提交再次回報仍會被拒絕。請從提交中移除（git reset {base} -- <路徑> 後再提交）並重新回報；需要修改時由人在專案中修改"
        ),
    );
    Err(CheckError::refused(&refused, answer))
}

/// The task field that keeps the commit whose refusal the leader has heard of.
const TOLD: &str = "hiddenChangeToldTip";

/// The leader hears of a refused commit once, however often it is reported.
fn tell_leader(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
    worker: &StoredRecord,
    tip: &str,
    named: &str,
    count: usize,
) -> Result<(), WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::{leader_inbox, store::AuditedChange};
    let store = tasks._state.project_store(&task.project_id)?;
    let mut row = store.get("tasks", &task.id)?.ok_or_else(unconfirmed)?;
    if string(&row.fields, TOLD) == Some(tip) {
        return Ok(());
    }
    row.fields
        .insert(TOLD.into(), JsonValue::String(tip.into()));
    let at_ms = tasks
        ._clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|span| u64::try_from(span.as_millis()).ok())
        .unwrap_or(0);
    let id = &task.id;
    let notice = leader_inbox::Notice {
        id: format!("report-hidden:{id}:{tip}"),
        kind: "report_changes_hidden".into(),
        agent: worker.id.clone(),
        text: format!(
            "Task {id}: the report of commit {tip} was refused, it changes files that are hidden from agents ({count} in all): {named}. The worker was told to take them out. If the change is wanted, a person makes it in the project. / 任務 {id}：提交 {tip} 的回報被拒絕，因為它變更了對代理隱藏的檔案（共 {count} 個）：{named}。已請工作者移除；若確實需要這項變更，由人在專案中修改。"
        ),
        at_ms,
    };
    let inbox = leader_inbox::enqueue(store, &task.project_id, notice)?;
    let told = AuditedChange::Replace {
        collection: "tasks".into(),
        record: row,
    };
    store.commit_batch(&[told, inbox]).map(drop)
}

/// The paths of `base..tip` that an agent may not have changed.
fn refused(
    git: &Git<'_>,
    path: &Path,
    repo: Option<&Path>,
    base: &str,
    tip: &str,
) -> Result<Vec<String>, CheckError> {
    let changed = git(
        path,
        &[
            "diff",
            "--name-status",
            "-z",
            "--no-renames",
            base,
            tip,
            "--",
        ],
    )?;
    let mut fields = changed.split(|byte| *byte == 0);
    let mut touched = Vec::new();
    let mut added = false;
    while let (Some(status), Some(file)) = (fields.next(), fields.next()) {
        added |= status.starts_with(b"A");
        if !status.starts_with(b"A") {
            touched.push(guarded_set::name_of(file));
        }
    }
    if touched.is_empty() && !added {
        return Ok(Vec::new());
    }
    let blob = |oid: &str| git(path, &["cat-file", "blob", oid]).ok();
    let mut before = Commit {
        entries: entries(git, path, base)?,
        blob: &blob,
    };
    let hidden = rule::hidden(&mut before).map_err(|refusal| {
        let (code, path) = refusal.code();
        let why = rule::refusal_text(code, Some(path), None).unwrap_or_default();
        let text =
            format!("The commit this work started from cannot be judged / 無法判定起點提交: {why}");
        CheckError::refused(
            path,
            refuse(ErrorCode::Forbidden, "report_changes_hidden", &text),
        )
    })?;
    let unseen: BTreeSet<&str> = hidden
        .iter()
        .flat_map(|hidden| hidden.files.iter().map(String::as_str))
        .collect();
    // What the project itself holds now is the person's change, merged in, not the agent's.
    let mut now = match repo {
        Some(repo) => Some(Commit {
            entries: entries(git, repo, "HEAD")?,
            blob: &blob,
        }),
        None => None,
    };
    let mut after = Commit {
        entries: entries(git, path, tip)?,
        blob: &blob,
    };
    let too_many = || CheckError::Machine(unconfirmed());
    let set_before = guarded_set(&mut before, &rule::is_guarded).ok_or_else(too_many)?;
    let set_after = guarded_set(&mut after, &rule::is_guarded).ok_or_else(too_many)?;
    let is_now = |after: &Commit<'_>, path: &str| {
        now.as_ref()
            .is_some_and(|now| now.entries.get(path) == after.entries.get(path))
    };
    // A hidden file, a link of a guarded place, or a link on the way from one.
    let mut refused: BTreeSet<String> = touched
        .into_iter()
        .filter(|file| unseen.contains(file.as_str()) || set_before.is_on_the_way(file))
        .filter(|file| !is_now(&after, file))
        .collect();
    // A link that only gave a plain instruction file a second name must still do so, also when
    // the file behind it is what changed.
    let links: Vec<String> = before
        .entries
        .keys()
        .filter(|path| before.is_link(path) && rule::is_guarded(path, true))
        .cloned()
        .collect();
    for link in links {
        let as_now = is_now(&after, &link)
            && set_before
                .of(&link)
                .chain(set_after.of(&link))
                .all(|path| is_now(&after, path));
        if !as_now
            && !refused.contains(&link)
            && rule::link_is_clean(&mut before, &link)
            && !rule::link_is_clean(&mut after, &link)
        {
            refused.insert(link);
        }
    }
    // A link that the next launch would refuse, unless the project itself holds it already.
    if after.entries.values().any(|(mode, _)| mode == "120000")
        && let Err(refusal) = rule::hidden(&mut after)
    {
        let theirs = now
            .as_mut()
            .is_some_and(|now| rule::hidden(now).as_ref() == Err(&refusal));
        if !theirs {
            refused.insert(refusal.code().1.to_owned());
        }
    }
    Ok(refused.into_iter().collect())
}

#[cfg(test)]
#[path = "hidden_tests.rs"]
mod tests;

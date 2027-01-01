//! `task hand-over` takes the half work along: the new seat's branch
//! and worktree START at the carried commit. The carried commit is the
//! old seat's branch tip (all its commits) plus, when there is any,
//! ONE commit `unfinished work of <seat>` of the worktree as it lies on
//! disk. The files simply lie in the new seat's folder, `git log` shows
//! both, and a second hand-over carries everything by itself, because
//! it is all in the branch. The new seat's brief says in one sentence
//! whose work is in its branch and how many commits it holds.
//!
//! ORDER: authorize first (a refused hand-over changes nothing: no
//! record, no branch, no move), then build the carried commit and set
//! the new seat's branch, and only then change the assignee. One record
//! (`carriedWork` on the task) says which step is done; a crash or full
//! disk in between leaves the task with the old seat, and a re-run of
//! the same hand-over finishes it. No worker starts while a hand-over
//! is unfinished: seating a task with a pending hand-over refuses,
//! except the move's own stand, which keeps the carried branch.
//!
//! Nothing is lost that cannot be carried: the old folder is only read,
//! never written, and stays as it is until the task is closed. Ignored
//! files are named (at most 20, then the number) with the old folder's
//! path, in the brief and in the notice. Files whose names look like
//! secrets (.env, keys, sign-ins) and that are not tracked are never
//! committed, only named. A merge or rebase under way, a staged version
//! that differs from the file, and changed submodules are carried as
//! they lie on disk and named in one line. Projects without git proceed
//! with a word and are not refused.

mod assignment;
mod errors;
mod git;
mod own_work;
mod pending;
mod report;
mod route;
mod unfinished;
mod validation;
mod worktree;

use assignment::{move_nocarry, move_task, recheck_idle};
use errors::{moved_on, not_found, refused, target_unreadable, too_large};
use git::{
    commit_identity, git_out, git_output_capped, git_run, git_run_owned, git_said,
    git_stdin_output, git_text,
};
use own_work::check_no_own_work;
use pending::{
    clash, final_is_ours, read_pending, record_failure, restore_prev_record, write_final,
    write_pending,
};
pub(crate) use pending::{handover_fence, seat_stands_on_carried};
use report::{
    final_carried, final_carried_from_pending, final_none_from_pending, final_skipped,
    inspect_old_work, print_carried, print_pending_word, print_skipped,
};
#[cfg(test)]
use route::{found_from, resume_finished};
pub(crate) use route::{handover_lock_path, handover_with_carry};
use route::{is_clash, is_lock_reentrant, is_lock_timeout, restore_base, restore_branch_quiet};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use unfinished::{build_unfinished, fetch_objects};
use validation::{check_collisions, seat_folder, seat_occupied, validate, verify_clean_at};
#[cfg(test)]
use worktree::secret_like;
use worktree::{is_commit_id, join_rel, parse_status_z, read_old_work, safe_rel, truncate_lossy};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

/// The task-row field that says what the hand-over carried.
pub(crate) const CARRIED_FIELD: &str = "carriedWork";
/// The marked commit that holds the old seat's uncommitted work.
pub(crate) const UNFINISHED_SUBJECT_PREFIX: &str = "unfinished work of ";
/// Changed files read per hand-over, at most.
const CARRY_MAX_FILES: usize = 1000;
/// Uncommitted bytes carried per hand-over, at most.
const CARRY_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Tree entries read per hand-over, at most.
const CARRY_MAX_TREE: usize = 20000;
/// Ignored and secret-like names kept in the record, at most (then the
/// number).
const CARRY_MAX_NAMES: usize = 20;
/// Untracked files in the new seat verified per hand-over, at most.
const NEW_UNTRACKED_MAX: usize = 200;
/// Test hook: exit(97) after the named carry step (`mark`, `build`,
/// `checkout`, `branch`, `move`, `base`, `record`). A kill between two
/// writes is exactly what a re-run must finish: `checkout` sits between
/// the branch checkout and its marker, `base` between the base restore
/// and the final record. Test builds only: a release build never
/// names these variables, so it can neither die nor stop on them.
#[cfg(feature = "test-runtime")]
const DIE_ENV: &str = "WEFTON_HANDOVER_DIE_AFTER";
/// Test hook: pause after the named carry step until the stop
/// directory holds `<step>.go`. The pause writes `<step>.waiting`
/// first, so a test interleaves a rival hand-over deterministically
/// at EVERY step. Only when both variables name a step and a folder.
#[cfg(feature = "test-runtime")]
const STOP_ENV: &str = "WEFTON_HANDOVER_STOP_AFTER";
#[cfg(feature = "test-runtime")]
const STOP_DIR_ENV: &str = "WEFTON_HANDOVER_STOP_DIR";

pub(crate) struct CarryPlan<'a> {
    pub store: &'a dyn StorePort,
    pub root_store: &'a dyn StorePort,
    pub project: &'a str,
    pub task_id: &'a str,
    pub seat: &'a str,
    pub without_work: bool,
}

/// Test hook for the report race: pause during `task hand-over`'s
/// report (the row is written, the task lock still held) until the
/// stop directory holds `report.go`. Same variables as the carry
/// stops, no new words.
pub(crate) fn handover_report_stop() {
    stop_point("report");
}

/// The in-flight marker: which hand-over, what kind, which step is
/// done. `prev` keeps the record this marker replaced, so a failed
/// move restores it instead of overwriting it. `prev_base` keeps the
/// task's base from before the move, so the base stays the old one
/// even when the new seat stood on a newer main.
#[derive(Clone, Debug)]
struct Pending {
    from: String,
    to: String,
    kind: String,
    step: String,
    carried: Option<String>,
    unfinished: Option<String>,
    branch: String,
    prev_base: Option<String>,
    prev_head: Option<String>,
    prev_ref: Option<String>,
    old_head: Option<String>,
    old_folder: String,
    new_folder: String,
    files: usize,
    skipped: usize,
    ignored_names: Vec<String>,
    ignored_total: usize,
    ignored_capped: bool,
    secret_names: Vec<String>,
    secret_total: usize,
    state_note: String,
    word: String,
    prev: Option<JsonValue>,
}

/// Everything the read-only validation proved, before any mutation.
/// `carry` says the new seat's branch must move; otherwise `word`
/// tells why there is nothing to carry.
struct Validated {
    carry: bool,
    word: String,
    work: OldWork,
    old_folder: String,
    new_folder: String,
    branch: String,
    prev_head: Option<String>,
    prev_ref: Option<String>,
}

/// A tracked path that differs from HEAD: the worktree is the truth (a
/// present file is hashed, an absent one is dropped); `renamed_from` is
/// dropped too.
#[derive(Debug)]
struct TrackedChange {
    path: Vec<u8>,
    renamed_from: Option<Vec<u8>>,
}

/// The old seat's work, read live from its folder (never written).
#[derive(Debug)]
struct OldWork {
    head: Option<String>,
    tracked: Vec<TrackedChange>,
    /// Untracked, git-visible, carried files.
    untracked: Vec<Vec<u8>>,
    /// Untracked files whose names look like secrets: never committed,
    /// only named.
    secrets: Vec<Vec<u8>>,
    /// Ignored names (at most 20) and their number.
    ignored_names: Vec<String>,
    ignored_total: usize,
    ignored_capped: bool,
    /// Merge, rebase, staged-differs, submodule lines in one line.
    state_note: String,
    /// Why there is nothing to carry, when `head` is none.
    word: String,
}

impl OldWork {
    fn empty() -> Self {
        Self {
            head: None,
            tracked: Vec::new(),
            untracked: Vec::new(),
            secrets: Vec::new(),
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            state_note: String::new(),
            word: String::new(),
        }
    }

    fn uncommitted(&self) -> bool {
        !self.tracked.is_empty() || !self.untracked.is_empty()
    }

    fn uncommitted_files(&self) -> usize {
        self.tracked.len() + self.untracked.len()
    }
}

/// One line for what the commit cannot hold as files: a merge or
/// rebase under way, a staged version that differs from the file, and
/// changed submodule or nested folders. Carried is what lies on disk.
fn read_state_note(from: &Path, whose: &wefton_foundation::git_repo::GitRepo) -> String {
    let mut parts: Vec<String> = Vec::new();
    if from.join(".git").join("MERGE_HEAD").is_file() {
        parts.push("a merge is under way".to_string());
    }
    if from.join(".git").join("CHERRY_PICK_HEAD").is_file() {
        parts.push("a cherry-pick is under way".to_string());
    }
    if from.join(".git").join("REVERT_HEAD").is_file() {
        parts.push("a revert is under way".to_string());
    }
    if from.join(".git").join("rebase-merge").is_dir()
        || from.join(".git").join("rebase-apply").is_dir()
    {
        parts.push("a rebase is under way".to_string());
    }
    if let Some((out, cut)) = git_output_capped(
        from,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--name-only",
            "-z",
            "--",
        ],
        whose,
        8192,
    ) {
        let mut names: Vec<String> = out
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .take(6)
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        if !names.is_empty() {
            if names.len() > 5 || cut {
                names.truncate(5);
                names.push("…".to_string());
            }
            parts.push(format!(
                "the staged version differs from the file in: {}",
                names.join(", ")
            ));
        }
    }
    // Changed submodule or nested folders, from the same status the
    // read already parsed: directories among the changed paths.
    if let Some((out, _)) = git_output_capped(
        from,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
        whose,
        CARRY_MAX_FILES * 300 + 1024,
    ) {
        let mut dirs: Vec<String> = Vec::new();
        for entry in parse_status_z(&out) {
            if entry.code == *b"??" && entry.path.ends_with(b"/") {
                continue;
            }
            if matches!(entry.code, [b'?', b'?'] | [b'!', b'!']) {
                continue;
            }
            if let Some(path) = join_rel(from, &entry.path)
                && path.is_dir()
                && dirs.len() < 5
            {
                dirs.push(String::from_utf8_lossy(&entry.path).into_owned());
            }
        }
        if !dirs.is_empty() {
            parts.push(format!(
                "changed submodule or nested folders carried as they lie: {}",
                dirs.join(", ")
            ));
        }
    }
    parts.join("; ")
}

/// Move the new seat's branch to the carried commit and check the
/// worktree out at it. Refuses before touching anything when the move
/// would orphan the seat's own commits or overwrite its untracked
/// files; verifies after, and restores on failure.
fn set_branch(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    let carried = found.carried.clone().ok_or_else(|| {
        refused(
            "handover_carry_missing",
            "hand-over has no carried commit to set; run the same hand-over again / 移交沒有可設定的攜帶提交；請重跑同一移交"
                .to_string(),
            "",
        )
    })?;
    let ctx = Folders::new(plan)?;
    let dest = Path::new(&found.new_folder);
    let whose = ctx.whose(dest);
    if git_run(
        dest,
        &["cat-file", "-e", &format!("{carried}^{{commit}}")],
        &whose,
    )
    .is_none()
    {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot set the new seat's branch in {}: the carried commit is gone there; run the same hand-over again, or add --without-work to proceed without the work / 移交無法設定新席位在 {} 的分支：攜帶提交已不在該處；請重跑同一移交，或加 --without-work 不攜帶工作繼續",
                found.new_folder, found.new_folder,
            ),
            &found.new_folder,
        ));
    }
    let head = git_text(dest, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    // The head IS the carried commit, so the seat holds
    // nothing of its own and main need not be resolved — not even to
    // refuse an unresolvable one.
    if head.as_deref() == Some(carried.as_str()) {
        verify_clean_at(dest, &whose, &carried, &found.new_folder)?;
        return Ok(());
    }
    // Never orphan the seat's own commits: only commits that are
    // neither the project's main nor the carried work refuse the
    // move. A seat that merely stands on a newer main is set to the
    // carried commit, wherever its head stood.
    if let Some(head) = &head {
        check_no_own_work(plan, &ctx, dest, &whose, head, &carried, &found.new_folder)?;
    }
    check_collisions(dest, &whose, &carried, &found.new_folder)?;
    let mut argv: Vec<String> = ["checkout", "--quiet", "-B", &found.branch, &carried]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    argv.insert(2, "--no-overwrite-ignore".to_string());
    // The seat's own filters must not run while its files are written:
    // the review argv pins the attributes away, like a review checkout.
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let argv = wefton_execution_ports::process::review_git_argv(&refs);
    match git_out(dest, &argv, None, &whose) {
        Some(output) if output.exit_code == 0 => {}
        output => {
            let said = output
                .as_ref()
                .map(git_said)
                .unwrap_or_else(|| "git could not start".to_string());
            restore_branch_quiet(plan, found);
            return Err(refused(
                "handover_carry_target",
                format!(
                    "hand-over cannot check the carried work out in {} ({said}); it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法在 {} 取出攜帶工作（{said}）；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
                    found.new_folder, found.new_folder,
                ),
                &found.new_folder,
            ));
        }
    }
    verify_clean_at(dest, &whose, &carried, &found.new_folder).inspect_err(|_| {
        restore_branch_quiet(plan, found);
    })
}

/// The stop point between this move's decision (the version it stood
/// on) and the lifecycle's lock: tests arm a rival hand-over here, so
/// the rival completes after the decision and before the lock. Empty
/// outside tests.
fn between_guard_and_lock() {
    #[cfg(test)]
    if let Some(rival) = MOVE_STOP.with(|stop| stop.borrow_mut().take()) {
        rival();
    }
}

#[cfg(test)]
thread_local! {
    static MOVE_STOP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Arm the decision-to-lock stop point: the hook runs once, on this
/// thread, the next time a carry move reaches it.
#[cfg(test)]
pub(crate) fn arm_move_stop(hook: impl FnOnce() + 'static) {
    MOVE_STOP.with(|stop| {
        *stop.borrow_mut() = Some(Box::new(hook));
    });
}

/// Put the new seat's branch back where it stood before this
/// hand-over. Loud on failure; the caller refuses.
fn restore_branch(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    let ctx = Folders::new(plan)?;
    let dest = Path::new(&found.new_folder);
    let whose = ctx.whose(dest);
    let Some(prev) = found.prev_head.clone() else {
        return Ok(());
    };
    let settled = git_text(dest, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    if settled.as_deref() == Some(prev.as_str()) {
        return Ok(());
    }
    if !matches!((settled.as_deref(), found.carried.as_deref()), (Some(head), Some(carried)) if head == carried)
    {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot restore the branch in {}: it changed since the hand-over; preserve its files and commits, then resolve it there / 移交無法恢復 {} 的分支：移交後已有變更；請保留檔案及提交並在該處處理",
                found.new_folder, found.new_folder
            ),
            &found.new_folder,
        ));
    }
    let mut argv = vec!["checkout".to_string(), "--quiet".to_string()];
    argv.push("--no-overwrite-ignore".to_string());
    match found.prev_ref.as_deref() {
        Some(name) if name.starts_with("refs/heads/") => {
            let short = &name["refs/heads/".len()..];
            if short == found.branch {
                argv.push("-B".to_string());
                argv.push(short.to_string());
                argv.push(prev.clone());
            } else {
                // Another branch, untouched by this hand-over: just go
                // back to it.
                argv.push(short.to_string());
            }
        }
        Some("HEAD-detached") => {
            argv.push(prev.clone());
        }
        _ => {
            argv.push("-B".to_string());
            argv.push(found.branch.clone());
            argv.push(prev.clone());
        }
    }
    // The seat's own filters must not run while its files are written:
    // the review argv pins the attributes away, like a review checkout.
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let argv = wefton_execution_ports::process::review_git_argv(&refs);
    // Best effort with proof: only a verified head counts.
    let _ = git_out(dest, &argv, None, &whose);
    let settled = git_text(dest, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    if settled.as_deref() == Some(prev.as_str()) {
        return Ok(());
    }
    Err(refused(
        "handover_carry_target",
        format!(
            "hand-over cannot restore the new seat's branch in {} to {} — preserve files in {}, branch {} at {}; restore it safely and run the same hand-over again / 移交無法將新席位在 {} 的分支恢復到 {}——請保留 {} 的檔案、分支 {} 在 {} 的提交，安全恢復後重跑同一移交",
            found.new_folder,
            short_sha(&prev),
            found.new_folder,
            found.branch,
            short_sha(&prev),
            found.new_folder,
            short_sha(&prev),
            found.new_folder,
            found.branch,
            short_sha(&prev),
        ),
        &found.new_folder,
    ))
}

/// A seating that finds this task's move already landed finishes the
/// hand-over: the branch is verified or repaired, the final record is
/// written, and the worker starts on finished work. `false` means
/// another hand-over run must finish it first.
pub(crate) fn finish_moved_handover(
    store: &dyn StorePort,
    root_store: &dyn StorePort,
    project: &str,
    task_id: &str,
    agent_id: &str,
) -> Result<bool, WeftonError> {
    // THE SAME lock as `handover_with_carry`, before the marker is
    // read and held until the last write: seating's branch-and-record
    // work and the hand-over never interleave. When taken, this reads
    // nothing and changes nothing; the turn start waits bounded for
    // the holder like any other busy seat and goes on by itself. The
    // hand-over's own move already holds it on this thread and
    // proceeds without taking it again.
    let lock_path = handover_lock_path(task_id);
    let _handover_lock: Option<Box<dyn wefton_state_ports::store::AdvisoryLock>> = match store
        .acquire_file_lock(
            &lock_path,
            &wefton_state_ports::store::default_lock_options(),
        ) {
        Ok(lock) => Some(lock),
        Err(error) if is_lock_timeout(&error) => return Ok(false),
        Err(error) if is_lock_reentrant(&error) => None,
        Err(error) => return Err(error),
    };
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    let Some(found) = read_pending(&task) else {
        return Ok(false);
    };
    if found.kind != "carry" || found.to != agent_id {
        return Ok(false);
    }
    if text_field(&task, "assignee").as_deref() != Some(agent_id) {
        return Ok(false);
    }
    let Some(carried) = found.carried.clone() else {
        return Ok(false);
    };
    let agent = store.get("agents", agent_id)?;
    let folder = agent
        .as_ref()
        .and_then(|agent| text_field(agent, "worktree"));
    let Some(folder) = folder else {
        return Ok(false);
    };
    if folder != found.new_folder {
        return Ok(false);
    }
    let plan = CarryPlan {
        store,
        root_store,
        project,
        task_id,
        seat: agent_id,
        without_work: false,
    };
    let ctx = Folders::new(&plan)?;
    let dest = Path::new(&folder);
    let whose = ctx.whose(dest);
    let head = git_text(dest, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    if head.as_deref() != Some(carried.as_str()) {
        let Some(head) = head.as_deref() else {
            return Ok(false);
        };
        check_no_own_work(&plan, &ctx, dest, &whose, head, &carried, &folder)?;
        check_collisions(dest, &whose, &carried, &folder)?;
        // Repair the checkout when the commit is still there.
        if git_run(
            dest,
            &["cat-file", "-e", &format!("{carried}^{{commit}}")],
            &whose,
        )
        .is_none()
        {
            return Ok(false);
        }
        let mut argv: Vec<String> = ["checkout", "--quiet", "-B", &found.branch, &carried]
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect();
        argv.insert(2, "--no-overwrite-ignore".to_string());
        // The seat's own filters must not run while its files are written:
        // the review argv pins the attributes away, like a review checkout.
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let argv = wefton_execution_ports::process::review_git_argv(&refs);
        match git_out(dest, &argv, None, &whose) {
            Some(output) if output.exit_code == 0 => {}
            _ => return Ok(false),
        }
        if verify_clean_at(dest, &whose, &carried, &folder).is_err() {
            return Ok(false);
        }
    }
    // A rival run finished first: finished is finished.
    let version = match restore_base(&plan, &found, task.version) {
        Ok(version) => version,
        Err(error) if is_clash(&error) => return Ok(final_is_ours(&plan, &found)),
        Err(error) => return Err(error),
    };
    match write_final(&plan, final_carried(&plan, &found)?, version) {
        Ok(_) => Ok(true),
        Err(error) if is_clash(&error) => Ok(final_is_ours(&plan, &found)),
        Err(error) => Err(error),
    }
}

fn text_field(row: &wefton_state_ports::store::StoredRecord, key: &str) -> Option<String> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn short_sha(sha: &str) -> &str {
    &sha[..12.min(sha.len())]
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_secs())
        .unwrap_or(0)
}

/// `repo` and identity context for the seat git reads and writes.
struct Folders {
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    repo: PathBuf,
}

impl Folders {
    fn new(plan: &CarryPlan) -> Result<Self, WeftonError> {
        let row = plan.root_store.get("projects", plan.project)?;
        let (verified, repo) = match row.as_ref() {
            Some(row) => (
                wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields),
                match row.fields.get("repo") {
                    Some(JsonValue::String(repo)) => PathBuf::from(repo),
                    _ => PathBuf::new(),
                },
            ),
            None => (None, PathBuf::new()),
        };
        Ok(Self { verified, repo })
    }

    // gitrepo-reviewed: whose
    // The hand-over carry takes the seat folder from the agent row
    // and the verified folder from the project row: both records,
    // never worktree content.
    fn whose(&self, seat: &Path) -> wefton_foundation::git_repo::GitRepo {
        wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
            seat,
            self.verified.clone(),
            &self.repo,
        )
    }
}

#[cfg(feature = "test-runtime")]
fn die_after(step: &str) {
    stop_point(step);
    if std::env::var(DIE_ENV).as_deref() == Ok(step) {
        wefton_foundation::eprintln_clean!(
            "hand-over killed after {step} ({DIE_ENV} test hook) / 移交在 {step} 後終止（測試）"
        );
        std::process::exit(97);
    }
}

/// Release builds never die between carry steps.
#[cfg(not(feature = "test-runtime"))]
fn die_after(_step: &str) {}

/// Pause after the named carry step until the test releases it
/// (`<step>.go` in the stop directory), after writing `<step>.waiting`.
/// A release that never comes fails loudly instead of hanging the
/// hand-over past its time.
#[cfg(feature = "test-runtime")]
fn stop_point(step: &str) {
    if std::env::var(STOP_ENV).as_deref() != Ok(step) {
        return;
    }
    let dir = std::env::var(STOP_DIR_ENV).unwrap_or_default();
    if dir.is_empty() {
        return;
    }
    let dir = Path::new(&dir);
    if !dir.is_dir() {
        return;
    }
    let waiting = dir.join(format!("{step}.waiting"));
    let go = dir.join(format!("{step}.go"));
    if std::fs::write(&waiting, "waiting\n").is_err() {
        return;
    }
    let start = std::time::Instant::now();
    while !go.exists() {
        if start.elapsed() > std::time::Duration::from_secs(240) {
            wefton_foundation::eprintln_clean!(
                "hand-over stop after {step} never released ({STOP_DIR_ENV} test hook) / 移交在 {step} 後的暫停未被解除（測試）"
            );
            std::process::exit(98);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Release builds never stop between carry steps.
#[cfg(not(feature = "test-runtime"))]
fn stop_point(_step: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn whose() -> wefton_foundation::git_repo::GitRepo {
        wefton_foundation::git_repo::GitRepo::wefton_made()
    }

    pub(super) fn said(cwd: &Path, args: &[&str]) -> String {
        let mut full = vec![
            "-c".to_string(),
            "user.name=t".to_string(),
            "-c".to_string(),
            "user.email=t@invalid".to_string(),
            "-c".to_string(),
            "commit.gpgsign=false".to_string(),
            "-c".to_string(),
            "init.defaultBranch=main".to_string(),
        ];
        full.extend(args.iter().map(|arg| arg.to_string()));
        let output = git_run_owned(cwd, &full, &whose()).expect("git works");
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    }

    pub(super) fn ctx() -> Folders {
        Folders {
            verified: None,
            repo: PathBuf::new(),
        }
    }

    /// A repo with one base commit, plus an old and a new clone of it.
    pub(super) fn clones() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        let root = tempfile::TempDir::new().expect("tempdir");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        said(&repo, &["init", "-q"]);
        std::fs::write(repo.join("README.md"), "base\n").expect("write");
        said(&repo, &["add", "README.md"]);
        said(&repo, &["commit", "-qm", "base"]);
        let base = said(&repo, &["rev-parse", "HEAD"]);
        let old = root.path().join("old");
        let new = root.path().join("new");
        said(root.path(), &["clone", "-q", "repo", "old"]);
        said(root.path(), &["clone", "-q", "repo", "new"]);
        (root, old, new, base)
    }

    pub(super) fn read(work: &Path) -> OldWork {
        read_old_work(&ctx(), "w-old", work.to_str().expect("utf8")).expect("reads")
    }

    #[test]
    fn secret_like_matches_env_keys_and_signins() {
        for name in [
            ".env",
            ".env.local",
            "sub/.env",
            "id_rsa",
            "id_ed25519",
            "tls/server.pem",
            "tls/server.key",
            "store.p12",
            "auth_token.json",
            "sign-in-backup.txt",
            "db-password.txt",
            "credentials.yaml",
            "private_key.pem",
            "SECRET_STUFF.txt",
        ] {
            assert!(secret_like(name.as_bytes()), "{name}");
        }
        for name in [
            "README.md",
            "notes.txt",
            "src/keyboard.rs",
            "monkey.txt",
            "author.txt",
            "id_rsa.pub",
            "tokenizer.py",
        ] {
            assert!(!secret_like(name.as_bytes()), "{name}");
        }
    }
}

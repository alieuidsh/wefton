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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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

/// Hand a task to another seat with its half work: authorize, build the
/// carried commit, set the new seat's branch, move, record. Every step
/// is re-runnable — a second run of the same hand-over finishes a
/// killed first one — and anything the carry cannot do (too large,
/// unreadable, a broken target) fails loudly with the folder named
/// before the move; only an explicit `--without-work` from the leader
/// proceeds without the work, and records that decision.
pub(crate) fn handover_with_carry(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
) -> Result<
    (
        wefton_state_ports::store::StoredRecord,
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
    ),
    WeftonError,
> {
    // ONE hand-over of a task at a time: the whole command runs under
    // an operating-system lock on this task's file in the project's
    // locks folder, taken without waiting and before anything is
    // read. A second hand-over ends at once with one sentence; nothing
    // is read, moved or written by it. No other lock is held here, so
    // the take waits on nothing while holding nothing. A killed holder
    // gives the lock back by itself (the kernel drops it); the file may
    // stay for the next run, one per task, and goes with the project's
    // folder like its other lock files. The lock is held until the
    // result has been read and printed: what the command prints is
    // what IT did (the row as it wrote it, read here under the lock),
    // never a later reading after a rival moved the row.
    let lock_path = handover_lock_path(plan.task_id);
    let options = wefton_state_ports::store::LockOptions {
        timeout: Duration::ZERO,
        ..wefton_state_ports::store::default_lock_options()
    };
    let handover_lock = match plan.store.acquire_file_lock(&lock_path, &options) {
        Ok(lock) => lock,
        Err(error) if is_lock_timeout(&error) => return Err(handover_busy(plan, &lock_path)),
        Err(error) => return Err(error),
    };
    // Authorize and validate before any carry-record mutation: a
    // refused hand-over changes nothing at all.
    wefton_messages::task_lifecycle::authorize_handover(tasks, plan.task_id, actor, plan.seat)?;
    route(plan, tasks, actor, ROUTE_RETRIES)?;
    let row = plan
        .store
        .get("tasks", plan.task_id)?
        .ok_or_else(|| not_found("task not found"))?;
    Ok((row, handover_lock))
}

/// Test hook for the report race: pause during `task hand-over`'s
/// report (the row is written, the task lock still held) until the
/// stop directory holds `report.go`. Same variables as the carry
/// stops, no new words.
pub(crate) fn handover_report_stop() {
    stop_point("report");
}

/// The lock file one whole `task hand-over` holds: one per task in
/// the project's locks folder, through the same lock helper the
/// runner's maintenance passes use (`StorePort::acquire_file_lock`).
pub(crate) fn handover_lock_path(task_id: &str) -> PathBuf {
    PathBuf::from(format!("locks/handover-{}.lock", handover_lock_id(task_id)))
}

/// The file-safe part of the lock name: task ids are already safe
/// (`task_` + hex), anything else is hashed, so no id can escape the
/// locks folder or collide with another name there.
fn handover_lock_id(task_id: &str) -> String {
    let safe = !task_id.is_empty()
        && task_id.len() <= 128
        && task_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        && !task_id.starts_with('.')
        && !task_id.contains("..");
    if safe {
        task_id.to_string()
    } else {
        wefton_foundation::sha256_hex(task_id.as_bytes())
    }
}

/// Whether the lock helper refused because another process holds the
/// lock (a zero wait), as opposed to a broken path or store.
fn is_lock_timeout(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout")
}

/// Whether the lock helper refused because this thread already holds
/// the lock (the hand-over's own move seating its seat): the caller
/// already holds it, so it proceeds without taking it again.
fn is_lock_reentrant(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_reentrant")
}

/// One sentence for the hand-over that found another at work: when
/// the holder took the lock and the one way on.
fn handover_busy(plan: &CarryPlan, lock_path: &Path) -> WeftonError {
    let since = handover_holder_since(plan, lock_path);
    refused(
        "handover_carry_busy",
        format!(
            "another hand-over of this task is at work since {since}, run the same command again when it is done / 另一個此任務的移交自 {since} 起執行中，請待其完成後重跑同一命令"
        ),
        "",
    )
}

/// When the holding hand-over took the lock: the lock file's last
/// write, which its take set. A store without a data dir or an
/// unreadable file falls back to now; the sentence still refuses.
fn handover_holder_since(plan: &CarryPlan, lock_path: &Path) -> String {
    let at = plan
        .store
        .data_root()
        .map(|root| root.join("projects").join(plan.project).join(lock_path))
        .and_then(|path| std::fs::metadata(&path).ok())
        .and_then(|meta| meta.modified().ok())
        .unwrap_or_else(SystemTime::now);
    let day = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() % 86_400);
    format!("{:02}:{:02}:{:02} UTC", day / 3600, day / 60 % 60, day % 60)
}

/// How many times a hand-over re-reads the task and routes again
/// after another writer took the row first.
const ROUTE_RETRIES: u8 = 4;

/// Route one hand-over attempt from a fresh read. Every carry-record
/// write below is chained on the row version it read, so two
/// hand-overs of one task at the same time cannot both write: the
/// loser re-reads here and either resumes the same hand-over or
/// refuses against the rival's marker. Exactly one wins.
fn route(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    retries: u8,
) -> Result<(), WeftonError> {
    let task = plan
        .store
        .get("tasks", plan.task_id)?
        .ok_or_else(|| not_found("task not found"))?;
    match route_once(plan, tasks, actor, &task) {
        Err(error) if is_clash(&error) && retries > 0 => route(plan, tasks, actor, retries - 1),
        Err(error) if is_clash(&error) => Err(refused(
            "handover_carry_clash",
            "another hand-over of this task is being written right now; run the same hand-over again after it finishes / 另一個此任務的移交正在寫入；請待其完成後重跑同一移交"
                .to_string(),
            "",
        )),
        other => other,
    }
}

fn route_once(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<(), WeftonError> {
    let assignee = text_field(task, "assignee");
    let pending = read_pending(task);
    match (pending, assignee) {
        (Some(found), Some(now))
            if found.to == plan.seat && now == plan.seat && found.from != plan.seat =>
        {
            resume_finished(plan, &found, task.version)
        }
        (Some(found), Some(now))
            if found.to == plan.seat && now == found.from && found.from != plan.seat =>
        {
            resume_running(plan, tasks, actor, &found, task.version)
        }
        (Some(found), Some(now)) if found.to != plan.seat && found.from == now => Err(refused(
            "handover_carry_pending",
            format!(
                "hand-over of this task to {} is unfinished (step {}); re-run the same hand-over to finish it, then hand on / 此任務移交給 {} 未完成（步驟 {}）；請重跑同一移交完成後再轉交",
                found.to, found.step, found.to, found.step,
            ),
            "",
        )),
        // The rival's move already landed but its record is not final:
        // never start over on it — refuse naming the winner, so exactly
        // one hand-over wins and the loser's answer names it.
        (Some(found), Some(now)) if found.to != plan.seat && found.to == now => Err(refused(
            "handover_carry_pending",
            format!(
                "hand-over of this task to {} is unfinished (step {}); re-run the same hand-over to finish it, then hand on / 此任務移交給 {} 未完成（步驟 {}）；請重跑同一移交完成後再轉交",
                found.to, found.step, found.to, found.step,
            ),
            "",
        )),
        // Stale means neither end matches the task any more: the task
        // moved on by other means. A marker whose move landed, or
        // whose start still holds the task, is never stale.
        (Some(found), Some(now))
            if found.to != plan.seat && found.from != now && found.to != now =>
        {
            wefton_foundation::eprintln_clean!(
                "a stale hand-over marker ({} to {}) no longer matches this task; starting over / 陳舊的移交標記（{} 到 {}）已不符此任務；重新開始",
                found.from,
                found.to,
                found.from,
                found.to,
            );
            fresh_handover(plan, tasks, actor, task)
        }
        (Some(found), None) => {
            wefton_foundation::eprintln_clean!(
                "a stale hand-over marker ({} to {}) no longer matches this task; starting over / 陳舊的移交標記（{} 到 {}）已不符此任務；重新開始",
                found.from,
                found.to,
                found.from,
                found.to,
            );
            let _ = &found;
            fresh_handover(plan, tasks, actor, task)
        }
        (Some(_), _) => Err(moved_on(plan.seat, "resuming its hand-over")),
        (None, Some(now)) if now == plan.seat => {
            move_nocarry(plan, tasks, actor, task.version)?;
            Ok(())
        }
        (None, _) => fresh_handover(plan, tasks, actor, task),
    }
}

/// Whether the error is our own lost compare-and-set on the
/// carry-record write (a rival hand-over took the row first), as
/// opposed to any other refusal, which all carry other reasons.
fn is_clash(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "handover_carry_clash")
}

/// A hand-over whose move already landed (a kill between move and
/// record): the branch already stands, so verify or repair it, write
/// the final record, and print the word. Never moves again.
fn resume_finished(plan: &CarryPlan, found: &Pending, version: u64) -> Result<(), WeftonError> {
    if plan.without_work && found.kind == "carry" {
        restore_branch(plan, found)?;
        let summary = inspect_old_work(plan, &found.from);
        write_final(plan, final_skipped(plan, &found.from, &summary), version)?;
        print_skipped(&found.from, &summary);
        die_after("record");
        return Ok(());
    }
    if found.kind == "carry" {
        ensure_branch(plan, found)?;
    }
    let value = match found.kind.as_str() {
        "skipped" => final_skipped(plan, &found.from, &inspect_old_work(plan, &found.from)),
        "none" => final_none_from_pending(plan, found),
        _ => final_carried_from_pending(plan, found)?,
    };
    let version = restore_base(plan, found, version)?;
    write_final(plan, value, version)?;
    print_pending_word(plan, found)?;
    die_after("record");
    Ok(())
}

/// A hand-over killed before its move: validate again quickly and run
/// every step the pending marker does not yet show as done.
fn resume_running(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    found: &Pending,
    version: u64,
) -> Result<(), WeftonError> {
    if plan.without_work {
        if found.kind == "carry" && (found.step == "built" || found.step == "branch") {
            restore_branch(plan, found)?;
        }
        // A resumed skip from a carry marker marks skipped before the
        // move: the move's own seating runs under this same lock and
        // sees the marker, and a carry with the branch put back would
        // fence it. Fresh skips already mark skipped; the first retry
        // after `branch` works at once instead of refusing once.
        let (moved, version) = if found.kind == "carry" {
            let mut skipped = found.clone();
            skipped.kind = "skipped".to_string();
            let version = write_pending(plan, &skipped, version)?;
            (skipped, version)
        } else {
            (found.clone(), version)
        };
        let summary = inspect_old_work(plan, &moved.from);
        let version = move_task(plan, tasks, actor, &moved, false, version)?;
        write_final(plan, final_skipped(plan, &moved.from, &summary), version)?;
        print_skipped(&moved.from, &summary);
        die_after("record");
        return Ok(());
    }
    let validated = validate(plan, &found.from)?;
    execute(plan, tasks, actor, found, &validated, version)
}

/// A hand-over with no marker in flight: validate, mark, build, set the
/// branch, move, record. Takes the task row the route read, so the
/// marker write fails when another hand-over took the row first.
fn fresh_handover(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    task: &wefton_state_ports::store::StoredRecord,
) -> Result<(), WeftonError> {
    let old = text_field(task, "assignee");
    let Some(old) = old else {
        // No owner, no old work: mark, move, and record the word.
        let prev = task.fields.get(CARRIED_FIELD).cloned();
        let new_folder = seat_folder(plan, plan.seat).unwrap_or_default();
        let found = Pending::fresh_none(plan, "", &new_folder, "no-owner", prev);
        let version = write_pending(plan, &found, task.version)?;
        die_after("mark");
        let version = move_task(plan, tasks, actor, &found, false, version)?;
        die_after("move");
        write_final(plan, final_none_from_pending(plan, &found), version)?;
        print_pending_word(plan, &found)?;
        die_after("record");
        return Ok(());
    };
    if old == plan.seat {
        move_nocarry(plan, tasks, actor, task.version)?;
        return Ok(());
    }
    let validated = validate(plan, &old)?;
    let prev = task.fields.get(CARRIED_FIELD).cloned();
    let prev_base = text_field(task, "assignedBase");
    let found = Pending::fresh(plan, &old, &validated, prev, prev_base);
    let version = write_pending(plan, &found, task.version)?;
    die_after("mark");
    execute(plan, tasks, actor, &found, &validated, version)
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

impl Pending {
    fn fresh(
        plan: &CarryPlan,
        old: &str,
        validated: &Validated,
        prev: Option<JsonValue>,
        prev_base: Option<String>,
    ) -> Self {
        let (kind, word) = if plan.without_work {
            ("skipped".to_string(), String::new())
        } else if validated.carry {
            ("carry".to_string(), String::new())
        } else {
            ("none".to_string(), validated.word.clone())
        };
        Self {
            from: old.to_string(),
            to: plan.seat.to_string(),
            kind,
            step: "valid".to_string(),
            carried: None,
            unfinished: None,
            branch: validated.branch.clone(),
            prev_base,
            prev_head: validated.prev_head.clone(),
            prev_ref: validated.prev_ref.clone(),
            old_head: validated.work.head.clone(),
            old_folder: validated.old_folder.clone(),
            new_folder: validated.new_folder.clone(),
            files: validated.work.uncommitted_files(),
            skipped: 0,
            ignored_names: validated.work.ignored_names.clone(),
            ignored_total: validated.work.ignored_total,
            ignored_capped: validated.work.ignored_capped,
            secret_names: validated
                .work
                .secrets
                .iter()
                .take(CARRY_MAX_NAMES)
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect(),
            secret_total: validated.work.secrets.len(),
            state_note: validated.work.state_note.clone(),
            word,
            prev,
        }
    }

    fn fresh_none(
        plan: &CarryPlan,
        old: &str,
        new_folder: &str,
        word: &str,
        prev: Option<JsonValue>,
    ) -> Self {
        Self {
            from: old.to_string(),
            to: plan.seat.to_string(),
            kind: "none".to_string(),
            step: "valid".to_string(),
            carried: None,
            unfinished: None,
            branch: String::new(),
            prev_base: None,
            prev_head: None,
            prev_ref: None,
            old_head: None,
            old_folder: String::new(),
            new_folder: new_folder.to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: word.to_string(),
            prev,
        }
    }

    fn value(&self, seat: &str) -> JsonValue {
        let strings = |names: &[String]| {
            JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect())
        };
        let maybe = |sha: &Option<String>| match sha {
            Some(sha) => JsonValue::String(sha.clone()),
            None => JsonValue::Null,
        };
        JsonValue::Object(BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("pending".to_string()),
            ),
            ("from".to_string(), JsonValue::String(self.from.clone())),
            ("to".to_string(), JsonValue::String(seat.to_string())),
            (
                "at".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(now_secs())),
            ),
            ("kind".to_string(), JsonValue::String(self.kind.clone())),
            ("step".to_string(), JsonValue::String(self.step.clone())),
            ("carried".to_string(), maybe(&self.carried)),
            ("unfinished".to_string(), maybe(&self.unfinished)),
            ("branch".to_string(), JsonValue::String(self.branch.clone())),
            ("prevBase".to_string(), maybe(&self.prev_base)),
            ("prevHead".to_string(), maybe(&self.prev_head)),
            ("prevRef".to_string(), maybe(&self.prev_ref)),
            ("oldHead".to_string(), maybe(&self.old_head)),
            (
                "oldFolder".to_string(),
                JsonValue::String(self.old_folder.clone()),
            ),
            (
                "newFolder".to_string(),
                JsonValue::String(self.new_folder.clone()),
            ),
            (
                "uncommittedFiles".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.files as u64)),
            ),
            (
                "skipped".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.skipped as u64)),
            ),
            ("ignoredNames".to_string(), strings(&self.ignored_names)),
            (
                "ignoredTotal".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.ignored_total as u64)),
            ),
            (
                "ignoredCapped".to_string(),
                JsonValue::Bool(self.ignored_capped),
            ),
            ("secretNames".to_string(), strings(&self.secret_names)),
            (
                "secretTotal".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(self.secret_total as u64)),
            ),
            (
                "stateNote".to_string(),
                JsonValue::String(self.state_note.clone()),
            ),
            ("word".to_string(), JsonValue::String(self.word.clone())),
            (
                "prev".to_string(),
                self.prev.clone().unwrap_or(JsonValue::Null),
            ),
        ]))
    }
}

/// The pending marker's shape, when this task's hand-over is in
/// flight. Unknown shapes are not ours: `None`, so the caller treats
/// the task as unmarked.
fn read_pending(task: &wefton_state_ports::store::StoredRecord) -> Option<Pending> {
    let Some(JsonValue::Object(carried)) = task.fields.get(CARRIED_FIELD) else {
        return None;
    };
    if !matches!(carried.get("state"), Some(JsonValue::String(state)) if state == "pending") {
        return None;
    }
    let text = |key: &str| match carried.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    let names = |key: &str| match carried.get(key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(name) => Some(name.clone()),
                _ => None,
            })
            .take(CARRY_MAX_NAMES)
            .collect(),
        _ => Vec::new(),
    };
    let count = |key: &str| match carried.get(key) {
        Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0) as usize,
        _ => 0,
    };
    let from = text("from").filter(|from| !from.trim().is_empty())?;
    let to = text("to").filter(|to| !to.trim().is_empty())?;
    let kind = text("kind").filter(|kind| matches!(kind.as_str(), "carry" | "none" | "skipped"))?;
    let step = text("step").filter(|step| matches!(step.as_str(), "valid" | "built" | "branch"))?;
    Some(Pending {
        from,
        to,
        kind,
        step,
        carried: text("carried").filter(|sha| is_commit_id(sha)),
        unfinished: text("unfinished").filter(|sha| is_commit_id(sha)),
        branch: text("branch").unwrap_or_default(),
        prev_base: text("prevBase"),
        prev_head: text("prevHead").filter(|sha| is_commit_id(sha)),
        prev_ref: text("prevRef"),
        old_head: text("oldHead").filter(|sha| is_commit_id(sha)),
        old_folder: text("oldFolder").unwrap_or_default(),
        new_folder: text("newFolder").unwrap_or_default(),
        files: count("uncommittedFiles"),
        skipped: count("skipped"),
        ignored_names: names("ignoredNames"),
        ignored_total: count("ignoredTotal"),
        ignored_capped: matches!(carried.get("ignoredCapped"), Some(JsonValue::Bool(true))),
        secret_names: names("secretNames"),
        secret_total: count("secretTotal"),
        state_note: text("stateNote").unwrap_or_default(),
        word: text("word").unwrap_or_default(),
        prev: match carried.get("prev") {
            Some(JsonValue::Null) | None => None,
            Some(value) => Some(value.clone()),
        },
    })
}

/// Whether the seat already stands on its carried commit: the pending
/// or final record names this seat and this head. Seating keeps such a
/// branch as it is — the move's own stand and the next worker start
/// alike.
pub(crate) fn seat_stands_on_carried(
    task: Option<&wefton_state_ports::store::StoredRecord>,
    agent_id: &str,
    head: &str,
) -> bool {
    let Some(task) = task else {
        return false;
    };
    let Some(JsonValue::Object(carried)) = task.fields.get(CARRIED_FIELD) else {
        return false;
    };
    let state = match carried.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => return false,
    };
    if state != "pending" && state != "carried" {
        return false;
    }
    let to = match carried.get("to") {
        Some(JsonValue::String(to)) => to.as_str(),
        _ => return false,
    };
    if to != agent_id {
        return false;
    }
    match carried.get("carried") {
        Some(JsonValue::String(sha)) => sha == head,
        _ => false,
    }
}

/// Whether seating this task on this seat must refuse: a hand-over is
/// unfinished and this stand is neither its kept branch nor the move's
/// own stand for a carry-free marker.
pub(crate) fn handover_fence(
    task: Option<&wefton_state_ports::store::StoredRecord>,
    agent_id: &str,
    head: Option<&str>,
) -> Option<WeftonError> {
    let task = task?;
    let found = read_pending(task)?;
    if found.kind == "carry"
        && found.to == agent_id
        && let (Some(carried), Some(head)) = (found.carried.as_deref(), head)
        && carried == head
    {
        return None;
    }
    if found.kind != "carry" && found.to == agent_id {
        return None;
    }
    Some(refused(
        "handover_carry_pending",
        format!(
            "hand-over of this task from {} to {} is unfinished (step {}); re-run the same hand-over to finish it before starting work / 此任務從 {} 移交給 {} 未完成（步驟 {}）；動手前請重跑同一移交完成它",
            found.from, found.to, found.step, found.from, found.to, found.step,
        ),
        "",
    ))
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

/// Read-only validation: both seats idle, the old work provable, the
/// new seat fit to take it. Refuses name the folder; nothing is
/// written anywhere.
fn validate(plan: &CarryPlan, old: &str) -> Result<Validated, WeftonError> {
    // Never a torn read from a live turn; the move checks again.
    if seat_occupied(plan.store, plan.project, plan.task_id, old) {
        return Err(refused(
            "handover_owner_busy",
            format!(
                "The old seat {old} is still working on it. Stop that turn, then hand over. / 舊席位 {old} 仍在處理中；請先停止該回合再移交。"
            ),
            "",
        ));
    }
    let old_agent = plan.store.get("agents", old)?;
    let old_folder = old_agent
        .as_ref()
        .and_then(|agent| text_field(agent, "worktree"));
    let new_agent = plan.store.get("agents", plan.seat)?;
    let new_folder = new_agent
        .as_ref()
        .and_then(|agent| text_field(agent, "worktree"));
    let none = |word: &str, old_folder: &str, new_folder: &str| Validated {
        carry: false,
        word: word.to_string(),
        work: OldWork::empty(),
        old_folder: old_folder.to_string(),
        new_folder: new_folder.to_string(),
        branch: String::new(),
        prev_head: None,
        prev_ref: None,
    };
    let Some(old_folder) = old_folder else {
        return Ok(none(
            "the old seat names no folder; nothing to carry",
            "",
            new_folder.as_deref().unwrap_or(""),
        ));
    };
    let Some(new_folder) = new_folder else {
        // Seats without folders (reruns, repo-less rigs): nothing to
        // set, with a word, not refused.
        return Ok(none(
            "the new seat names no folder; the work stays in the old folder",
            &old_folder,
            "",
        ));
    };
    // The new seat must be idle: never write into a live turn's folder.
    if seat_occupied(plan.store, plan.project, plan.task_id, plan.seat) {
        return Err(refused(
            "handover_carry_seat_busy",
            format!(
                "hand-over cannot carry into the new seat {}'s folder {new_folder}: a turn is running there — run the same hand-over again after it ends / 移交無法攜帶進新席位 {} 的資料夾 {new_folder}：該處有回合在跑——結束後重跑同一移交",
                plan.seat, plan.seat
            ),
            &new_folder,
        ));
    }
    if same_folder(&old_folder, &new_folder) {
        return Ok(none(
            "both seats share one folder; the work is already there",
            &old_folder,
            &new_folder,
        ));
    }
    let ctx = Folders::new(plan)?;
    if plan.without_work {
        // The leader's word proceeds without the work even when the
        // old folder cannot be read: the skip record describes what
        // stayed behind best-effort, and never refuses here.
        let work = read_old_work(&ctx, old, &old_folder).unwrap_or_else(|_| OldWork::empty());
        return Ok(Validated {
            carry: false,
            word: String::new(),
            work,
            old_folder,
            new_folder,
            branch: String::new(),
            prev_head: None,
            prev_ref: None,
        });
    }
    let mut work = read_old_work(&ctx, old, &old_folder)?;
    if work.head.is_none() {
        // No repository, or an empty one: with a word, not refused.
        // The stayed files keep their names: the word, the record and
        // the brief render them from the pending marker.
        work.state_note = String::new();
        let mut out = none(&work.word, &old_folder, &new_folder);
        out.work.ignored_names = work.ignored_names;
        out.work.ignored_total = work.ignored_total;
        out.work.ignored_capped = work.ignored_capped;
        return Ok(out);
    }
    // The new seat's branch must be fit to move: a git folder, clean,
    // holding no other task's work.
    let dest = Path::new(&new_folder);
    match dest.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(none(
                "the new seat's folder is missing; the work stays in the old folder",
                &old_folder,
                &new_folder,
            ));
        }
        Err(error) => {
            return Err(refused(
                "handover_carry_target",
                format!(
                    "hand-over cannot read the new seat's folder {new_folder} ({error}); it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取新席位的資料夾 {new_folder}（{error}）；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
                ),
                &new_folder,
            ));
        }
        Ok(meta) if !meta.is_dir() => return Err(target_unreadable(&new_folder)),
        Ok(_) => {}
    }
    if !dest.join(".git").exists() {
        return Ok(none(
            "the new seat's folder is not a git repository; the work stays in the old folder",
            &old_folder,
            &new_folder,
        ));
    }
    let whose = ctx.whose(dest);
    let prev_head = git_text(dest, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    if git_run(dest, &["rev-parse", "--verify", "HEAD"], &whose).is_none() && prev_head.is_none() {
        // No HEAD at all and no commit: an empty repository. There is
        // nothing to orphan; the branch move below still applies.
    }
    let prev_ref = match git_text(dest, &["symbolic-ref", "--quiet", "HEAD"], &whose) {
        Some(name) if name.starts_with("refs/heads/") => Some(name),
        _ => prev_head
            .as_ref()
            .map(|_| "HEAD-detached".to_string())
            .or(Some("HEAD-unborn".to_string())),
    };
    check_new_clean(dest, &whose, &new_folder)?;
    check_new_idle_tasks(plan, &new_folder)?;
    let new_head = prev_head.clone().unwrap_or_default();
    if !work.uncommitted() && work.head.as_deref() == Some(new_head.as_str()) {
        return Ok(none(
            "the old seat holds no new work; both seats stand at the same commit",
            &old_folder,
            &new_folder,
        ));
    }
    let name = new_agent
        .as_ref()
        .and_then(|agent| text_field(agent, "name"))
        .unwrap_or_default();
    let branch = wefton_projects::worktree_alloc::branch_name_for(
        if name.trim().is_empty() {
            None
        } else {
            Some(name.as_str())
        },
        plan.project,
    )
    .map_err(|error| {
        refused(
            "handover_carry_target",
            format!(
                "hand-over cannot name the new seat {}'s branch ({}); run the same hand-over again, or add --without-work to proceed without the work / 移交無法命名新席位 {} 的分支（{}）；請重跑同一移交，或加 --without-work 不攜帶工作繼續",
                plan.seat, error.message, plan.seat, error.message
            ),
            &new_folder,
        )
    })?;
    Ok(Validated {
        carry: true,
        word: String::new(),
        work,
        old_folder,
        new_folder,
        branch,
        prev_head,
        prev_ref,
    })
}

/// Both seats sharing one folder: the work is already there.
fn same_folder(old_folder: &str, new_folder: &str) -> bool {
    std::fs::canonicalize(old_folder)
        .ok()
        .zip(std::fs::canonicalize(new_folder).ok())
        .is_some_and(|(old, new)| old == new)
}

/// The new seat's tree must be clean: any tracked change refuses with
/// its names. Untracked files may stay when few; the branch move
/// refuses those it would overwrite.
fn check_new_clean(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    new_folder: &str,
) -> Result<(), WeftonError> {
    let (status, cut) = git_output_capped(
        dest,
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
    )
    .ok_or_else(|| target_unreadable(new_folder))?;
    if cut {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot carry into {new_folder}: its tree holds too many changed files to verify — clean it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：其工作樹變更過多無法核實——清理後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            new_folder,
        ));
    }
    let mut dirty: Vec<String> = Vec::new();
    let mut untracked = 0usize;
    for entry in parse_status_z(&status) {
        match entry.code {
            [b'?', b'?'] => untracked += 1,
            [b'!', b'!'] => {}
            _ => {
                if dirty.len() < 5 {
                    dirty.push(String::from_utf8_lossy(&entry.path).into_owned());
                }
            }
        }
    }
    if !dirty.is_empty() {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot carry into {new_folder}: its tree is not clean ({}) — clean it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：其工作樹不乾淨（{}）——清理後重跑同一移交，或加 --without-work 不攜帶工作繼續",
                dirty.join(", "),
                dirty.join(", "),
            ),
            new_folder,
        ));
    }
    if untracked > NEW_UNTRACKED_MAX {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot carry into {new_folder}: {untracked} untracked files are too many to verify — clean it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：{untracked} 個未追蹤檔案過多無法核實——清理後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            new_folder,
        ));
    }
    Ok(())
}

/// The new seat must hold no other live task: moving its branch would
/// pull another task's folder along.
fn check_new_idle_tasks(plan: &CarryPlan, new_folder: &str) -> Result<(), WeftonError> {
    let found = plan.store.list_bounded(
        "tasks",
        &|row| {
            text_field(row, "assignee").as_deref() == Some(plan.seat)
                && row.id.as_str() != plan.task_id
                && !matches!(
                    text_field(row, "state").as_deref(),
                    Some("DONE" | "CANCELLED" | "FAILED" | "PENDING")
                )
        },
        1024,
        1_048_576,
    )?;
    let held = match found {
        wefton_state_ports::store::Bounded::Complete(rows) => {
            rows.into_iter().map(|row| row.id).collect::<Vec<_>>()
        }
        wefton_state_ports::store::Bounded::Exceeded { .. } => {
            return Err(refused(
                "handover_carry_target",
                format!(
                    "hand-over cannot carry into {new_folder}: the new seat holds too many tasks to inspect — run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：新席位任務過多無法檢查——請重跑同一移交，或加 --without-work 不攜帶工作繼續"
                ),
                new_folder,
            ));
        }
    };
    if held.is_empty() {
        return Ok(());
    }
    let mut shown: Vec<&str> = held.iter().take(5).map(String::as_str).collect();
    if held.len() > 5 {
        shown.push("…");
    }
    let held = shown.join(", ");
    Err(refused(
        "handover_carry_target",
        format!(
            "hand-over cannot carry into {new_folder}: the new seat still holds {held} — hand those on first, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：新席位仍握有 {held}——請先轉交它們，或加 --without-work 不攜帶工作繼續"
        ),
        new_folder,
    ))
}

struct StatusEntry {
    code: [u8; 2],
    path: Vec<u8>,
    renamed_from: Option<Vec<u8>>,
}

/// Parse `status --porcelain=v1 -z` output (bounded by the caller).
/// Paths stay bytes: no name is ever rewritten to carry it.
fn parse_status_z(output: &[u8]) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut parts = output.split(|byte| *byte == 0);
    while let Some(entry) = parts.next() {
        if entry.is_empty() {
            continue;
        }
        if entries.len() > CARRY_MAX_FILES {
            break;
        }
        if entry.len() < 4 {
            continue;
        }
        let code = [entry[0], entry[1]];
        // A rename lists the new path first and the old one after; the
        // carry reads the new one and drops the old one from its tree.
        let renamed_from = if (code[0] == b'R' || code[0] == b'C') && entry[2] == b' ' {
            parts.next().and_then(|old| {
                if old.is_empty() {
                    None
                } else {
                    Some(old.to_vec())
                }
            })
        } else {
            None
        };
        let raw = if entry[2] == b' ' { &entry[3..] } else { entry };
        if raw.is_empty() {
            continue;
        }
        entries.push(StatusEntry {
            code,
            path: raw.to_vec(),
            renamed_from,
        });
    }
    entries
}

/// A relative path the carry may read: no escape, no `.git`, no
/// control character (paths frame `mktree` input).
fn safe_rel(path: &[u8]) -> bool {
    if path.is_empty() || path.starts_with(b"/") {
        return false;
    }
    if path.iter().any(|byte| byte.is_ascii_control()) {
        return false;
    }
    for part in path.split(|byte| *byte == b'/') {
        if part.is_empty() || part == b"." || part == b".." || part == b".git" {
            return false;
        }
    }
    true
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

/// A path whose file name (or any folder on its way) looks like a
/// secret: `.env` files, key files, sign-in files. Matching errs on
/// the safe side: a matched file is not committed, only named.
fn secret_like(path: &[u8]) -> bool {
    let lower = path.to_ascii_lowercase();
    for part in lower.split(|byte| *byte == b'/') {
        if part.is_empty() {
            continue;
        }
        // `.env`, `.env.local`, ...
        if part == b".env" || part.starts_with(b".env.") {
            return true;
        }
        // Key files by extension or well-known name.
        if let Some(dot) = part.iter().rposition(|byte| *byte == b'.') {
            match &part[dot + 1..] {
                b"pem" | b"key" | b"p12" | b"pfx" | b"jks" | b"keystore" => return true,
                _ => {}
            }
        }
        if matches!(
            part,
            b"id_rsa"
                | b"id_ecdsa"
                | b"id_ed25519"
                | b"id_dsa"
                | b"private_key"
                | b"private-key"
                | b"secret_key"
                | b"secret-key"
        ) {
            return true;
        }
        // Numbered host keys (`id_rsa.1`); public halves (`.pub`)
        // travel — they are meant to be shared.
        if (part.starts_with(b"id_rsa.")
            || part.starts_with(b"id_ecdsa.")
            || part.starts_with(b"id_ed25519.")
            || part.starts_with(b"id_dsa."))
            && !part.ends_with(b".pub")
        {
            return true;
        }
        // Sign-ins, tokens, passwords, credentials.
        for word in [
            "secret".as_bytes(),
            "credential".as_bytes(),
            "private_key".as_bytes(),
            "private-key".as_bytes(),
            "signin".as_bytes(),
            "sign-in".as_bytes(),
            "sign_in".as_bytes(),
            "auth_token".as_bytes(),
            "authtoken".as_bytes(),
            "password".as_bytes(),
            "passwd".as_bytes(),
        ] {
            if part.windows(word.len()).any(|window| window == word) {
                return true;
            }
        }
    }
    false
}

fn is_commit_id(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Read the old seat's work: its HEAD, every uncommitted path, the
/// ignored names, and the state line. Committed work needs no range:
/// the branch move carries the whole head. Refuses naming the folder
/// when the work cannot be proven or is too large. A folder without
/// git is not refused: there is simply nothing provable to carry.
fn read_old_work(ctx: &Folders, old: &str, old_folder: &str) -> Result<OldWork, WeftonError> {
    let from = Path::new(old_folder);
    let whose = ctx.whose(from);
    let unreadable = |why: &str| {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot read the old seat {old}'s folder {old_folder} ({why}); it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取舊席位 {old} 的資料夾 {old_folder}（{why}）；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            old_folder,
        )
    };
    // No `.git` (a plain folder, or a linked worktree's pointer file
    // missing): git would read an enclosing repository instead, so no
    // git call runs here at all.
    if !from.join(".git").exists() {
        return no_repo_work(from);
    }
    let head = git_text(from, &["rev-parse", "--verify", "HEAD^{commit}"], &whose)
        .filter(|head| is_commit_id(head));
    let Some(head) = head else {
        let mut work = OldWork::empty();
        work.word = "the old seat's folder has no commit yet; nothing to carry".to_string();
        return Ok(work);
    };
    let (status, cut) = git_output_capped(
        from,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
        &whose,
        CARRY_MAX_FILES * 300 + 1024,
    )
    .ok_or_else(|| unreadable("its status cannot be listed"))?;
    if cut {
        return Err(too_large(old, old_folder, "the changed files"));
    }
    let mut tracked = Vec::new();
    let mut untracked = Vec::new();
    let mut secrets = Vec::new();
    for entry in parse_status_z(&status) {
        if !safe_rel(&entry.path) {
            return Err(unreadable(&format!(
                "it holds an unsafe path {}",
                truncate_lossy(&entry.path, 120)
            )));
        }
        if let Some(from) = &entry.renamed_from
            && !safe_rel(from)
        {
            return Err(unreadable(&format!(
                "it holds an unsafe path {}",
                truncate_lossy(from, 120)
            )));
        }
        match entry.code {
            [b'?', b'?'] => {
                if secret_like(&entry.path) {
                    secrets.push(entry.path);
                } else {
                    untracked.push(entry.path);
                }
            }
            [b'!', b'!'] => {}
            _ => tracked.push(TrackedChange {
                path: entry.path,
                renamed_from: entry.renamed_from,
            }),
        }
    }
    if tracked.len() + untracked.len() + secrets.len() > CARRY_MAX_FILES {
        return Err(too_large(old, old_folder, "the changed files"));
    }
    // A secret-like name git cannot spell in our words still refuses:
    // silently dropping it would lose the warning, carrying it would
    // publish it.
    for secret in &secrets {
        if String::from_utf8(secret.clone()).is_err() {
            return Err(unreadable(
                "it holds a secret-like file with a name that cannot be shown",
            ));
        }
    }
    let (ignored_names, ignored_total, ignored_capped) = read_ignored(from, &whose)
        .ok_or_else(|| unreadable("its ignored files cannot be listed"))?;
    let state_note = read_state_note(from, &whose);
    // Charge each carried worktree file once. The diff is not carried;
    // counting it as well would reject files within the carry budget.
    let mut bytes = 0u64;
    for change in &tracked {
        // Directories are gitlinks or replacements; their individual
        // untracked children, if any, are charged below.
        if join_rel(from, &change.path)
            .and_then(|path| std::fs::symlink_metadata(path).ok())
            .is_some_and(|metadata| metadata.file_type().is_dir())
        {
            continue;
        }
        // Absent is a deletion: nothing to measure.
        if let Some(size) = estimate_bytes(from, &change.path) {
            bytes += size;
            if bytes > CARRY_MAX_BYTES {
                return Err(too_large(old, old_folder, "the uncommitted diff"));
            }
        }
    }
    for path in &untracked {
        bytes +=
            estimate_bytes(from, path).ok_or_else(|| unreadable("its files cannot be measured"))?;
        if bytes > CARRY_MAX_BYTES {
            return Err(too_large(old, old_folder, "untracked files"));
        }
    }
    Ok(OldWork {
        head: Some(head),
        tracked,
        untracked,
        secrets,
        ignored_names,
        ignored_total,
        ignored_capped,
        state_note,
        word: String::new(),
    })
}

/// The old folder is not a readable repository: its files stay where
/// they are, named with a word. Never refused — except a folder that
/// exists but cannot be listed at all: what cannot be proven cannot
/// be handed over sight unseen.
fn no_repo_work(from: &Path) -> Result<OldWork, WeftonError> {
    let mut work = OldWork::empty();
    match folder_names(from) {
        FolderNames::Missing => {
            work.word = "the old seat's folder is missing; nothing to carry".to_string();
        }
        FolderNames::Empty => {
            work.word = "the old seat's folder holds no files; nothing to carry".to_string();
        }
        FolderNames::Names(names) => {
            let total = names.len();
            let shown: Vec<String> = names.into_iter().take(CARRY_MAX_NAMES).collect();
            work.ignored_capped = total > shown.len();
            work.ignored_names = shown;
            work.ignored_total = total;
            work.word =
                "the old seat's folder is not a git repository; its files stay there".to_string();
        }
        FolderNames::Unreadable => {
            return Err(refused(
                "handover_carry_unreadable",
                format!(
                    "hand-over cannot list the old seat's folder {}; it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法列出舊席位的資料夾 {}；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
                    from.display(),
                    from.display(),
                ),
                &from.display().to_string(),
            ));
        }
    }
    Ok(work)
}

enum FolderNames {
    Missing,
    Empty,
    Names(Vec<String>),
    Unreadable,
}

/// Top-level names of a folder that is not a repository, at most.
fn folder_names(dir: &Path) -> FolderNames {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return FolderNames::Missing;
        }
        Err(_) => return FolderNames::Unreadable,
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        if names.len() > CARRY_MAX_NAMES {
            break;
        }
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    if names.is_empty() {
        FolderNames::Empty
    } else {
        FolderNames::Names(names)
    }
}

/// Ignored paths, collapsed to folders, named at most 20 and then the
/// number. `None` when git cannot list them.
fn read_ignored(
    from: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<(Vec<String>, usize, bool)> {
    // `normal` untracked mode: `no` would hide the ignored files too.
    let (out, cut) = git_output_capped(
        from,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
            "--untracked-files=normal",
        ],
        whose,
        65_536,
    )?;
    let mut names = Vec::new();
    let mut total = 0usize;
    for entry in parse_status_z(&out) {
        if entry.code != *b"!!" {
            continue;
        }
        total += 1;
        if names.len() < CARRY_MAX_NAMES {
            names.push(String::from_utf8_lossy(&entry.path).into_owned());
        }
    }
    Some((names, total, cut))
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

fn truncate_lossy(path: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(path);
    if text.chars().count() <= max {
        text.into_owned()
    } else {
        let kept: String = text.chars().take(max).collect();
        format!("{kept}…")
    }
}

/// Join a git byte path onto a folder. `None` where the platform
/// cannot spell it (non-UTF-8 outside unix).
fn join_rel(root: &Path, rel: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(root.join(std::ffi::OsStr::from_bytes(rel)))
    }
    #[cfg(not(unix))]
    {
        let rel = std::str::from_utf8(rel).ok()?;
        Some(root.join(rel))
    }
}

/// Estimated size of one worktree path: `None` when absent (a
/// deletion) or unmeasurable. The build enforces the exact budget on
/// the bytes it really hashes.
fn estimate_bytes(root: &Path, rel: &[u8]) -> Option<u64> {
    let path = join_rel(root, rel)?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if meta.is_file() || meta.file_type().is_symlink() {
        Some(meta.len())
    } else if meta.is_dir() {
        walk_bytes(&path)
    } else {
        Some(0)
    }
}

fn walk_bytes(dir: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        if next.file_name().is_some_and(|name| name == ".git") {
            continue;
        }
        let entries = std::fs::read_dir(&next).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            seen += 1;
            if seen > CARRY_MAX_FILES {
                return None;
            }
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() || kind.is_symlink() {
                total += entry.metadata().ok()?.len();
                if total > CARRY_MAX_BYTES {
                    return None;
                }
            }
        }
    }
    Some(total)
}

/// Run every step the pending marker does not yet show as done:
/// build, set the branch, move, record. Each phase skips when its
/// result already stands, so a re-run never does work twice.
fn execute(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    found: &Pending,
    validated: &Validated,
    mut version: u64,
) -> Result<(), WeftonError> {
    let mut found = found.clone();
    if found.kind == "none" {
        let version = move_task(plan, tasks, actor, &found, false, version)?;
        die_after("move");
        write_final(plan, final_none_from_pending(plan, &found), version)?;
        print_pending_word(plan, &found)?;
        die_after("record");
        return Ok(());
    }
    if found.kind == "skipped" {
        let summary = inspect_old_work(plan, &found.from);
        let version = move_task(plan, tasks, actor, &found, false, version)?;
        die_after("move");
        write_final(plan, final_skipped(plan, &found.from, &summary), version)?;
        print_skipped(&found.from, &summary);
        die_after("record");
        return Ok(());
    }
    if found.step == "valid" {
        // A turn that started between validation and the marker, or
        // during the build, would tear the read: check again now and
        // after the build, and abort loudly instead of carrying torn
        // work. The abort restores the record; a re-run finishes.
        recheck_idle(plan, &found, version)?;
        let built = build_carried(plan, validated)?;
        recheck_idle(plan, &found, version)?;
        found.carried = Some(built.sha);
        found.unfinished = built.unfinished;
        found.skipped = built.skipped;
        found.step = "built".to_string();
        version = write_pending(plan, &found, version)?;
        die_after("build");
    }
    if found.step == "built" {
        set_branch(plan, &found)?;
        die_after("checkout");
        found.step = "branch".to_string();
        version = write_pending(plan, &found, version)?;
        die_after("branch");
    }
    version = move_task(plan, tasks, actor, &found, true, version)?;
    die_after("move");
    version = restore_base(plan, &found, version)?;
    die_after("base");
    write_final(plan, final_carried(plan, &found)?, version)?;
    print_carried(plan, &found)?;
    die_after("record");
    Ok(())
}

struct Built {
    sha: String,
    unfinished: Option<String>,
    skipped: usize,
}

/// Build the carried commit's objects in the new seat's store: the old
/// head's objects, plus one unfinished commit on top when there is
/// uncommitted work. No ref moves here; the branch move is its own
/// step. A re-run whose commit already stands rebuilds the same tree
/// and reuses it by content.
fn build_carried(plan: &CarryPlan, validated: &Validated) -> Result<Built, WeftonError> {
    let ctx = Folders::new(plan)?;
    let dest = Path::new(&validated.new_folder);
    let from = Path::new(&validated.old_folder);
    let dest_whose = ctx.whose(dest);
    let head = validated.work.head.clone().ok_or_else(|| {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot carry the old seat's work: {} names no commit now; run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶舊席位的工作：{} 目前沒有提交；請重跑同一移交，或加 --without-work 不攜帶工作繼續",
                validated.old_folder, validated.old_folder,
            ),
            &validated.old_folder,
        )
    })?;
    fetch_objects(
        dest,
        &dest_whose,
        &validated.old_folder,
        &head,
        &validated.new_folder,
    )?;
    if !validated.work.uncommitted() {
        return Ok(Built {
            sha: head,
            unfinished: None,
            skipped: 0,
        });
    }
    let (sha, skipped) = build_unfinished(
        &ctx,
        dest,
        from,
        &validated.work,
        &found_from(plan)?,
        &validated.old_folder,
        &validated.new_folder,
        &head,
    )?;
    Ok(Built {
        sha: sha.clone(),
        unfinished: Some(sha),
        skipped,
    })
}

/// The pending marker's old seat, re-read for the build. No marker
/// any more means another run took the row while this one stood or
/// built (a same-seat run finished it, a rival replaced it, an abort
/// restored it): clash, so the route re-reads and either confirms the
/// finished hand-over, resumes, or refuses naming the rival.
fn found_from(plan: &CarryPlan) -> Result<String, WeftonError> {
    let task = plan
        .store
        .get("tasks", plan.task_id)?
        .ok_or_else(|| not_found("task not found"))?;
    read_pending(&task)
        .map(|found| found.from.clone())
        .ok_or_else(clash)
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

/// Own-commit candidates listed per hand-over, at most.
const OWN_COMMITS_MAX: usize = 1000;
/// Own commits named one by one in a refusal, at most.
const OWN_COMMITS_SHOWN: usize = 5;

/// Refuse when the new seat holds work of its OWN: commits
/// reachable from neither the project's CONFIGURED main, nor the
/// task's recorded base, nor the carried commit. What counts as
/// "main" comes from ONE place — the resolver in
/// `project_main.rs` that task creation uses — never from the HEAD
/// of the project folder. A seat that merely stands on a newer main
/// holds none: its branch and folder are set to the carried commit
/// all the same, with a word saying so. A main that cannot be
/// resolved refuses with the cause, never a guess; own commits are
/// never orphaned.
fn check_no_own_work(
    plan: &CarryPlan,
    ctx: &Folders,
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    carried: &str,
    new_folder: &str,
) -> Result<(), WeftonError> {
    // The head is the carried commit's ancestor, so every
    // commit the seat holds is carried work — nothing of its own —
    // and main need not be resolved, not even to refuse an
    // unresolvable one.
    if is_ancestor(dest, whose, head, carried) {
        return Ok(());
    }
    let main = match configured_main(plan) {
        Ok(main) => main,
        Err(cause) => return Err(main_unresolvable(new_folder, &cause)),
    };
    // Only objects move here, never a ref: the seat's own branch
    // is untouched until the checkout below.
    if !fetch_main_objects(dest, whose, ctx, &main.oid) {
        return Err(main_unreadable(new_folder, &main));
    }
    let mut covered: Vec<&str> = vec![main.oid.as_str()];
    let base = task_recorded_base(plan);
    if let Some(base) = base.as_deref()
        && fetch_main_objects(dest, whose, ctx, base)
    {
        covered.push(base);
    }
    let (own, capped) = commits_outside(dest, whose, head, carried, &covered);
    if own.is_empty() && !capped {
        if is_ancestor(dest, whose, head, &main.oid) {
            wefton_foundation::eprintln_clean!(
                "the new seat stands on a newer main ({}); its branch is set to the carried work, and the task's base stays where the work started / 新席位站在較新的主線上（{}）；其分支設為攜帶工作，任務基底留在工作起點",
                short_sha(&main.oid),
                short_sha(&main.oid),
            );
        } else {
            wefton_foundation::eprintln_clean!(
                "the new seat stands on the task's recorded base; its branch is set to the carried work, and the task's base stays where the work started / 新席位站在任務的記錄基底上；其分支設為攜帶工作，任務基底留在工作起點",
            );
        }
        return Ok(());
    }
    Err(own_work_refusal(
        dest,
        whose,
        new_folder,
        head,
        &own,
        capped,
        Some(&main.oid),
    ))
}

fn is_ancestor(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    carried: &str,
) -> bool {
    git_out(
        dest,
        &[
            "merge-base".to_string(),
            "--is-ancestor".to_string(),
            head.to_string(),
            carried.to_string(),
        ],
        None,
        whose,
    )
    .is_some_and(|output| output.exit_code == 0)
}

/// The project's main line: the CONFIGURED main branch through
/// the one resolver (`project_main`, the one task creation uses),
/// never the HEAD of the project folder. Fails with the cause when
/// the project names no repository or the branch is missing.
fn configured_main(
    plan: &CarryPlan,
) -> Result<wefton_feature_ports::main_ref::ResolvedMain, WeftonError> {
    let row = plan
        .root_store
        .get("projects", plan.project)?
        .ok_or_else(|| not_found("project not found"))?;
    let repo = match row.fields.get("repo") {
        Some(JsonValue::String(repo)) if !repo.trim().is_empty() => PathBuf::from(repo),
        _ => {
            return Err(refused(
                "handover_carry_target",
                "the project names no repository / 專案未指定儲存庫".to_string(),
                "",
            ));
        }
    };
    crate::project_main::resolve_in_repo(&row, &repo)
}

/// The task's recorded base: commits reachable from it are the
/// task's own history, never the new seat's own work. Missing or
/// unreadable means no exclusion (the guard fails closed).
fn task_recorded_base(plan: &CarryPlan) -> Option<String> {
    let task = plan.store.get("tasks", plan.task_id).ok()??;
    text_field(&task, "assignedBase").filter(|base| is_commit_id(base))
}

/// The refusal when the project's main cannot be resolved: the
/// cause, never a guess about the seat's commits.
fn main_unresolvable(new_folder: &str, cause: &WeftonError) -> WeftonError {
    let cause = cause
        .message
        .lines()
        .next()
        .unwrap_or("unknown")
        .to_string();
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot set the new seat's branch in {new_folder}: the project's main cannot be resolved, so its own commits cannot be told from the main line ({cause}) — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法設定新席位在 {new_folder} 的分支：專案主線無法解析，無法分辨其自有提交（{cause}）——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
        ),
        new_folder,
    )
}

/// The refusal when the resolved main's objects cannot be read
/// into the new seat's folder: unclassifiable, never a guess.
fn main_unreadable(
    new_folder: &str,
    main: &wefton_feature_ports::main_ref::ResolvedMain,
) -> WeftonError {
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot set the new seat's branch in {new_folder}: the project's main ({} {}) cannot be read there, so its own commits cannot be told from the main line — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法設定新席位在 {new_folder} 的分支：專案主線（{} {}）無法在該處讀取，無法分辨其自有提交——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
            main.branch,
            short_sha(&main.oid),
            main.branch,
            short_sha(&main.oid),
        ),
        new_folder,
    )
}

/// Fetch the main head's objects into the new seat's store, so the
/// own-work list below can tell mainline commits from the seat's own.
/// Objects only, like the old work's fetch; never a ref.
fn fetch_main_objects(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    ctx: &Folders,
    main: &str,
) -> bool {
    let Some(repo) = ctx.repo.to_str() else {
        return false;
    };
    if repo.is_empty() {
        return false;
    }
    let argv: Vec<String> = ["fetch", "--quiet", "--no-tags", repo, main]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    match git_out(dest, &argv, None, whose) {
        Some(output) if output.exit_code == 0 => {}
        _ => return false,
    }
    git_run(
        dest,
        &["cat-file", "-e", &format!("{main}^{{commit}}")],
        whose,
    )
    .is_some()
}

/// Commits the seat's head holds outside the carried work and
/// outside every covered line (the configured main, the task's
/// recorded base). Capped; `true` means there may be more.
fn commits_outside(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    carried: &str,
    covered: &[&str],
) -> (Vec<String>, bool) {
    let mut args = vec![
        "rev-list".to_string(),
        format!("--max-count={}", OWN_COMMITS_MAX + 1),
        head.to_string(),
        "--not".to_string(),
        carried.to_string(),
    ];
    for line in covered {
        args.push((*line).to_string());
    }
    args.push("--".to_string());
    let Some(output) = git_out(dest, &args, None, whose).filter(|o| o.exit_code == 0) else {
        return (vec![head.to_string()], true);
    };
    let mut outside: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| is_commit_id(line))
        .map(str::to_string)
        .collect();
    let capped = outside.len() > OWN_COMMITS_MAX;
    outside.truncate(OWN_COMMITS_MAX);
    (outside, capped)
}

/// The refusal for a seat with work of its own: what it is (up to five
/// commits, then the number) and the way back — keep the commits
/// aside, move the branch back to the main line, re-run.
fn own_work_refusal(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    new_folder: &str,
    head: &str,
    own: &[String],
    capped: bool,
    main: Option<&str>,
) -> WeftonError {
    let mut names: Vec<String> = Vec::new();
    for sha in own.iter().take(OWN_COMMITS_SHOWN) {
        let subject = git_text(dest, &["log", "-1", "--format=%s", sha], whose)
            .map(|subject| subject.split_whitespace().collect::<Vec<_>>().join(" "))
            .map(|subject| subject.chars().take(60).collect::<String>())
            .filter(|subject| !subject.trim().is_empty());
        match subject {
            Some(subject) => names.push(format!("{} {subject}", short_sha(sha))),
            None => names.push(short_sha(sha).to_string()),
        }
    }
    let mut what = names.join(", ");
    let more = own.len().saturating_sub(names.len());
    if capped {
        what.push_str(&format!(
            " and more (over {OWN_COMMITS_MAX} outside the carried work)"
        ));
    } else if more > 0 {
        what.push_str(&format!(" and {more} more"));
    }
    if what.trim().is_empty() {
        what = short_sha(head).to_string();
    }
    let command_folder = wefton_foundation::next_command::quote(new_folder);
    let (back_en, back_zh) = match main {
        Some(main) if !wefton_foundation::next_command::ends_in_line_break(new_folder) => (
            format!(
                "keep the commits with `git -C {command_folder} branch kept-work`; after it succeeds, return to main with `git -C {command_folder} checkout --detach --no-overwrite-ignore {}` and run the same hand-over again; if kept-work exists, choose another branch name",
                main
            ),
            format!(
                "請以 `git -C {command_folder} branch kept-work` 留存它們；成功後以 `git -C {command_folder} checkout --detach --no-overwrite-ignore {}` 回到主線並重跑同一移交；若 kept-work 已存在，請換一個分支名稱",
                main
            ),
        ),
        _ => (
            "keep the commits and all files safe, return to the project's main and run the same hand-over again".to_string(),
            "請保留提交和所有檔案，回到專案主線後重跑同一移交".to_string(),
        ),
    };
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot set the new seat's branch in {new_folder}: its own commits would be orphaned ({what}) — {back_en}, or add --without-work to proceed without the work / 移交無法設定新席位在 {new_folder} 的分支：其自有提交將成孤兒（{what}）——{back_zh}，或加 --without-work 不攜帶工作繼續",
        ),
        new_folder,
    )
}

/// The branch stands at the carried commit with a clean tracked
/// tree. Anything else fails loudly; the caller restores.
fn verify_clean_at(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    carried: &str,
    new_folder: &str,
) -> Result<(), WeftonError> {
    let head = git_text(dest, &["rev-parse", "--verify", "HEAD^{commit}"], whose)
        .filter(|head| is_commit_id(head));
    if head.as_deref() != Some(carried) {
        return Err(target_unreadable(new_folder));
    }
    let (status, _) = git_output_capped(
        dest,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=no",
        ],
        whose,
        8192,
    )
    .ok_or_else(|| target_unreadable(new_folder))?;
    if parse_status_z(&status)
        .iter()
        .any(|entry| !matches!(entry.code, [b'?', b'?'] | [b'!', b'!']))
    {
        return Err(target_unreadable(new_folder));
    }
    Ok(())
}

/// No untracked file of the new seat may stand where the carried tree
/// puts a file: those refuse by name before the checkout. An
/// untracked file that collides with nothing stays where it is and
/// the hand-over goes on; the answer says so in one line (names of
/// at most five, then the count).
fn check_collisions(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    carried: &str,
    new_folder: &str,
) -> Result<(), WeftonError> {
    let (status, cut) = git_output_capped(
        dest,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
        whose,
        NEW_UNTRACKED_MAX * 300 + 1024,
    )
    .ok_or_else(|| target_unreadable(new_folder))?;
    if cut {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot carry into {new_folder}: too many files to verify collisions — clean it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：檔案過多無法核實衝突——清理後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            new_folder,
        ));
    }
    let entries = parse_status_z(&status);
    let untracked = entries.iter().filter(|entry| entry.code == *b"??").count();
    if untracked > NEW_UNTRACKED_MAX {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot carry into {new_folder}: too many files to verify collisions — clean it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：檔案過多無法核實衝突——清理後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            new_folder,
        ));
    }
    let mut clashing: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut kept_total: usize = 0;
    for entry in &entries {
        if entry.code != *b"??" {
            continue;
        }
        let Ok(name) = String::from_utf8(entry.path.clone()) else {
            return Err(refused(
                "handover_carry_target",
                format!(
                    "hand-over cannot carry into {new_folder}: an untracked file's name cannot be verified — clean it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：某未追蹤檔名無法核實——清理後重跑同一移交，或加 --without-work 不攜帶工作繼續"
                ),
                new_folder,
            ));
        };
        if git_run(
            dest,
            &["cat-file", "-e", &format!("{carried}:{name}")],
            whose,
        )
        .is_some()
        {
            if clashing.len() < 5 {
                clashing.push(name);
            }
            continue;
        }
        kept_total += 1;
        if kept.len() < 5 {
            kept.push(name);
        }
    }
    if clashing.is_empty() {
        if kept_total > 0 {
            say_kept_untracked(kept_total, &kept);
        }
        return Ok(());
    }
    Err(refused(
        "handover_carry_target",
        format!(
            "hand-over cannot carry into {new_folder}: its untracked files would be overwritten ({}) — move them aside and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶進 {new_folder}：其未追蹤檔案將被覆蓋（{}）——請先移開它們後重跑同一移交，或加 --without-work 不攜帶工作繼續",
            clashing.join(", "),
            clashing.join(", "),
        ),
        new_folder,
    ))
}

/// The one line for untracked files that collide with nothing:
/// names of at most five, then the count.
fn say_kept_untracked(total: usize, kept: &[String]) {
    let mut names = kept.join(", ");
    let more = total.saturating_sub(kept.len());
    if more > 0 {
        names.push_str(&format!(" and {more} more"));
    }
    let files_en = if total == 1 { "file" } else { "files" };
    wefton_foundation::eprintln_clean!(
        "the new seat's {total} untracked {files_en} collide with nothing and stay as they are: {names} / 新席位的 {total} 個未追蹤檔案未衝突，原處保留：{names}"
    );
}

/// One tree entry: a blob (file, executable, symlink) or a submodule
/// pointer carried as-is.
struct TreeEntry {
    mode: String,
    kind: String,
    sha: String,
}

/// Build the unfinished commit: the old HEAD's tree overlaid with the
/// worktree's truth, committed on the old head. Reads the old folder
/// as plain bytes (never its index); writes only the new seat's
/// object store. Paths stay bytes end to end.
#[allow(clippy::too_many_arguments)]
fn build_unfinished(
    ctx: &Folders,
    dest: &Path,
    from: &Path,
    work: &OldWork,
    old: &str,
    old_folder: &str,
    new_folder: &str,
    head: &str,
) -> Result<(String, usize), WeftonError> {
    let dest_whose = ctx.whose(dest);
    let from_whose = ctx.whose(from);
    let subject = format!("{UNFINISHED_SUBJECT_PREFIX}{old}");
    let mut overlay = read_base_tree(from, &from_whose, head, old, old_folder)?;
    let mut budget = CARRY_MAX_BYTES;
    let mut skipped = 0usize;
    for change in &work.tracked {
        if let Some(prev) = &change.renamed_from {
            overlay.remove(prev);
        }
        // A tracked file replaced by a directory is a deletion of the
        // file; its children are added from the untracked entries below.
        // Only an existing gitlink can represent a directory itself.
        if overlay
            .get(&change.path)
            .is_none_or(|entry| entry.mode != "160000")
            && join_rel(from, &change.path)
                .and_then(|path| std::fs::symlink_metadata(path).ok())
                .is_some_and(|metadata| metadata.file_type().is_dir())
        {
            overlay.remove(&change.path);
            continue;
        }
        match hash_worktree_file(
            from,
            dest,
            &dest_whose,
            &from_whose,
            &change.path,
            &mut budget,
            old,
            old_folder,
            new_folder,
        )? {
            Hashed::Entry(mode, kind, sha) => {
                overlay.insert(change.path.clone(), TreeEntry { mode, kind, sha });
            }
            // Absent is a deletion.
            Hashed::Absent => {
                overlay.remove(&change.path);
            }
            Hashed::Skipped => skipped += 1,
        }
    }
    for path in &work.untracked {
        match hash_worktree_file(
            from,
            dest,
            &dest_whose,
            &from_whose,
            path,
            &mut budget,
            old,
            old_folder,
            new_folder,
        )? {
            Hashed::Entry(mode, kind, sha) => {
                overlay.insert(path.clone(), TreeEntry { mode, kind, sha });
            }
            Hashed::Absent => {
                return Err(refused(
                    "handover_carry_unreadable",
                    format!(
                        "hand-over cannot carry: {} vanished from {old_folder} mid-carry; run the same hand-over again / 移交無法攜帶：{} 在攜帶途中從 {old_folder} 消失；請重跑同一移交",
                        truncate_lossy(path, 120),
                        truncate_lossy(path, 120),
                    ),
                    old_folder,
                ));
            }
            Hashed::Skipped => skipped += 1,
        }
    }
    let tree = write_tree(dest, &dest_whose, &overlay, new_folder)?;
    let mut body = format!(
        "Carried by task hand-over from {old} ({old_folder}). Unproven: inspect before building on it."
    );
    let mut names: Vec<&[u8]> = work
        .tracked
        .iter()
        .map(|change| change.path.as_slice())
        .chain(work.untracked.iter().map(Vec::as_slice))
        .collect();
    names.sort_unstable();
    if !names.is_empty() {
        let shown: Vec<String> = names
            .iter()
            .take(12)
            .map(|name| truncate_lossy(name, 80))
            .collect();
        body.push_str(&format!("\nFiles ({}): {}", names.len(), shown.join(", ")));
        if names.len() > 12 {
            body.push_str(&format!(" and {} more", names.len() - 12));
        }
        body.push('.');
    }
    let mut args = commit_identity(&dest_whose, old);
    args.push("commit-tree".to_string());
    args.push(tree);
    args.push("-p".to_string());
    args.push(head.to_string());
    args.push("-m".to_string());
    args.push(subject);
    args.push("-m".to_string());
    args.push(body);
    let sha = git_run_owned(dest, &args, &dest_whose)
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|sha| is_commit_id(sha))
        .ok_or_else(|| target_unreadable(new_folder))?;
    Ok((sha, skipped))
}

/// Fetch one commit's objects without setting a ref (FETCH_HEAD only),
/// then prove they arrived.
fn fetch_objects(
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    old_folder: &str,
    sha: &str,
    new_folder: &str,
) -> Result<(), WeftonError> {
    let argv: Vec<String> = ["fetch", "--quiet", "--no-tags", old_folder, sha]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    match git_out(dest, &argv, None, dest_whose) {
        Some(output) if output.exit_code == 0 => {}
        output => {
            let said = output
                .as_ref()
                .map(git_said)
                .unwrap_or_else(|| "git could not start".to_string());
            return Err(refused(
                "handover_carry_unreadable",
                format!(
                    "hand-over cannot fetch the old seat's work from {old_folder} ({said}); run the same hand-over again, or add --without-work to proceed without the work / 移交無法從 {old_folder} 取回舊席位的工作（{said}）；請重跑同一移交，或加 --without-work 不攜帶工作繼續"
                ),
                old_folder,
            ));
        }
    }
    if git_run(
        dest,
        &["cat-file", "-e", &format!("{sha}^{{commit}}")],
        dest_whose,
    )
    .is_none()
    {
        return Err(refused(
            "handover_carry_target",
            format!(
                "hand-over cannot verify the old seat's work in {new_folder} — fix it there, then run the same hand-over again, or add --without-work to proceed without the work / 移交無法在 {new_folder} 驗證舊席位的工作——請在該處修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            new_folder,
        ));
    }
    Ok(())
}

/// The old HEAD's tree, read-only: path bytes to entry. Bounded;
/// anything unparseable or unsafe refuses loudly, never silently
/// dropped.
fn read_base_tree(
    from: &Path,
    from_whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    old: &str,
    old_folder: &str,
) -> Result<BTreeMap<Vec<u8>, TreeEntry>, WeftonError> {
    let unreadable = || {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot read the old seat {old}'s tree in {old_folder}; it is left as it was — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取舊席位 {old} 在 {old_folder} 的樹；原處未動——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
            ),
            old_folder,
        )
    };
    let (out, cut) = git_output_capped(
        from,
        &["ls-tree", "-r", "-z", head, "--"],
        from_whose,
        CARRY_MAX_TREE * 160 + 1024,
    )
    .ok_or_else(unreadable)?;
    if cut {
        return Err(too_large(old, old_folder, "the old seat's tree"));
    }
    let mut base = BTreeMap::new();
    for part in out.split(|byte| *byte == 0) {
        if part.is_empty() {
            continue;
        }
        if base.len() >= CARRY_MAX_TREE {
            return Err(too_large(old, old_folder, "the old seat's tree"));
        }
        let tab = part.iter().position(|byte| *byte == b'\t');
        let Some(tab) = tab else {
            return Err(unreadable());
        };
        let (meta, path) = (&part[..tab], &part[tab + 1..]);
        let mut meta = meta.splitn(3, |byte| *byte == b' ');
        let (mode, kind, sha) = (
            meta.next().unwrap_or(b""),
            meta.next().unwrap_or(b""),
            meta.next().unwrap_or(b""),
        );
        let known = matches!(
            (mode, kind),
            (b"100644" | b"100755" | b"120000", b"blob") | (b"160000", b"commit")
        );
        if !known || sha.len() != 40 || !sha.iter().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(unreadable());
        }
        if !safe_rel(path) {
            return Err(unreadable());
        }
        base.insert(
            path.to_vec(),
            TreeEntry {
                mode: String::from_utf8_lossy(mode).into_owned(),
                kind: String::from_utf8_lossy(kind).into_owned(),
                sha: String::from_utf8_lossy(sha).into_owned(),
            },
        );
    }
    Ok(base)
}

enum Hashed {
    Entry(String, String, String),
    Absent,
    Skipped,
}

/// Hash one worktree path's truth into the new seat's object store:
/// files by bytes with the worktree's executable bit, symlinks by
/// target, submodules at their worktree HEAD. Only a missing file
/// means deletion; any other failure refuses loudly. The file is
/// checked and read through the same open handle.
#[allow(clippy::too_many_arguments)]
fn hash_worktree_file(
    from: &Path,
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    from_whose: &wefton_foundation::git_repo::GitRepo,
    rel: &[u8],
    budget: &mut u64,
    old: &str,
    old_folder: &str,
    new_folder: &str,
) -> Result<Hashed, WeftonError> {
    let shown = truncate_lossy(rel, 120);
    let unreadable = |why: &str| {
        refused(
            "handover_carry_unreadable",
            format!(
                "hand-over cannot carry {shown} in {old_folder} ({why}); run the same hand-over again / 移交無法攜帶 {old_folder} 的 {shown}（{why}）；請重跑同一移交"
            ),
            old_folder,
        )
    };
    let Some(path) = join_rel(from, rel) else {
        return Err(unreadable("its name cannot be spelled here"));
    };
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Hashed::Absent);
        }
        Err(error) => return Err(unreadable(&error.to_string())),
    };
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&path).map_err(|error| unreadable(&error.to_string()))?;
        #[cfg(unix)]
        let bytes = {
            use std::os::unix::ffi::OsStrExt;
            target.as_os_str().as_bytes().to_vec()
        };
        #[cfg(not(unix))]
        let bytes = target.to_string_lossy().into_owned().into_bytes();
        spend(budget, bytes.len() as u64, old, old_folder)?;
        let sha = hash_blob(dest, dest_whose, &bytes, new_folder)?;
        return Ok(Hashed::Entry("120000".to_string(), "blob".to_string(), sha));
    }
    if meta.is_dir() {
        // A submodule carried at its worktree HEAD: the gitlink as it
        // lies on disk. Anything else directory-shaped cannot sit in
        // a tree; the state note names it.
        let sub = git_text(
            &path,
            &["rev-parse", "--verify", "HEAD^{commit}"],
            from_whose,
        )
        .filter(|head| is_commit_id(head));
        return match sub {
            Some(sha) => Ok(Hashed::Entry(
                "160000".to_string(),
                "commit".to_string(),
                sha,
            )),
            None => Ok(Hashed::Skipped),
        };
    }
    if !meta.is_file() {
        // A fifo, socket, device: the unfinished tree cannot hold it;
        // the count says so.
        return Ok(Hashed::Skipped);
    }
    let mut file = std::fs::File::open(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return unreadable("it vanished mid-carry");
        }
        unreadable(&error.to_string())
    })?;
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    #[cfg(not(unix))]
    let executable = false;
    let before = file
        .metadata()
        .map_err(|error| unreadable(&error.to_string()))?;
    let mut bytes = Vec::new();
    {
        use std::io::Read;
        (&mut file)
            .take(CARRY_MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| unreadable(&error.to_string()))?;
    }
    // The same handle, before and after: a file that changed
    // mid-carry refuses loudly instead of carrying torn bytes.
    let after = file
        .metadata()
        .map_err(|error| unreadable(&error.to_string()))?;
    let changed = before.len() != after.len()
        || before.file_type() != after.file_type()
        || (before.modified().is_ok()
            && after.modified().is_ok()
            && before.modified().ok() != after.modified().ok());
    if changed {
        return Err(unreadable("it changed mid-carry"));
    }
    spend(budget, bytes.len() as u64, old, old_folder)?;
    let sha = hash_blob(dest, dest_whose, &bytes, new_folder)?;
    Ok(Hashed::Entry(
        if executable {
            "100755".to_string()
        } else {
            "100644".to_string()
        },
        "blob".to_string(),
        sha,
    ))
}

fn spend(budget: &mut u64, len: u64, old: &str, old_folder: &str) -> Result<(), WeftonError> {
    if len > *budget {
        return Err(too_large(old, old_folder, "the uncommitted files"));
    }
    *budget -= len;
    Ok(())
}

fn hash_blob(
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    bytes: &[u8],
    new_folder: &str,
) -> Result<String, WeftonError> {
    git_stdin_output(dest, &["hash-object", "-w", "--stdin"], dest_whose, bytes)
        .filter(|output| output.exit_code == 0)
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|sha| is_commit_id(sha))
        .ok_or_else(|| target_unreadable(new_folder))
}

/// Write the overlaid files as git trees, bottom-up: each level goes
/// through `mktree -z` once, deepest first. Deterministic byte order,
/// so a re-run builds the identical tree.
fn write_tree(
    dest: &Path,
    dest_whose: &wefton_foundation::git_repo::GitRepo,
    files: &BTreeMap<Vec<u8>, TreeEntry>,
    new_folder: &str,
) -> Result<String, WeftonError> {
    let mut dirs: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
    dirs.insert(Vec::new());
    for path in files.keys() {
        let mut dir = parent_of(path);
        while !dir.is_empty() {
            dirs.insert(dir.to_vec());
            dir = parent_of(dir);
        }
    }
    let mut ordered: Vec<&[u8]> = dirs.iter().map(Vec::as_slice).collect();
    ordered.sort_by(|a, b| dir_depth(b).cmp(&dir_depth(a)).then(a.cmp(b)));
    let mut computed: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    for dir in ordered {
        let mut children: Vec<(Vec<u8>, bool, String, String, String)> = Vec::new();
        for (path, entry) in files {
            if parent_of(path) != dir {
                continue;
            }
            let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
            children.push((
                name.to_vec(),
                false,
                entry.mode.clone(),
                entry.kind.clone(),
                entry.sha.clone(),
            ));
        }
        for sub in dirs
            .iter()
            .filter(|sub| parent_of(sub) == dir && !sub.is_empty())
        {
            let Some(sha) = computed.get(sub) else {
                continue;
            };
            let name = sub.rsplit(|byte| *byte == b'/').next().unwrap_or(sub);
            children.push((
                name.to_vec(),
                true,
                "040000".to_string(),
                "tree".to_string(),
                sha.clone(),
            ));
        }
        if children.is_empty() && !dir.is_empty() {
            continue;
        }
        children.sort_by_key(|child| tree_order_key(&child.0, child.1));
        let mut input = Vec::new();
        for (name, _, mode, kind, sha) in &children {
            input.extend_from_slice(mode.as_bytes());
            input.push(b' ');
            input.extend_from_slice(kind.as_bytes());
            input.push(b' ');
            input.extend_from_slice(sha.as_bytes());
            input.push(b'\t');
            input.extend_from_slice(name);
            input.push(0);
        }
        let sha = git_stdin_output(dest, &["mktree", "-z"], dest_whose, &input)
            .filter(|output| output.exit_code == 0)
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|sha| is_commit_id(sha))
            .ok_or_else(|| target_unreadable(new_folder))?;
        computed.insert(dir.to_vec(), sha);
    }
    computed
        .remove(&Vec::new())
        .ok_or_else(|| target_unreadable(new_folder))
}

fn parent_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(at) => &path[..at],
        None => b"",
    }
}

/// How deep a tree level sits: the root is 0, `sub` is 1. Levels build
/// deepest first, so every subtree exists before its parent names it.
fn dir_depth(dir: &[u8]) -> usize {
    if dir.is_empty() {
        0
    } else {
        dir.split(|byte| *byte == b'/').count()
    }
}

/// Git's tree order within one level: names byte-wise, a directory
/// comparing as its name with a trailing slash.
fn tree_order_key(name: &[u8], is_tree: bool) -> Vec<u8> {
    let mut key = name.to_vec();
    if is_tree {
        key.push(b'/');
    }
    key
}

/// The old seat must still be idle: a turn that started mid-carry
/// aborts it loudly, restoring the record, instead of carrying torn
/// work. A re-run finishes once the turn ends.
fn recheck_idle(plan: &CarryPlan, found: &Pending, version: u64) -> Result<(), WeftonError> {
    if seat_occupied(plan.store, plan.project, plan.task_id, &found.from) {
        restore_prev_record(plan, found, version);
        return Err(refused(
            "handover_owner_busy",
            format!(
                "The old seat {} started working mid-carry. Stop that turn, then run the same hand-over again. / 舊席位 {} 在攜帶途中開始工作；請先停止該回合，再重跑同一移交。",
                found.from, found.from,
            ),
            "",
        ));
    }
    Ok(())
}

/// Change the assignee. The move carries this run's marker: only
/// when the row still stands where this run wrote or read it does the
/// assignee change. Otherwise another hand-over took the row first —
/// stop (the route re-reads and either resumes or refuses naming the
/// rival), never move over it. A refused move restores what this
/// hand-over changed (the new seat's branch, the carry record) and
/// returns the move's own error, so a refusal leaves no trace. Returns
/// the row version after the move, for the chained record writes.
fn move_task(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    found: &Pending,
    branch_set: bool,
    version: u64,
) -> Result<u64, WeftonError> {
    // No read of our own here: the version this run stood on travels
    // into the move, which compares it under its own lock. A read here
    // could not fence the move — a rival can slip in between — and a
    // read after the move could adopt the rival's version.
    between_guard_and_lock();
    match wefton_messages::task_lifecycle::handover_task(
        tasks,
        plan.task_id,
        actor,
        plan.seat,
        Some(version),
    ) {
        Ok(moved) => Ok(moved.version),
        // A clash is another writer taking the row first — the route
        // re-reads and either resumes or refuses. Nothing of ours is
        // restored: the branch may already be the winner's (a
        // same-seat rival finishing this same hand-over), and the
        // record is the rival's to keep.
        Err(error) if is_clash(&error) => Err(error),
        Err(error) => {
            if branch_set {
                restore_branch_quiet(plan, found);
            }
            restore_prev_record(plan, found, version);
            Err(error)
        }
    }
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

/// A hand-over with no marker in flight (the task already stands with
/// this seat): the move still carries the version this run read, and
/// the lifecycle compares it under its own lock. When the row moved
/// on, another writer took it first — stop so the route re-reads,
/// never move over it.
fn move_nocarry(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    version: u64,
) -> Result<(), WeftonError> {
    wefton_messages::task_lifecycle::handover_task(
        tasks,
        plan.task_id,
        actor,
        plan.seat,
        Some(version),
    )?;
    Ok(())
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

/// Best-effort restore that never fails the caller: the failure is
/// said loudly instead.
fn restore_branch_quiet(plan: &CarryPlan, found: &Pending) {
    if let Err(error) = restore_branch(plan, found) {
        wefton_foundation::eprintln_clean!("{}", error.message);
    }
}

/// The branch already stands (a re-run or a seating): verify it, or
/// repair the checkout when the commit is still there.
fn ensure_branch(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    set_branch(plan, found)
}

/// The move pins the task's base at the live head — the carried
/// commit. Put it back at the task's OLD base, so the review and the
/// promotion compare against where the work started: only the work of
/// the task, never another mainline merge backwards. Only touches the
/// base the move itself just set, and only when the row still stands
/// where this run read it: a rival's base is never rewritten.
/// Returns the row version after the write, for the chained record
/// writes.
fn restore_base(plan: &CarryPlan, found: &Pending, version: u64) -> Result<u64, WeftonError> {
    let Some(carried) = found.carried.clone() else {
        return Ok(version);
    };
    // The old base wins when it is usable (a commit, an ancestor of
    // the carried work); else the seat's previous stand when it is;
    // else the move's own value stays (the carried commit itself).
    let want = pick_base(plan, found, &carried);
    let committed = match plan
        .store
        .update("tasks", plan.task_id, Some(version), &mut |row| {
            let is_ours = matches!(row.fields.get("assignedBase"), Some(JsonValue::String(base)) if base == &carried);
            if !is_ours {
                return Ok(None);
            }
            if let Some(want) = &want {
                row.fields.insert(
                    "assignedBase".to_string(),
                    JsonValue::String(want.clone()),
                );
            }
            Ok(Some(row.clone()))
        }) {
        Ok(committed) => committed,
        Err(error) if error.code == ErrorCode::Conflict => return Err(clash()),
        Err(_) => return Err(record_failure()),
    };
    Ok(committed.value.version)
}

/// Which base the task keeps after the move: the old one when it is a
/// commit in the carried work's history, else the new seat's previous
/// stand when it is, else none (the move's carried commit stays).
fn pick_base(plan: &CarryPlan, found: &Pending, carried: &str) -> Option<String> {
    let ctx = Folders::new(plan).ok()?;
    let dest = Path::new(&found.new_folder);
    let whose = ctx.whose(dest);
    let ancestor = |base: &str| {
        git_out(
            dest,
            &[
                "merge-base".to_string(),
                "--is-ancestor".to_string(),
                base.to_string(),
                carried.to_string(),
            ],
            None,
            &whose,
        )
        .is_some_and(|output| output.exit_code == 0)
    };
    if let Some(prev_base) = found.prev_base.as_deref().filter(|base| is_commit_id(base))
        && (prev_base == carried || ancestor(prev_base))
    {
        return Some(prev_base.to_string());
    }
    if let Some(prev_head) = found.prev_head.as_deref()
        && (prev_head == carried || ancestor(prev_head))
    {
        return Some(prev_head.to_string());
    }
    None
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

/// Whether the task's carry record already stands finished for this
/// hand-over (a rival run wrote it first).
fn final_is_ours(plan: &CarryPlan, found: &Pending) -> bool {
    let Ok(Some(task)) = plan.store.get("tasks", plan.task_id) else {
        return false;
    };
    let Some(JsonValue::Object(carried)) = task.fields.get(CARRIED_FIELD) else {
        return false;
    };
    let state =
        matches!(carried.get("state"), Some(JsonValue::String(state)) if state == "carried");
    let to = matches!(carried.get("to"), Some(JsonValue::String(to)) if to == plan.seat);
    let from = matches!(carried.get("from"), Some(JsonValue::String(from)) if from == &found.from);
    state && to && from
}

fn record_failure() -> WeftonError {
    refused(
        "handover_carry_record",
        "hand-over cannot write the carry record — run the same hand-over again / 移交無法寫入攜帶記錄——請重跑同一移交"
            .to_string(),
        "",
    )
}

/// A lost compare-and-set: another hand-over of this task took the
/// row first, and the route re-reads and either resumes the same
/// hand-over or refuses against the rival.
fn clash() -> WeftonError {
    refused(
        "handover_carry_clash",
        "another hand-over of this task took it first; routing again / 另一個此任務的移交已先寫入；重新安排"
            .to_string(),
        "",
    )
}

fn write_pending(plan: &CarryPlan, found: &Pending, version: u64) -> Result<u64, WeftonError> {
    write_record(plan, found.value(plan.seat), version)
}

fn write_final(plan: &CarryPlan, value: JsonValue, version: u64) -> Result<u64, WeftonError> {
    write_record(plan, value, version)
}

/// Write the carry record only when the row still stands where this
/// run read it. A lost compare-and-set is a clash: another hand-over
/// of this task took the row first, and the route re-reads and either
/// resumes the same hand-over or refuses against the rival. Returns
/// the row version after the write.
fn write_record(plan: &CarryPlan, value: JsonValue, version: u64) -> Result<u64, WeftonError> {
    match plan
        .store
        .update("tasks", plan.task_id, Some(version), &mut |row| {
            row.fields.insert(CARRIED_FIELD.into(), value.clone());
            Ok(Some(row.clone()))
        }) {
        Ok(committed) => Ok(committed.value.version),
        Err(error) if error.code == ErrorCode::Conflict => Err(clash()),
        Err(_) => Err(record_failure()),
    }
}

/// Put back the record the marker replaced (or remove the marker when
/// there was none), so a refused move overwrites nothing. Only when
/// the row still stands at the version this run wrote or read,
/// holding THIS hand-over's marker. Another writer took the row
/// first: keep its write and say whose it is, never overwrite it.
fn restore_prev_record(plan: &CarryPlan, found: &Pending, version: u64) {
    let prev = found.prev.clone();
    match plan
        .store
        .update("tasks", plan.task_id, Some(version), &mut |row| {
            if !marker_is_ours(row, plan.seat, found) {
                return Ok(None);
            }
            match &prev {
                Some(value) => {
                    row.fields.insert(CARRIED_FIELD.into(), value.clone());
                }
                None => {
                    row.fields.remove(CARRIED_FIELD);
                }
            }
            Ok(Some(row.clone()))
        }) {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Conflict => name_current_holder(plan),
        Err(_) => {}
    }
}

/// Say whose write the row holds now, when a restore finds the row
/// moved on: the rival's hand-over by its ends and step, else another
/// writer's write. Our own marker (our move landed first) stays quiet.
fn name_current_holder(plan: &CarryPlan) {
    let holder = plan
        .store
        .get("tasks", plan.task_id)
        .ok()
        .flatten()
        .and_then(|task| read_pending(&task));
    match holder {
        Some(found) if found.to == plan.seat => {}
        Some(found) => {
            wefton_foundation::eprintln_clean!(
                "another hand-over of this task ({} to {}, step {}) took the row first; keeping its marker / 此任務另一個移交（{} 到 {}，步驟 {}）已先寫入；保留其標記",
                found.from,
                found.to,
                found.step,
                found.from,
                found.to,
                found.step,
            );
        }
        None => {
            wefton_foundation::eprintln_clean!(
                "another writer took this task's row first; keeping its write / 此任務已有其他寫入者先寫入；保留其寫入",
            );
        }
    }
}

/// Whether the row's carry record is still this hand-over's pending
/// marker (same ends and kind), rather than a rival's write.
fn marker_is_ours(
    row: &wefton_state_ports::store::StoredRecord,
    seat: &str,
    found: &Pending,
) -> bool {
    let Some(JsonValue::Object(carried)) = row.fields.get(CARRIED_FIELD) else {
        return false;
    };
    let text = |key: &str| match carried.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    matches!(text("state"), Some("pending"))
        && text("from") == Some(found.from.as_str())
        && text("to") == Some(seat)
        && text("kind") == Some(found.kind.as_str())
}

/// How many commits the new seat's branch gained: the carried
/// commit's history past its previous head. `None` when git cannot
/// say (the record still finishes; the word omits the number).
fn carried_count(plan: &CarryPlan, found: &Pending) -> Option<u64> {
    let carried = found.carried.as_deref()?;
    let ctx = Folders::new(plan).ok()?;
    let dest = Path::new(&found.new_folder);
    let whose = ctx.whose(dest);
    let range = match found.prev_head.as_deref() {
        Some(prev) if prev != carried => format!("{prev}..{carried}"),
        _ => carried.to_string(),
    };
    git_text(dest, &["rev-list", "--count", &range], &whose)?
        .parse::<u64>()
        .ok()
}

fn final_carried(plan: &CarryPlan, found: &Pending) -> Result<JsonValue, WeftonError> {
    let strings =
        |names: &[String]| JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect());
    let maybe = |sha: &Option<String>| match sha {
        Some(sha) => JsonValue::String(sha.clone()),
        None => JsonValue::Null,
    };
    Ok(JsonValue::Object(BTreeMap::from([
        (
            "state".to_string(),
            JsonValue::String("carried".to_string()),
        ),
        ("from".to_string(), JsonValue::String(found.from.clone())),
        ("to".to_string(), JsonValue::String(plan.seat.to_string())),
        (
            "oldFolder".to_string(),
            JsonValue::String(found.old_folder.clone()),
        ),
        (
            "newFolder".to_string(),
            JsonValue::String(found.new_folder.clone()),
        ),
        (
            "branch".to_string(),
            JsonValue::String(found.branch.clone()),
        ),
        ("carried".to_string(), maybe(&found.carried)),
        ("unfinished".to_string(), maybe(&found.unfinished)),
        ("prevHead".to_string(), maybe(&found.prev_head)),
        ("oldHead".to_string(), maybe(&found.old_head)),
        (
            "commits".to_string(),
            carried_count(plan, found)
                .map(|n| JsonValue::Number(JsonNumber::Unsigned(n)))
                .unwrap_or(JsonValue::Null),
        ),
        (
            "uncommittedFiles".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.files as u64)),
        ),
        (
            "skipped".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.skipped as u64)),
        ),
        ("ignoredNames".to_string(), strings(&found.ignored_names)),
        (
            "ignoredTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.ignored_total as u64)),
        ),
        (
            "ignoredCapped".to_string(),
            JsonValue::Bool(found.ignored_capped),
        ),
        ("secretNames".to_string(), strings(&found.secret_names)),
        (
            "secretTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.secret_total as u64)),
        ),
        (
            "stateNote".to_string(),
            JsonValue::String(found.state_note.clone()),
        ),
        (
            "at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_secs())),
        ),
    ])))
}

fn final_carried_from_pending(plan: &CarryPlan, found: &Pending) -> Result<JsonValue, WeftonError> {
    final_carried(plan, found)
}

fn final_none_from_pending(plan: &CarryPlan, found: &Pending) -> JsonValue {
    let strings =
        |names: &[String]| JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect());
    let old_head = match &found.old_head {
        Some(sha) => JsonValue::String(sha.clone()),
        None => JsonValue::Null,
    };
    JsonValue::Object(BTreeMap::from([
        ("state".to_string(), JsonValue::String("none".to_string())),
        ("from".to_string(), JsonValue::String(found.from.clone())),
        ("to".to_string(), JsonValue::String(plan.seat.to_string())),
        (
            "oldFolder".to_string(),
            JsonValue::String(found.old_folder.clone()),
        ),
        (
            "newFolder".to_string(),
            JsonValue::String(found.new_folder.clone()),
        ),
        ("oldHead".to_string(), old_head),
        ("word".to_string(), JsonValue::String(found.word.clone())),
        ("ignoredNames".to_string(), strings(&found.ignored_names)),
        (
            "ignoredTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.ignored_total as u64)),
        ),
        (
            "ignoredCapped".to_string(),
            JsonValue::Bool(found.ignored_capped),
        ),
        ("secretNames".to_string(), strings(&found.secret_names)),
        (
            "secretTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.secret_total as u64)),
        ),
        (
            "stateNote".to_string(),
            JsonValue::String(found.state_note.clone()),
        ),
        (
            "at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_secs())),
        ),
    ]))
}

struct SkippedSummary {
    folder: String,
    work: Option<OldWork>,
}

impl SkippedSummary {
    fn describe(&self) -> String {
        match &self.work {
            Some(work) => {
                let mut parts = Vec::new();
                if work.head.is_some() {
                    parts.push("committed work".to_string());
                }
                if work.uncommitted_files() > 0 {
                    parts.push(format!("{} uncommitted file(s)", work.uncommitted_files()));
                }
                if !work.secrets.is_empty() {
                    parts.push(format!("{} secret-looking file(s)", work.secrets.len()));
                }
                if work.ignored_total > 0 {
                    parts.push(format!("{} ignored file(s)", work.ignored_total));
                }
                if parts.is_empty() {
                    parts.push("unknown work".to_string());
                }
                format!("{} in {}", parts.join(" + "), self.folder)
            }
            None => format!("unknown work in {}", self.folder),
        }
    }
}

/// Best-effort look at the old seat for the skip record. Never fails,
/// never touches a live folder.
fn inspect_old_work(plan: &CarryPlan, old: &str) -> SkippedSummary {
    let folder = seat_folder(plan, old).unwrap_or_else(|| "-".to_string());
    let mut summary = SkippedSummary {
        folder: folder.clone(),
        work: None,
    };
    if old.trim().is_empty() || seat_occupied(plan.store, plan.project, plan.task_id, old) {
        return summary;
    }
    let ctx = match Folders::new(plan) {
        Ok(ctx) => ctx,
        Err(_) => return summary,
    };
    if let Ok(work) = read_old_work(&ctx, old, &folder) {
        summary.work = Some(work);
    }
    summary
}

/// The hand-over's word for a finished carry: whose work is in the
/// branch, how many commits, and what stayed behind, named.
fn print_carried(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    let count = carried_count(plan, found);
    let commits = match count {
        Some(n) => format!("{n} commit(s)"),
        None => "its commits".to_string(),
    };
    let unfinished = match &found.unfinished {
        Some(_) => format!(", the last one unfinished work of {}", found.from),
        None => String::new(),
    };
    let mut en = format!(
        "Work of {} is in your branch: {commits}{unfinished} ({})",
        found.from,
        short_sha(found.carried.as_deref().unwrap_or("?")),
    );
    let mut zh = format!(
        "舊席位 {} 的工作已在你的分支：{commits}{unfinished}（{}）",
        found.from,
        short_sha(found.carried.as_deref().unwrap_or("?")),
    );
    en.push_str(&format!(
        ". This work is UNPROVEN — inspect it (git log, git show) before building on it. The old folder {} stays as it was",
        found.old_folder,
    ));
    zh.push_str(&format!(
        "。這些工作未經驗證——接續前請先檢查（git log、git show）。舊資料夾 {} 原處未動",
        found.old_folder,
    ));
    if found.skipped > 0 {
        en.push_str(&format!(
            " ({} file(s) skipped: links or special files)",
            found.skipped
        ));
        zh.push_str(&format!("（{} 個檔案略過：連結或特殊檔案）", found.skipped));
    }
    let names = |list: &[String], total: usize, capped: bool| {
        if total == 0 {
            return None;
        }
        let mut shown = list.join(", ");
        if total > list.len() {
            shown.push_str(&format!(" +{} more", total - list.len()));
        }
        if capped {
            shown.push('+');
        }
        Some(shown)
    };
    if let Some(ignored) = names(
        &found.ignored_names,
        found.ignored_total,
        found.ignored_capped,
    ) {
        en.push_str(&format!(
            ". Ignored files stay in {} (not carried): {ignored}",
            found.old_folder
        ));
        zh.push_str(&format!(
            "。忽略檔案留在 {}（不攜帶）：{ignored}",
            found.old_folder
        ));
    }
    if let Some(secrets) = names(&found.secret_names, found.secret_total, false) {
        en.push_str(&format!(
            ". Secret-looking files were NOT carried, in {}: {secrets}",
            found.old_folder
        ));
        zh.push_str(&format!(
            "。疑似機密檔案未攜帶，在 {}：{secrets}",
            found.old_folder
        ));
    }
    if !found.state_note.trim().is_empty() {
        en.push_str(&format!(". Note: {}", found.state_note));
        zh.push_str(&format!("。注意：{}", found.state_note));
    }
    wefton_foundation::eprintln_clean!("{en} / {zh}");
    Ok(())
}

/// The hand-over's word for a carry-free finish: what was decided and
/// what stays where, named.
fn print_pending_word(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    if found.kind == "carry" {
        return print_carried(plan, found);
    }
    if found.kind == "skipped" {
        print_skipped(&found.from, &inspect_old_work(plan, &found.from));
        return Ok(());
    }
    let old = if found.old_folder.trim().is_empty() {
        "-".to_string()
    } else {
        found.old_folder.clone()
    };
    let mut en = format!(
        "Hand-over to {} carries no work ({}); the old folder {old} stays as it was",
        plan.seat, found.word,
    );
    let mut zh = format!(
        "移交給 {} 未攜帶工作（{}）；舊資料夾 {old} 原處未動",
        plan.seat, found.word,
    );
    if found.ignored_total > 0 {
        let mut shown = found.ignored_names.join(", ");
        if found.ignored_total > found.ignored_names.len() {
            shown.push_str(&format!(
                " +{} more",
                found.ignored_total - found.ignored_names.len()
            ));
        }
        if found.ignored_capped {
            shown.push('+');
        }
        if found.old_head.is_none() {
            en.push_str(&format!(". Files stay in {old}: {shown}"));
            zh.push_str(&format!("。檔案留在 {old}：{shown}"));
        } else {
            en.push_str(&format!(
                ". Ignored files stay in {old} (not carried): {shown}"
            ));
            zh.push_str(&format!("。忽略檔案留在 {old}（不攜帶）：{shown}"));
        }
    }
    if found.secret_total > 0 {
        let mut shown = found.secret_names.join(", ");
        if found.secret_total > found.secret_names.len() {
            shown.push_str(&format!(
                " +{} more",
                found.secret_total - found.secret_names.len()
            ));
        }
        en.push_str(&format!(
            ". Secret-looking files were NOT carried, in {old}: {shown}"
        ));
        zh.push_str(&format!("。疑似機密檔案未攜帶，在 {old}：{shown}"));
    }
    if !found.state_note.trim().is_empty() {
        en.push_str(&format!(". Note: {}", found.state_note));
        zh.push_str(&format!("。注意：{}", found.state_note));
    }
    wefton_foundation::eprintln_clean!("{en} / {zh}");
    Ok(())
}

fn print_skipped(_from: &str, summary: &SkippedSummary) {
    wefton_foundation::eprintln_clean!(
        "hand-over proceeds WITHOUT the old seat's work (leader decision): {} stays behind / 移交不攜帶舊席位的工作（領導者決定）：{} 留在原處",
        summary.describe(),
        summary.describe(),
    );
}

fn final_skipped(plan: &CarryPlan, old: &str, summary: &SkippedSummary) -> JsonValue {
    let strings =
        |names: &[String]| JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect());
    let (ignored_names, ignored_total, ignored_capped, secret_names, secret_total, files) =
        match &summary.work {
            Some(work) => (
                work.ignored_names.clone(),
                work.ignored_total,
                work.ignored_capped,
                work.secrets
                    .iter()
                    .take(CARRY_MAX_NAMES)
                    .map(|name| String::from_utf8_lossy(name).into_owned())
                    .collect::<Vec<_>>(),
                work.secrets.len(),
                work.uncommitted_files(),
            ),
            None => (Vec::new(), 0, false, Vec::new(), 0, 0),
        };
    JsonValue::Object(BTreeMap::from([
        (
            "state".to_string(),
            JsonValue::String("skipped".to_string()),
        ),
        ("from".to_string(), JsonValue::String(old.to_string())),
        ("to".to_string(), JsonValue::String(plan.seat.to_string())),
        (
            "oldFolder".to_string(),
            JsonValue::String(summary.folder.clone()),
        ),
        (
            "reason".to_string(),
            JsonValue::String("leader-decision".to_string()),
        ),
        (
            "uncommittedFiles".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(files as u64)),
        ),
        ("ignoredNames".to_string(), strings(&ignored_names)),
        (
            "ignoredTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(ignored_total as u64)),
        ),
        ("ignoredCapped".to_string(), JsonValue::Bool(ignored_capped)),
        ("secretNames".to_string(), strings(&secret_names)),
        (
            "secretTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(secret_total as u64)),
        ),
        (
            "at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_secs())),
        ),
    ]))
}

fn seat_folder(plan: &CarryPlan, seat: &str) -> Option<String> {
    plan.store
        .get("agents", seat)
        .ok()?
        .as_ref()
        .and_then(|agent| text_field(agent, "worktree"))
}

/// The seat's folder is live: it holds a current turn, the runner runs
/// it, or a request is still routed to it.
fn seat_occupied(store: &dyn StorePort, project: &str, task_id: &str, seat: &str) -> bool {
    let _ = task_id;
    if let Ok(Some(agent)) = store.get("agents", seat)
        && let Some(JsonValue::Object(turn)) = agent.fields.get("currentTurn")
        && matches!(turn.get("messageId"), Some(JsonValue::String(id)) if !id.trim().is_empty())
    {
        return true;
    }
    if store
        .get("runner-running", &format!("{project}:{seat}"))
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }
    store
        .list("messages", &|row| {
            let field = |key: &str| match row.fields.get(key) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            field("project_id") == Some(project)
                && field("to") == Some(seat)
                && matches!(
                    field("type"),
                    Some("TASK_ASSIGN" | "REVIEW_REQUEST" | "QUESTION")
                )
                && matches!(field("delivery_state"), Some("ROUTED" | "INJECTED"))
        })
        .map(|rows| !rows.is_empty())
        .unwrap_or(false)
}

/// The identity carry commits use: the host's launch identity for the old
/// seat, as `-c` args (plus no signing: machine-made commits).
fn commit_identity(whose: &wefton_foundation::git_repo::GitRepo, old: &str) -> Vec<String> {
    let identity = wefton_process::worktree_git::launch_identity(whose, old);
    let clean = |text: &str| {
        if text.trim().is_empty() {
            "wefton".to_string()
        } else {
            text.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .to_string()
        }
    };
    vec![
        "-c".to_string(),
        format!("user.name={}", clean(&identity.name)),
        "-c".to_string(),
        format!("user.email={}", clean(&identity.email)),
        "-c".to_string(),
        "commit.gpgsign=false".to_string(),
        // Machine-made commits: no hook ever interferes.
        "-c".to_string(),
        "core.hooksPath=/dev/null".to_string(),
    ]
}

type GitOut = wefton_execution_ports::process::GitRunOutput;

/// Minimal non-interactive git environment, like seat_refresh's. Git
/// itself runs through the process port, which confines, bounds and
/// reaps the child; the carry never starts one itself.
fn git_env() -> wefton_contracts::child_env::ChildEnvironment {
    [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        (
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        ),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .into()
}

fn git_out(
    cwd: &Path,
    argv: &[String],
    input: Option<&[u8]>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitOut> {
    wefton_process::worktree_git::run_git_output(cwd, argv, &git_env(), input, whose).ok()
}

fn git_run(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitOut> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    git_out(cwd, &argv, None, whose).filter(|output| output.exit_code == 0)
}

fn git_text(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let output = git_run(cwd, args, whose)?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run git with stdout capped: `cut` is set when the output passes
/// `cap`. The port caps at 64 MiB, above every carry cap, so a passed
/// cap always arrives whole.
fn git_output_capped(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
    cap: usize,
) -> Option<(Vec<u8>, bool)> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let output = git_out(cwd, &argv, None, whose)?;
    let mut bytes = output.stdout;
    let cut = bytes.len() > cap;
    bytes.truncate(cap);
    if !cut && output.exit_code != 0 {
        return None;
    }
    Some((bytes, cut))
}

fn git_run_owned(
    cwd: &Path,
    args: &[String],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitOut> {
    git_out(cwd, args, None, whose).filter(|output| output.exit_code == 0)
}

/// Run git with `input` on stdin. Used for `hash-object` and `mktree`,
/// so no blob or tree list ever touches a temp file.
fn git_stdin_output(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
    input: &[u8],
) -> Option<GitOut> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    git_out(cwd, &argv, Some(input), whose)
}

/// What git said on stderr, one bounded line for a loud refusal.
fn git_said(output: &GitOut) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let line = text.lines().next().unwrap_or("").trim();
    let kept: String = line.chars().take(300).collect();
    if kept.is_empty() {
        format!("exit {}", output.exit_code)
    } else {
        kept
    }
}

fn not_found(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: message.to_string(),
        details: BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("handover_carry_missing".to_string()),
        )]),
    }
}

fn refused(reason: &str, message: String, folder: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message,
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            ("folder".to_string(), JsonValue::String(folder.to_string())),
        ]),
    }
}

fn too_large(old: &str, old_folder: &str, what: &str) -> WeftonError {
    refused(
        "handover_carry_too_large",
        format!(
            "hand-over cannot carry the old seat {old}'s work in {old_folder}: {what} is over the carry limit; it is left as it was — shrink it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法攜帶舊席位 {old} 在 {old_folder} 的工作：{what} 超過攜帶上限；原處未動——縮小後重跑同一移交，或加 --without-work 不攜帶工作繼續"
        ),
        old_folder,
    )
}

fn target_unreadable(new_folder: &str) -> WeftonError {
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot read the new seat's folder {new_folder} — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法讀取新席位的資料夾 {new_folder}——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續"
        ),
        new_folder,
    )
}

fn moved_on(seat: &str, doing: &str) -> WeftonError {
    refused(
        "handover_carry_moved_on",
        format!(
            "hand-over moved on while {doing} to {seat}; run the same hand-over again / 移交在攜帶途中已被另一移交取代；請重跑同一移交"
        ),
        "",
    )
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
    use std::sync::Arc;

    fn whose() -> wefton_foundation::git_repo::GitRepo {
        wefton_foundation::git_repo::GitRepo::wefton_made()
    }

    fn said(cwd: &Path, args: &[&str]) -> String {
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

    fn ctx() -> Folders {
        Folders {
            verified: None,
            repo: PathBuf::new(),
        }
    }

    /// A repo with one base commit, plus an old and a new clone of it.
    fn clones() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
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

    fn read(work: &Path) -> OldWork {
        read_old_work(&ctx(), "w-old", work.to_str().expect("utf8")).expect("reads")
    }

    #[test]
    fn brk_tracked_change_double_counts_diff_and_file() {
        let (_root, old, _, _) = clones();
        std::fs::write(old.join("big.txt"), vec![b'a'; 3 * 1024 * 1024]).unwrap();
        said(&old, &["add", "big.txt"]);
        said(&old, &["commit", "-qm", "base big"]);
        std::fs::write(old.join("big.txt"), vec![b'b'; 3 * 1024 * 1024]).unwrap();
        assert!(read_old_work(&ctx(), "w-old", old.to_str().unwrap()).is_ok());
    }

    /// The project repo of a `clones()` fixture, for own-work checks.
    fn project_ctx(root: &tempfile::TempDir) -> Folders {
        Folders {
            verified: None,
            repo: root.path().join("repo"),
        }
    }

    /// A carry plan over fake stores: the project row names the
    /// fixture repo, the task row carries the recorded base.
    fn own_work_plan<'a>(
        store: &'a wefton_testkit::store::FakeStore,
        root_store: &'a wefton_testkit::store::FakeStore,
        repo: &Path,
        base: &str,
    ) -> CarryPlan<'a> {
        use wefton_state_ports::store::InsertRecord;
        root_store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_test".into(),
                    fields: BTreeMap::from([(
                        "repo".to_string(),
                        JsonValue::String(repo.to_str().unwrap().to_string()),
                    )]),
                },
            )
            .unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([(
                        "assignedBase".to_string(),
                        JsonValue::String(base.to_string()),
                    )]),
                },
            )
            .unwrap();
        CarryPlan {
            store,
            root_store,
            project: "project_test",
            task_id: "task_test",
            seat: "w-new",
            without_work: false,
        }
    }

    #[test]
    fn newer_main_is_not_own_work_but_an_own_commit_is() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        // The project's main advances twice past the base.
        std::fs::write(repo.join("elsewhere.txt"), "new main\n").unwrap();
        said(&repo, &["add", "elsewhere.txt"]);
        said(&repo, &["commit", "-qm", "main one"]);
        std::fs::write(repo.join("more.txt"), "main two\n").unwrap();
        said(&repo, &["add", "more.txt"]);
        said(&repo, &["commit", "-qm", "main two"]);
        let main = said(&repo, &["rev-parse", "HEAD"]);
        assert_eq!(configured_main(&plan).unwrap().oid, main);
        // A fresh seat stands on the new main: no own work. The fetch
        // names the project path outright, like the carry's own fetch:
        // the sandbox binds only paths on the command line.
        let repo_str = repo.to_str().unwrap().to_string();
        said(&new, &["fetch", "-q", repo_str.as_str(), "HEAD"]);
        said(&new, &["checkout", "-q", "-B", "main", "FETCH_HEAD"]);
        let head = said(&new, &["rev-parse", "HEAD"]);
        assert_eq!(head, main);
        let whose = ctx.whose(&new);
        check_no_own_work(&plan, &ctx, &new, &whose, &head, &base, "new").expect("main is not own");
        // One own commit on top: refused, naming it and the way back.
        std::fs::write(new.join("mine.txt"), "mine\n").unwrap();
        said(&new, &["add", "mine.txt"]);
        said(&new, &["commit", "-qm", "my own work"]);
        let own_head = said(&new, &["rev-parse", "HEAD"]);
        let refused = check_no_own_work(&plan, &ctx, &new, &whose, &own_head, &base, "new")
            .expect_err("own commits refuse");
        assert!(
            refused.message.contains("my own work"),
            "names the own commit: {}",
            refused.message
        );
        assert!(
            refused.message.contains("branch kept-work")
                && refused
                    .message
                    .contains("checkout --detach --no-overwrite-ignore"),
            "the way back: {}",
            refused.message
        );
    }

    #[test]
    fn own_commit_on_a_stale_seat_still_refuses() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        std::fs::write(repo.join("elsewhere.txt"), "new main\n").unwrap();
        said(&repo, &["add", "elsewhere.txt"]);
        said(&repo, &["commit", "-qm", "main one"]);
        // The seat never fetched: its own commit is outside main and
        // outside the carried work alike.
        std::fs::write(new.join("mine.txt"), "mine\n").unwrap();
        said(&new, &["add", "mine.txt"]);
        said(&new, &["commit", "-qm", "stale own work"]);
        let own_head = said(&new, &["rev-parse", "HEAD"]);
        let whose = ctx.whose(&new);
        let refused = check_no_own_work(&plan, &ctx, &new, &whose, &own_head, &base, "new")
            .expect_err("stale own commits refuse");
        assert!(
            refused.message.contains("stale own work"),
            "names the own commit: {}",
            refused.message
        );
        // Without the own commit the stale seat proceeds.
        said(&new, &["checkout", "-q", base.as_str()]);
        check_no_own_work(&plan, &ctx, &new, &whose, &base, &base, "new")
            .expect("stale clean proceeds");
    }

    #[test]
    fn a_stale_project_head_is_not_the_main_line() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        // The configured main advances, but the project folder's HEAD
        // stays behind (detached at the old base).
        std::fs::write(repo.join("elsewhere.txt"), "new main\n").unwrap();
        said(&repo, &["add", "elsewhere.txt"]);
        said(&repo, &["commit", "-qm", "main one"]);
        let main = said(&repo, &["rev-parse", "main"]);
        said(&repo, &["checkout", "-q", "--detach", base.as_str()]);
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), base);
        assert_eq!(configured_main(&plan).unwrap().oid, main);
        // A seat on the configured main proceeds, not refused.
        let repo_str = repo.to_str().unwrap().to_string();
        said(&new, &["fetch", "-q", repo_str.as_str(), "main"]);
        said(&new, &["checkout", "-q", "-B", "main", "FETCH_HEAD"]);
        let whose = ctx.whose(&new);
        check_no_own_work(&plan, &ctx, &new, &whose, &main, &base, "new")
            .expect("configured main is not own work");
    }

    #[test]
    fn a_feature_project_head_does_not_cover_private_commits() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        // The seat's private commit, also present on a feature branch
        // the project folder has checked out.
        std::fs::write(new.join("mine.txt"), "mine\n").unwrap();
        said(&new, &["add", "mine.txt"]);
        said(&new, &["commit", "-qm", "private work"]);
        let private = said(&new, &["rev-parse", "HEAD"]);
        let new_str = new.to_str().unwrap().to_string();
        said(
            &repo,
            &["fetch", "-q", new_str.as_str(), "HEAD:refs/heads/feature"],
        );
        said(&repo, &["checkout", "-q", "feature"]);
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), private);
        // The configured main is still the base: the private commit
        // is own work and refuses, never covered by the feature HEAD.
        assert_eq!(configured_main(&plan).unwrap().oid, base);
        let whose = ctx.whose(&new);
        let refused = check_no_own_work(&plan, &ctx, &new, &whose, &private, &base, "new")
            .expect_err("private commits refuse");
        assert!(
            refused.message.contains("private work"),
            "names the own commit: {}",
            refused.message
        );
    }

    #[test]
    fn the_recorded_base_covers_work_off_the_main_line() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        // The task's base is a side commit the main line never held.
        std::fs::write(new.join("side.txt"), "side\n").unwrap();
        said(&new, &["add", "side.txt"]);
        said(&new, &["commit", "-qm", "side work"]);
        let side = said(&new, &["rev-parse", "HEAD"]);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &side);
        let whose = ctx.whose(&new);
        // The seat stands exactly on the recorded base: not own work,
        // even though the carried commit lies elsewhere.
        check_no_own_work(&plan, &ctx, &new, &whose, &side, &base, "new")
            .expect("the recorded base is not own work");
    }

    #[test]
    fn brk_tracked_file_to_dir_builds_no_duplicate_tree() {
        let (_root, old, new, _) = clones();
        std::fs::write(old.join("a"), "old\n").unwrap();
        said(&old, &["add", "a"]);
        said(&old, &["commit", "-qm", "add a"]);
        std::fs::remove_file(old.join("a")).unwrap();
        std::fs::create_dir(old.join("a")).unwrap();
        std::fs::write(old.join("a/inner.txt"), "inner\n").unwrap();
        let work = read(&old);
        let head = said(&old, &["rev-parse", "HEAD"]);
        fetch_objects(&new, &ctx().whose(&new), old.to_str().unwrap(), &head, ".").unwrap();
        let (sha, _) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().unwrap(),
            new.to_str().unwrap(),
            &head,
        )
        .unwrap();
        let tree = said(&new, &["ls-tree", &sha]);
        assert!(
            tree.lines()
                .any(|l| l.contains(" tree ") && l.ends_with("\ta")),
            "{tree}"
        );
        assert!(
            !tree
                .lines()
                .any(|l| l.contains(" blob ") && l.ends_with("\ta")),
            "{tree}"
        );
        assert_eq!(
            said(&new, &["show", &format!("{sha}:a/inner.txt")]),
            "inner"
        );
    }

    #[test]
    fn status_parse_and_safe_rel_keep_bytes() {
        let entries = parse_status_z(b"M  README.md\0?? new.txt\0R  renamed.txt\0old.txt\0");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, b"README.md");
        assert_eq!(entries[1].path, b"new.txt");
        assert_eq!(entries[2].path, b"renamed.txt");
        assert_eq!(
            entries[2].renamed_from.as_deref(),
            Some(b"old.txt".as_slice())
        );
        assert!(safe_rel(b"a/b.txt"));
        assert!(!safe_rel(b"../escape"));
        assert!(!safe_rel(b"/abs"));
        assert!(!safe_rel(b".git/config"));
        assert!(!safe_rel(b"sub/.git/x"));
        assert!(!safe_rel(b""));
        assert!(!safe_rel(b"a\nb"));
        // Non-UTF-8 names are paths too, never rewritten.
        assert!(safe_rel(b"latin-\xff.txt"));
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

    #[test]
    fn read_old_work_reports_head_tracked_untracked_secrets_and_ignored() {
        let (_root, old, _new, _base) = clones();
        std::fs::write(old.join("README.md"), "base\nrepair\n").expect("write");
        said(&old, &["commit", "-qam", "repair"]);
        std::fs::write(old.join("README.md"), "base\nrepair\nmore\n").expect("write");
        std::fs::write(old.join("notes.txt"), "half\n").expect("write");
        std::fs::write(old.join(".env"), "FAKE_KEY=for-tests-only\n").expect("write");
        std::fs::write(old.join(".gitignore"), "cache/\n").expect("write");
        std::fs::create_dir_all(old.join("cache")).expect("mkdir");
        std::fs::write(old.join("cache/x.bin"), "zzz").expect("write");
        let head = said(&old, &["rev-parse", "HEAD"]);
        let work = read(&old);
        assert_eq!(work.head.as_deref(), Some(head.as_str()));
        assert_eq!(work.tracked.len(), 1);
        assert_eq!(work.tracked[0].path, b"README.md");
        assert_eq!(work.untracked.len(), 2);
        assert_eq!(work.secrets, vec![b".env".to_vec()]);
        assert!(work.ignored_total >= 1, "{work:?}");
        assert!(
            work.ignored_names.iter().any(|name| name.contains("cache")),
            "{work:?}"
        );
        assert!(work.uncommitted());
    }

    #[test]
    fn read_old_work_names_staged_differs_in_one_line() {
        let (_root, old, _new, _base) = clones();
        std::fs::write(old.join("README.md"), "base\nstaged\n").expect("write");
        said(&old, &["add", "README.md"]);
        std::fs::write(old.join("README.md"), "base\nstaged\nand-more\n").expect("write");
        let work = read(&old);
        assert!(
            work.state_note.contains("staged version differs"),
            "{work:?}"
        );
        assert!(work.state_note.contains("README.md"), "{work:?}");
    }

    #[test]
    fn read_old_work_files_without_repo_are_a_word_not_a_refusal() {
        let root = tempfile::TempDir::new().expect("tempdir");
        let plain = root.path().join("plain");
        std::fs::create_dir_all(&plain).expect("mkdir");
        std::fs::write(plain.join("half.txt"), "half\n").expect("write");
        let work = read(&plain);
        assert!(work.head.is_none());
        assert!(!work.uncommitted());
        assert!(work.word.contains("not a git repository"), "{}", work.word);
        assert!(
            work.ignored_names.iter().any(|name| name == "half.txt"),
            "{work:?}"
        );
    }

    #[test]
    fn read_old_work_too_large_refuses() {
        let (_root, old, _new, _base) = clones();
        let big = vec![b'x'; CARRY_MAX_BYTES as usize + 1];
        std::fs::write(old.join("big.bin"), &big).expect("write");
        let error = read_old_work(&ctx(), "w-old", old.to_str().expect("utf8")).expect_err("large");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("handover_carry_too_large".to_string())),
            "{}",
            error.message
        );
    }

    #[test]
    fn unfinished_builds_the_worktree_truth_on_the_old_head() {
        let (_root, old, new, _base) = clones();
        std::fs::write(old.join("README.md"), "base\nrepair\n").expect("write");
        said(&old, &["commit", "-qam", "repair"]);
        let head = said(&old, &["rev-parse", "HEAD"]);
        std::fs::write(old.join("README.md"), "base\nrepair\nmore\n").expect("write");
        std::fs::write(old.join("notes.txt"), "half\n").expect("write");
        let work = read(&old);
        assert!(work.uncommitted());
        let dest_whose = ctx().whose(&new);
        fetch_objects(&new, &dest_whose, old.to_str().expect("utf8"), &head, ".").expect("fetch");
        let (sha, skipped) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().expect("utf8"),
            new.to_str().expect("utf8"),
            &head,
        )
        .expect("builds");
        assert_eq!(skipped, 0);
        let parent = said(&new, &["rev-parse", &format!("{sha}^")]);
        assert_eq!(parent, head);
        let subject = said(&new, &["log", "-1", "--format=%s", &sha]);
        assert_eq!(subject, "unfinished work of w-old");
        let shown = said(&new, &["show", &format!("{sha}:notes.txt")]);
        assert_eq!(shown, "half");
        let shown = said(&new, &["show", &format!("{sha}:README.md")]);
        assert!(shown.contains("more"), "{shown}");
    }

    #[test]
    fn unfinished_keeps_executable_bit_symlink_and_deletion() {
        let (_root, old, new, _base) = clones();
        std::fs::write(old.join("run.sh"), "#!/bin/sh\n").expect("write");
        #[cfg(unix)]
        std::fs::set_permissions(
            old.join("run.sh"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .expect("chmod");
        #[cfg(unix)]
        std::os::unix::fs::symlink("README.md", old.join("link.md")).expect("symlink");
        std::fs::remove_file(old.join("README.md")).expect("remove");
        let work = read(&old);
        let head = said(&old, &["rev-parse", "HEAD"]);
        let dest_whose = ctx().whose(&new);
        fetch_objects(&new, &dest_whose, old.to_str().expect("utf8"), &head, ".").expect("fetch");
        let (sha, _) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().expect("utf8"),
            new.to_str().expect("utf8"),
            &head,
        )
        .expect("builds");
        let tree = said(&new, &["ls-tree", &sha]);
        #[cfg(unix)]
        assert!(
            tree.contains("100755 blob") && tree.contains("run.sh"),
            "{tree}"
        );
        #[cfg(unix)]
        assert!(
            tree.contains("120000 blob") && tree.contains("link.md"),
            "{tree}"
        );
        assert!(!tree.contains("README.md"), "{tree}");
    }

    #[cfg(unix)]
    #[test]
    fn unfinished_carries_non_utf8_names_byte_exact() {
        use std::os::unix::ffi::OsStrExt;
        let (_root, old, new, _base) = clones();
        let name = std::ffi::OsStr::from_bytes(b"latin-\xff.txt");
        std::fs::write(old.join(name), "half\n").expect("write");
        let work = read(&old);
        assert_eq!(work.untracked, vec![b"latin-\xff.txt".to_vec()]);
        let head = said(&old, &["rev-parse", "HEAD"]);
        let dest_whose = ctx().whose(&new);
        fetch_objects(&new, &dest_whose, old.to_str().expect("utf8"), &head, ".").expect("fetch");
        let (sha, _) = build_unfinished(
            &ctx(),
            &new,
            &old,
            &work,
            "w-old",
            old.to_str().expect("utf8"),
            new.to_str().expect("utf8"),
            &head,
        )
        .expect("builds");
        let argv = vec![
            "ls-tree".to_string(),
            "-z".to_string(),
            "--name-only".to_string(),
            sha.clone(),
        ];
        let output = git_out(&new, &argv, None, &dest_whose).expect("ls-tree");
        let needle = b"latin-\xff.txt";
        assert!(
            output.stdout.windows(needle.len()).any(|w| w == needle),
            "{:?}",
            output.stdout
        );
    }

    #[test]
    fn pending_round_trip_keeps_steps_and_prev() {
        let prev = JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("carried".to_string()),
        )]));
        let sha = "a".repeat(40);
        let pending = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some(sha.clone()),
            unfinished: None,
            branch: "wefton/p/w2".to_string(),
            prev_base: Some("e".repeat(40)),
            prev_head: Some("b".repeat(40)),
            prev_ref: Some("refs/heads/wefton/p/w2".to_string()),
            old_head: Some("c".repeat(40)),
            old_folder: "/old".to_string(),
            new_folder: "/new".to_string(),
            files: 3,
            skipped: 1,
            ignored_names: vec!["cache/".to_string()],
            ignored_total: 2,
            ignored_capped: false,
            secret_names: vec![".env".to_string()],
            secret_total: 1,
            state_note: String::new(),
            word: String::new(),
            prev: Some(prev),
        };
        let value = pending.value("w2");
        let task = wefton_state_ports::store::StoredRecord {
            id: "t".to_string(),
            version: 0,
            fields: BTreeMap::from([(CARRIED_FIELD.to_string(), value)]),
        };
        let back = read_pending(&task).expect("reads");
        assert_eq!(back.from, "w1");
        assert_eq!(back.to, "w2");
        assert_eq!(back.step, "branch");
        assert_eq!(back.carried.as_deref(), Some(sha.as_str()));
        assert_eq!(back.files, 3);
        assert!(back.prev.is_some());
        assert!(seat_stands_on_carried(Some(&task), "w2", &sha));
        assert!(!seat_stands_on_carried(Some(&task), "w2", &"d".repeat(40)));
        assert!(handover_fence(Some(&task), "w2", Some(&sha)).is_none());
        assert!(handover_fence(Some(&task), "w1", None).is_some());
        // Unknown states are not ours.
        let mut other = task.fields.clone();
        other.insert(
            CARRIED_FIELD.to_string(),
            JsonValue::Object(BTreeMap::from([(
                "state".to_string(),
                JsonValue::String("mystery".to_string()),
            )])),
        );
        let other = wefton_state_ports::store::StoredRecord {
            id: "t".to_string(),
            version: 0,
            fields: other,
        };
        assert!(read_pending(&other).is_none());
        assert!(handover_fence(Some(&other), "w1", None).is_none());
    }

    /// A carry plan over fake stores with the task row holding our
    /// pending marker; `prev` is the record the marker replaced.
    /// Returns the plan and our pending marker.
    fn marked_plan<'a>(
        store: &'a wefton_testkit::store::FakeStore,
        root_store: &'a wefton_testkit::store::FakeStore,
        prev: Option<JsonValue>,
    ) -> (CarryPlan<'a>, Pending) {
        use wefton_state_ports::store::InsertRecord;
        let found = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some("a".repeat(40)),
            unfinished: None,
            branch: "wefton/p/w2".to_string(),
            prev_base: None,
            prev_head: None,
            prev_ref: None,
            old_head: None,
            old_folder: "/old".to_string(),
            new_folder: "/new".to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: String::new(),
            prev,
        };
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([
                        ("assignee".to_string(), JsonValue::String("w1".to_string())),
                        (CARRIED_FIELD.to_string(), found.value("w2")),
                    ]),
                },
            )
            .unwrap();
        let plan = CarryPlan {
            store,
            root_store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        (plan, found)
    }

    /// A rival's pending marker for ANOTHER seat, as a row value.
    fn rival_marker() -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("pending".to_string()),
            ),
            ("from".to_string(), JsonValue::String("w1".to_string())),
            ("to".to_string(), JsonValue::String("w3".to_string())),
            ("kind".to_string(), JsonValue::String("carry".to_string())),
            ("step".to_string(), JsonValue::String("valid".to_string())),
        ]))
    }

    #[test]
    fn build_without_a_marker_clashes_for_a_reroute() {
        use wefton_state_ports::store::InsertRecord;
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        // A same-seat run finished while this one stood: the final
        // record, no pending marker — the build clashes so the route
        // re-reads and confirms the finished hand-over.
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([(
                        CARRIED_FIELD.to_string(),
                        JsonValue::Object(BTreeMap::from([(
                            "state".to_string(),
                            JsonValue::String("carried".to_string()),
                        )])),
                    )]),
                },
            )
            .unwrap();
        let plan = CarryPlan {
            store: &store,
            root_store: &root_store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        let error = found_from(&plan).expect_err("a finished row clashes the build");
        assert!(is_clash(&error), "{error:?}");
    }

    /// One file store behind both the carry plan and the
    /// lifecycle, so a rival's move advances the same row versions
    /// our move stands on.
    #[derive(Default)]
    struct RaceAudit {
        events: std::sync::Mutex<Vec<String>>,
    }

    impl wefton_state_ports::audit::AuditPort for RaceAudit {
        fn read_tail(
            &self,
            _limit: usize,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }

        fn read_since(
            &self,
            _after_seq: u64,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }

        fn append(
            &self,
            event: &wefton_state_ports::audit::SanitizedAuditEvent,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
            let seq = {
                let mut events = self.events.lock().expect("audit");
                events.push(format!("{event:?}"));
                events.len() as u64
            };
            Ok(wefton_state_ports::audit::AuditRecord {
                seq,
                ts: std::time::SystemTime::UNIX_EPOCH,
                actor: String::new(),
                action: String::new(),
                scope: JsonValue::Null,
                correlation_id: JsonValue::Null,
                data: JsonValue::Null,
                prev_hash: String::new(),
                hash: String::new(),
                raw: JsonValue::Null,
            })
        }

        fn verify(
            &self,
            _options: &wefton_state_ports::audit::AuditVerifyOptions,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "audit verify is not available here".into(),
                details: Default::default(),
            })
        }

        fn archive(
            &self,
            _request: &wefton_state_ports::audit::AuditArchiveRequest,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "audit archive is not available here".into(),
                details: Default::default(),
            })
        }
    }

    struct RaceState {
        store: wefton_storage::st_store::FileStore,
        audit: RaceAudit,
        filesystem: wefton_testkit::filesystem::FakeFilesystemPort,
        credentials: wefton_testkit::credentials::FakeCredentialPort,
    }

    impl wefton_state_ports::store::StatePorts for RaceState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.audit
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.filesystem
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            &self.credentials
        }

        fn project_store(
            &self,
            _project: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(&self.store)
        }
    }

    /// The registry's base: the machine store for `projects`,
    /// the project store for seats.
    struct RaceBase {
        machine: Arc<RaceState>,
        project: Arc<RaceState>,
    }

    impl wefton_state_ports::store::StatePorts for RaceBase {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.machine.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.machine.audit
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.machine.filesystem
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            &self.machine.credentials
        }

        fn project_store(
            &self,
            _project: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(&self.project.store)
        }
    }

    fn race_agent(project: &str) -> BTreeMap<String, JsonValue> {
        BTreeMap::from([
            ("projectId".to_string(), JsonValue::String(project.into())),
            ("role".to_string(), JsonValue::String("worker".into())),
            ("name".to_string(), JsonValue::String("worker".into())),
            ("status".to_string(), JsonValue::String("IDLE".into())),
            (
                "runtimePluginId".to_string(),
                JsonValue::String("openai.codex".into()),
            ),
            (
                "modelId".to_string(),
                JsonValue::String("gpt-5.6-sol".into()),
            ),
            ("effort".to_string(), JsonValue::String("high".into())),
            (
                "createdAt".to_string(),
                JsonValue::String("2026-01-01T00:00:00.000Z".into()),
            ),
            (
                "modelSelection".to_string(),
                JsonValue::Object(BTreeMap::from([
                    ("model".to_string(), JsonValue::String("explicit".into())),
                    ("effort".to_string(), JsonValue::String("explicit".into())),
                ])),
            ),
        ])
    }

    /// The rival completes its hand-over move between our decision
    /// and the lifecycle's lock: our move ends with the clash and the
    /// row stays exactly the rival's. Without the version inside the
    /// lock the move reloads the rival's row and takes the task back.
    #[test]
    fn move_clashes_under_the_lock_when_a_rival_completed_first() {
        use std::sync::Mutex;
        use wefton_state_ports::store::InsertRecord;
        let dir = tempfile::tempdir().expect("tempdir");
        let open = |path: std::path::PathBuf| {
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: path,
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            })
        };
        std::fs::create_dir_all(dir.path().join("projects").join("p1").join("locks"))
            .expect("locks dir");
        let state = Arc::new(RaceState {
            store: open(dir.path().join("projects").join("p1")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        let root = Arc::new(RaceState {
            store: open(dir.path().join("machine")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        for seat in ["w1", "w2", "w3"] {
            state
                .store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: seat.into(),
                        fields: race_agent("project_test"),
                    },
                )
                .expect("seat row");
        }
        let found = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some("a".repeat(40)),
            unfinished: None,
            branch: "wefton/p/w2".to_string(),
            prev_base: None,
            prev_head: None,
            prev_ref: None,
            old_head: None,
            old_folder: "/old".to_string(),
            new_folder: "/new".to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: String::new(),
            prev: None,
        };
        state
            .store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([
                        (
                            "projectId".to_string(),
                            JsonValue::String("project_test".into()),
                        ),
                        (
                            "creator".to_string(),
                            JsonValue::String("human:test".into()),
                        ),
                        (
                            "description".to_string(),
                            JsonValue::String("carry the half work".into()),
                        ),
                        (
                            "acceptanceCriteria".to_string(),
                            JsonValue::Array(vec![JsonValue::String("whole".into())]),
                        ),
                        ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                        ("assignee".to_string(), JsonValue::String("w1".into())),
                        (CARRIED_FIELD.to_string(), found.value("w2")),
                    ]),
                },
            )
            .expect("task row");
        root.store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_test".into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let registry_base: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(RaceBase {
            machine: root.clone(),
            project: state.clone(),
        });
        let clock = Arc::new(wefton_process::clock::NativeClock);
        let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
            registry_base,
            clock.clone(),
        ));
        let review = Arc::new(wefton_feature_ports::compose::service_handles(
            &wefton_feature_ports::compose::service_graph(1).expect("graph"),
        ));
        let root_base: Arc<dyn wefton_state_ports::store::StatePorts> = root.clone();
        let tasks = wefton_messages::task_lifecycle::task_lifecycle(base, agents, review, clock)
            .with_report_root(root_base);
        let plan = CarryPlan {
            store: &state.store,
            root_store: &state.store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        let ours = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row")
            .version;
        let rival_row: Arc<Mutex<Option<wefton_state_ports::store::StoredRecord>>> =
            Arc::new(Mutex::new(None));
        let rival_tasks = tasks.clone();
        let rival_state = state.clone();
        let rival_row_write = rival_row.clone();
        arm_move_stop(move || {
            wefton_messages::task_lifecycle::handover_task(
                &rival_tasks,
                "task_test",
                "human:test",
                "w3",
                None,
            )
            .expect("the rival completes its move");
            let row = rival_state
                .store
                .get("tasks", "task_test")
                .expect("get")
                .expect("row");
            *rival_row_write.lock().expect("stash") = Some(row);
        });
        let error = move_task(&plan, &tasks, "human:test", &found, false, ours)
            .expect_err("stale move clashes");
        assert!(is_clash(&error), "{error:?}");
        let rival = rival_row.lock().expect("stash").clone().expect("rival ran");
        assert_eq!(
            rival.fields.get("assignee"),
            Some(&JsonValue::String("w3".into()))
        );
        let now = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row");
        assert_eq!(
            now, rival,
            "our refused move changed nothing of the rival's row"
        );
    }

    /// A same-seat `--without-work` finish lands between our move's
    /// commit and return: the move still returns the version IT
    /// wrote, so our post-move write clashes and the rival's skipped
    /// record and restored branch stand. With a post-commit
    /// read-back the move would adopt the rival's version and
    /// overwrite the skip with a carried record the branch does not
    /// hold.
    #[test]
    fn move_returns_its_own_version_when_a_same_seat_skip_lands_after_the_commit() {
        use std::sync::Mutex;
        use wefton_state_ports::store::InsertRecord;
        let dir = tempfile::tempdir().expect("tempdir");
        let open = |path: std::path::PathBuf| {
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: path,
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            })
        };
        std::fs::create_dir_all(dir.path().join("projects").join("p1").join("locks"))
            .expect("locks dir");
        let state = Arc::new(RaceState {
            store: open(dir.path().join("projects").join("p1")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        let root = Arc::new(RaceState {
            store: open(dir.path().join("machine")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        // The new seat's folder: the base the seat stood on, with the
        // carried commit on top. The rival's restore puts it back.
        let seats = dir.path().join("seats");
        let old_folder = seats.join("old");
        let new_folder = seats.join("new");
        for folder in [&old_folder, &new_folder] {
            std::fs::create_dir_all(folder).expect("seat dir");
            said(folder, &["init", "-q"]);
        }
        std::fs::write(new_folder.join("base.txt"), "base\n").expect("write");
        said(&new_folder, &["add", "base.txt"]);
        said(&new_folder, &["commit", "-qm", "base"]);
        let prev_head = said(&new_folder, &["rev-parse", "HEAD"]);
        std::fs::write(new_folder.join("carried.txt"), "carried\n").expect("write");
        said(&new_folder, &["add", "carried.txt"]);
        said(&new_folder, &["commit", "-qm", "carried"]);
        let carried = said(&new_folder, &["rev-parse", "HEAD"]);
        assert_ne!(prev_head, carried, "the restore has work to do");
        std::fs::write(old_folder.join("work.txt"), "half work\n").expect("write");
        said(&old_folder, &["add", "work.txt"]);
        said(&old_folder, &["commit", "-qm", "half work"]);
        for (seat, folder) in [("w1", &old_folder), ("w2", &new_folder)] {
            let mut fields = race_agent("project_test");
            fields.insert(
                "worktree".to_string(),
                JsonValue::String(folder.to_str().expect("utf8").to_string()),
            );
            state
                .store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: seat.into(),
                        fields,
                    },
                )
                .expect("seat row");
        }
        let found = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some(carried),
            unfinished: None,
            branch: "wefton/carry-r7".to_string(),
            prev_base: None,
            prev_head: Some(prev_head.clone()),
            prev_ref: None,
            old_head: None,
            old_folder: old_folder.to_str().expect("utf8").to_string(),
            new_folder: new_folder.to_str().expect("utf8").to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: String::new(),
            prev: None,
        };
        state
            .store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([
                        (
                            "projectId".to_string(),
                            JsonValue::String("project_test".into()),
                        ),
                        (
                            "creator".to_string(),
                            JsonValue::String("human:test".into()),
                        ),
                        (
                            "description".to_string(),
                            JsonValue::String("carry the half work".into()),
                        ),
                        (
                            "acceptanceCriteria".to_string(),
                            JsonValue::Array(vec![JsonValue::String("whole".into())]),
                        ),
                        ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                        ("assignee".to_string(), JsonValue::String("w1".into())),
                        (CARRIED_FIELD.to_string(), found.value("w2")),
                    ]),
                },
            )
            .expect("task row");
        root.store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_test".into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let registry_base: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(RaceBase {
            machine: root.clone(),
            project: state.clone(),
        });
        let clock = Arc::new(wefton_process::clock::NativeClock);
        let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
            registry_base,
            clock.clone(),
        ));
        let review = Arc::new(wefton_feature_ports::compose::service_handles(
            &wefton_feature_ports::compose::service_graph(1).expect("graph"),
        ));
        let root_base: Arc<dyn wefton_state_ports::store::StatePorts> = root.clone();
        let tasks = wefton_messages::task_lifecycle::task_lifecycle(base, agents, review, clock)
            .with_report_root(root_base);
        let plan = CarryPlan {
            store: &state.store,
            root_store: &root.store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        let ours = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row")
            .version;
        let rival_row: Arc<Mutex<Option<wefton_state_ports::store::StoredRecord>>> =
            Arc::new(Mutex::new(None));
        let hook_state = state.clone();
        let hook_root = root.clone();
        let rival_found = found.clone();
        let rival_row_write = rival_row.clone();
        wefton_messages::task_lifecycle::arm_post_move_commit_stop(move || {
            // The second run of the same seat, finishing with
            // --without-work: its move already landed (ours, under
            // way), so it restores the branch and records the skip.
            let rival_at = hook_state
                .store
                .get("tasks", "task_test")
                .expect("get")
                .expect("row")
                .version;
            let rival_plan = CarryPlan {
                store: &hook_state.store,
                root_store: &hook_root.store,
                project: "project_test",
                task_id: "task_test",
                seat: "w2",
                without_work: true,
            };
            resume_finished(&rival_plan, &rival_found, rival_at)
                .expect("the same-seat --without-work run finishes");
            let row = hook_state
                .store
                .get("tasks", "task_test")
                .expect("get")
                .expect("row");
            *rival_row_write.lock().expect("stash") = Some(row);
        });
        let moved =
            move_task(&plan, &tasks, "human:test", &found, true, ours).expect("our move lands");
        assert_eq!(
            moved,
            ours + 1,
            "the move returns the version it wrote, not the rival's"
        );
        // Our post-move write stands on the move's own version: the
        // rival took the row first, so it clashes and writes nothing.
        let error = match restore_base(&plan, &found, moved) {
            Ok(version) => write_final(
                &plan,
                final_carried_from_pending(&plan, &found).expect("carried value"),
                version,
            )
            .expect_err("the stale post-move write clashes"),
            Err(error) => error,
        };
        assert!(is_clash(&error), "{error:?}");
        let rival = rival_row.lock().expect("stash").clone().expect("rival ran");
        let now = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row");
        assert_eq!(
            now, rival,
            "our refused post-move write changed nothing of the rival's row"
        );
        let skipped = matches!(
            now.fields.get(CARRIED_FIELD),
            Some(JsonValue::Object(record)) if record.get("state") == Some(&JsonValue::String("skipped".into()))
        );
        assert!(skipped, "the record is the rival's skip, not our carry");
        assert_eq!(
            said(&new_folder, &["rev-parse", "HEAD"]),
            prev_head,
            "the branch stands restored, agreeing with the skipped record"
        );
    }

    #[test]
    fn restore_puts_prev_back_on_our_version() {
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let prev = JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("carried".to_string()),
        )]));
        let (plan, found) = marked_plan(&store, &root_store, Some(prev.clone()));
        let ours = store.get("tasks", "task_test").unwrap().unwrap().version;
        restore_prev_record(&plan, &found, ours);
        let row = store.get("tasks", "task_test").unwrap().unwrap();
        assert_eq!(row.fields.get(CARRIED_FIELD), Some(&prev));
    }

    /// A rival's pending marker for the SAME seat (a re-mark at an
    /// older step): same ends and kind, so only the version tells it
    /// from ours.
    fn same_seat_rival_marker() -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("pending".to_string()),
            ),
            ("from".to_string(), JsonValue::String("w1".to_string())),
            ("to".to_string(), JsonValue::String("w2".to_string())),
            ("kind".to_string(), JsonValue::String("carry".to_string())),
            ("step".to_string(), JsonValue::String("valid".to_string())),
        ]))
    }

    #[test]
    fn restore_on_a_stale_version_keeps_the_same_seat_rival_marker() {
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let (plan, found) = marked_plan(&store, &root_store, None);
        let ours = store.get("tasks", "task_test").unwrap().unwrap().version;
        // A same-seat rival's newer marker (same ends and kind, an
        // older step), then our stale restore: kept whole, never
        // overwritten.
        store
            .update("tasks", "task_test", None, &mut |row| {
                row.fields
                    .insert(CARRIED_FIELD.into(), same_seat_rival_marker());
                Ok(Some(row.clone()))
            })
            .unwrap();
        let rival_at = store.get("tasks", "task_test").unwrap().unwrap().version;
        restore_prev_record(&plan, &found, ours);
        let row = store.get("tasks", "task_test").unwrap().unwrap();
        assert_eq!(row.version, rival_at);
        assert_eq!(
            row.fields.get(CARRIED_FIELD),
            Some(&same_seat_rival_marker())
        );
    }

    #[test]
    fn restore_on_a_stale_version_keeps_the_rival_marker() {
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let (plan, found) = marked_plan(&store, &root_store, None);
        let ours = store.get("tasks", "task_test").unwrap().unwrap().version;
        // A rival's newer marker, then our stale restore: kept whole,
        // never overwritten.
        store
            .update("tasks", "task_test", None, &mut |row| {
                row.fields.insert(CARRIED_FIELD.into(), rival_marker());
                Ok(Some(row.clone()))
            })
            .unwrap();
        let rival_at = store.get("tasks", "task_test").unwrap().unwrap().version;
        restore_prev_record(&plan, &found, ours);
        let row = store.get("tasks", "task_test").unwrap().unwrap();
        assert_eq!(row.version, rival_at);
        assert_eq!(row.fields.get(CARRIED_FIELD), Some(&rival_marker()));
    }

    #[test]
    fn handover_lock_name_stays_in_the_locks_folder() {
        let task = "task_0123456789abcdef0123456789abcdef";
        assert_eq!(
            handover_lock_path(task),
            std::path::PathBuf::from(format!("locks/handover-{task}.lock"))
        );
        // Anything that is not a plain id is hashed: no escape, no
        // collision with a plain name, and stable for the same input.
        for evil in ["../project-x", "a/b", ".hidden", "..", "", "x/y.lock"] {
            let path = handover_lock_path(evil);
            assert_eq!(path.parent().unwrap().as_os_str(), "locks", "{evil}");
            assert_ne!(path, handover_lock_path(task), "{evil}");
            assert_eq!(path, handover_lock_path(evil), "{evil}");
        }
    }
}

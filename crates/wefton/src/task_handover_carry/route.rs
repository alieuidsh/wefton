use super::*;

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
pub(super) fn is_lock_timeout(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout")
}

/// Whether the lock helper refused because this thread already holds
/// the lock (the hand-over's own move seating its seat): the caller
/// already holds it, so it proceeds without taking it again.
pub(super) fn is_lock_reentrant(error: &WeftonError) -> bool {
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
        (Some(found), None) if found.from.is_empty() && found.to == plan.seat => {
            // First assignment, interrupted before the move. Reuse the
            // original marker instead of nesting it inside its own retry.
            let version = move_task(plan, tasks, actor, &found, false, task.version)?;
            die_after("move");
            resume_finished(plan, &found, version)
        }
        (Some(found), Some(now))
            if found.from == now
                && found.to != plan.seat
                && now != plan.seat
                && plan
                    .store
                    .get("agents", &found.to)?
                    .as_ref()
                    .is_some_and(wefton_feature_ports::request::retired) =>
        {
            // The destination retired before the move. The original
            // worker still owns the task and its untouched work. Carry
            // from there, leaving the retired seat's copy alone.
            fresh_handover(plan, tasks, actor, task)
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
pub(super) fn is_clash(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "handover_carry_clash")
}

/// A hand-over whose move already landed (a kill between move and
/// record): the branch already stands, so verify or repair it, write
/// the final record, and print the word. Never moves again.
pub(super) fn resume_finished(
    plan: &CarryPlan,
    found: &Pending,
    version: u64,
) -> Result<(), WeftonError> {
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
    // A recorded skip already has the leader's explicit decision.
    // Revalidating a carry here can never succeed for oversized work.
    if plan.without_work || found.kind == "skipped" {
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
pub(super) fn found_from(plan: &CarryPlan) -> Result<String, WeftonError> {
    let task = plan
        .store
        .get("tasks", plan.task_id)?
        .ok_or_else(|| not_found("task not found"))?;
    read_pending(&task)
        .map(|found| found.from.clone())
        .ok_or_else(clash)
}

/// Best-effort restore that never fails the caller: the failure is
/// said loudly instead.
pub(super) fn restore_branch_quiet(plan: &CarryPlan, found: &Pending) {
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
pub(super) fn restore_base(
    plan: &CarryPlan,
    found: &Pending,
    version: u64,
) -> Result<u64, WeftonError> {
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

#[cfg(test)]
mod tests {
    use super::*;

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

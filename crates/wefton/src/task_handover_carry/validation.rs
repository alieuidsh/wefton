use super::*;

/// Read-only validation: both seats idle, the old work provable, the
/// new seat fit to take it. Refuses name the folder; nothing is
/// written anywhere.
pub(super) fn validate(plan: &CarryPlan, old: &str) -> Result<Validated, WeftonError> {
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

/// The branch stands at the carried commit with a clean tracked
/// tree. Anything else fails loudly; the caller restores.
pub(super) fn verify_clean_at(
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
pub(super) fn check_collisions(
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

pub(super) fn seat_folder(plan: &CarryPlan, seat: &str) -> Option<String> {
    plan.store
        .get("agents", seat)
        .ok()?
        .as_ref()
        .and_then(|agent| text_field(agent, "worktree"))
}

/// The seat's folder is live: it holds a current turn, the runner runs
/// it, or a request is still routed to it.
pub(super) fn seat_occupied(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    seat: &str,
) -> bool {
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

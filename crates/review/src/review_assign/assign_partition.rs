use super::*;

pub(crate) fn partition_scope(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    max_parts_bound: usize,
) -> Result<JsonValue, WeftonError> {
    use crate::review::partition::{FileLines, partition_areas};
    let incomplete = |reason: &str| {
        JsonValue::Object(
            [
                ("complete".into(), JsonValue::Bool(false)),
                ("reason".into(), text(reason)),
                ("areas".into(), JsonValue::Array(Vec::new())),
            ]
            .into(),
        )
    };
    let (project, task) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    let settings = policy(coordinator.state.as_ref(), &project)?;
    let part_lines = unsigned(&settings, "partLines").unwrap_or(1000).max(1);
    let policy_parts = unsigned(&settings, "maxParts")
        .unwrap_or(crate::review::parts::MAX_PARTS as u64)
        .clamp(1, crate::review::parts::MAX_PARTS as u64) as usize;
    // The caller names how many reviewers may take a part now. Zero keeps
    // the policy bound, for a hand capture that does not count seats.
    let max_parts = if max_parts_bound == 0 {
        policy_parts
    } else {
        max_parts_bound.clamp(1, policy_parts)
    };
    let complete = |files: &[FileLines], tip: &str| {
        let paths = JsonValue::Array(files.iter().map(|f| text(&f.path)).collect());
        let mut out = if unsigned(&task.fields, "reviewPartsRevision")
            == unsigned(&task.fields, "reportRevision")
            && string(&task.fields, "reviewPartsOid") == Some(tip)
            && task.fields.contains_key("reviewPartsFiles")
        {
            let Some(JsonValue::Object(parts)) = task.fields.get(crate::review::parts::PARTS_FIELD)
            else {
                return incomplete("review_scope_incomplete");
            };
            if !(2..=crate::review::parts::MAX_PARTS).contains(&parts.len())
                || !wefton_feature_ports::review_freshness::coverage_complete(&task.fields)
                || task.fields.get("reviewPartsFiles") != Some(&paths)
            {
                return incomplete("review_scope_incomplete");
            }
            let areas = parts
                .values()
                .filter_map(super::fields)
                .map(|part| {
                    JsonValue::Object(
                        ["area", "lines", "files"]
                            .into_iter()
                            .filter_map(|key| {
                                part.get(key).map(|value| (key.to_owned(), value.clone()))
                            })
                            .collect(),
                    )
                })
                .collect();
            Fields::from([
                ("complete".into(), JsonValue::Bool(true)),
                ("areas".into(), JsonValue::Array(areas)),
            ])
        } else {
            let JsonValue::Object(out) =
                partition_output(&partition_areas(files, part_lines, max_parts))
            else {
                unreachable!()
            };
            out
        };
        out.insert("changedFiles".into(), paths);
        out.insert("tip".into(), text(tip));
        for key in [
            "reportRevision",
            "assignedBase",
            "base",
            "restackScope",
            "generation",
            "workerGeneration",
            "assignee",
        ] {
            out.insert(
                key.into(),
                task.fields.get(key).cloned().unwrap_or(JsonValue::Null),
            );
        }
        JsonValue::Object(out)
    };
    // A supplied restack scope limits the input to the changed patches.
    if let Some(scope) = task
        .fields
        .get("restackScope")
        .filter(|v| !matches!(v, JsonValue::Null))
    {
        let Some(scope) = wefton_contracts::restack_scope::RestackScope::from_json(scope)
            .filter(|_| super::super::scoped_restack_verdict(&task.fields))
        else {
            return Ok(incomplete("review_scope_incomplete"));
        };
        let files: Vec<_> = scope
            .changed_files
            .into_iter()
            .map(|path| FileLines { path, lines: 1 })
            .collect();
        return Ok(complete(&files, &scope.new_tip));
    }
    let worker_record = match worker(store, &project, &task) {
        Ok(worker) => worker,
        Err(_) => return Ok(partition_output(&[])),
    };
    let Some(worktree) = worker_worktree(&worker_record.fields) else {
        return Ok(partition_output(&[]));
    };
    let whose = super::super::seat_repo_for(coordinator, &project, worktree);
    let base = string(&task.fields, "assignedBase")
        .or_else(|| string(&task.fields, "base"))
        .filter(|s| !s.is_empty());
    let tip = string(&task.fields, "tip")
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            coordinator
                .copies
                ._git
                .as_deref()
                .unwrap_or(coordinator.git.as_ref())
                .head_commit(worktree, &whose)
                .ok()
        });
    let (Some(base), Some(tip)) = (base, tip) else {
        // Legacy tasks without pinned base/tip cannot be partitioned; keep
        // single-review compatibility instead of holding.
        return Ok(partition_output(&[]));
    };
    if [base, tip.as_str()]
        .iter()
        .any(|rev| rev.trim_start().starts_with('-') || rev.chars().any(char::is_control))
    {
        return Ok(incomplete("review_scope_incomplete"));
    }
    if base == tip {
        // Empty tree delta: explicit no-change, single path handles it.
        return Ok(partition_output(&[]));
    }
    // A reported join bound to this tip: the worker's files come from the
    // three ids, never from base..tip (which would charge main's files).
    if super::super::join_scoped(&task.fields) {
        let git = coordinator
            .copies
            ._git
            .as_deref()
            .unwrap_or(coordinator.git.as_ref());
        let argv: Vec<String> = ["rev-list", "--parents", "-n", "1", &tip]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let parents: Vec<String> = match git.run_git(
            worktree,
            &argv,
            &std::collections::BTreeMap::new(),
            None,
            &whose,
        ) {
            Ok(output) if output.exit_code == 0 => {
                let text = match String::from_utf8(output.stdout) {
                    Ok(text) => text,
                    Err(_) => return Ok(incomplete("review_scope_incomplete")),
                };
                let mut words = text.split_whitespace();
                words.next();
                words.map(str::to_string).collect()
            }
            _ => return Ok(incomplete("review_scope_incomplete")),
        };
        if parents.len() != 2 {
            return Ok(incomplete("review_scope_incomplete"));
        }
        // join_scoped binds the row to this tip, so its anchors are live.
        let restack = match task.fields.get("restack") {
            Some(JsonValue::Object(restack)) => Some(restack),
            _ => None,
        };
        let reviewed = restack
            .and_then(|restack| string(restack, "reviewed"))
            .map(str::to_string)
            .unwrap_or_else(|| parents[0].clone());
        let (asked_main, own_base) = match restack {
            Some(restack) => (string(restack, "target"), string(restack, "joinPrev")),
            None => (None, None),
        };
        let derived = wefton_execution_ports::join_scope::derive_join(
            git,
            worktree,
            wefton_execution_ports::join_scope::JoinDerive {
                reviewed: &reviewed,
                asked_main,
                own_base,
                p1: &parents[0],
                p2: &parents[1],
                tip: &tip,
            },
            &whose,
        );
        let Some(files) = derived.files else {
            return Ok(incomplete("review_scope_incomplete"));
        };
        let files: Vec<FileLines> = files
            .into_iter()
            .map(|path| FileLines { path, lines: 1 })
            .collect();
        return Ok(complete(&files, &tip));
    }
    let git = coordinator
        .copies
        ._git
        .as_deref()
        .unwrap_or(coordinator.git.as_ref());
    // The number list a partition counts, through the one door, so replace
    // refs and submodule hiding never change how the work is cut.
    let data = match coordinator.state.filesystem().bound_data_root() {
        Ok(data) => data,
        Err(_) => return Ok(incomplete("review_scope_incomplete")),
    };
    let scoped = match crate::review_repo::ScopedReviewRepo::create_with_git(
        git,
        coordinator.state.filesystem(),
        &data,
        worktree,
    ) {
        Ok(scoped) => scoped,
        Err(_) => return Ok(incomplete("review_scope_incomplete")),
    };
    let output = match scoped.repo().run(
        git,
        &[
            "diff",
            "--numstat",
            "-z",
            "--no-renames",
            "--text",
            base,
            &tip,
            "--",
        ],
        None,
    ) {
        Ok(output) if output.exit_code == 0 => output.stdout,
        _ => return Ok(incomplete("review_scope_incomplete")),
    };
    if (!output.is_empty() && output.last() != Some(&0)) || output.len() > 1_048_576 {
        return Ok(incomplete("review_scope_incomplete"));
    }
    // Parse `added\tdeleted\tpath\0` records. Binary (`-\t-\tpath`) and
    // mode-only (`0\t0\tpath`) changes count as a singleton each. Names are
    // bytes: only text names can be partitioned by name.
    let mut files: Vec<FileLines> = Vec::new();
    let mut dashed: Vec<Vec<u8>> = Vec::new();
    let mut seen_paths = std::collections::BTreeSet::new();
    for record in output.split(|b| *b == 0) {
        if record.is_empty() {
            continue;
        }
        let mut fields = record.split(|b| *b == b'\t');
        let (Some(added), Some(deleted), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Ok(incomplete("review_scope_incomplete"));
        };
        if fields.next().is_some() || path.is_empty() || path.len() > 512 {
            return Ok(incomplete("review_scope_incomplete"));
        }
        let path = match std::str::from_utf8(path) {
            Ok(path) => path,
            Err(_) => return Ok(incomplete("review_scope_incomplete")),
        };
        let (Some(added), Some(deleted)) = (
            std::str::from_utf8(added).ok(),
            std::str::from_utf8(deleted).ok(),
        ) else {
            return Ok(incomplete("review_scope_incomplete"));
        };
        let lines = if added == "-" || deleted == "-" {
            dashed.push(path.as_bytes().to_vec());
            1
        } else {
            let added: u64 = added.parse().unwrap_or(u64::MAX);
            let deleted: u64 = deleted.parse().unwrap_or(u64::MAX);
            if added == u64::MAX || deleted == u64::MAX {
                return Ok(incomplete("review_scope_incomplete"));
            }
            added.saturating_add(deleted).max(1)
        };
        if files.len() >= 5000 || !seen_paths.insert(path) {
            return Ok(incomplete("review_scope_incomplete"));
        }
        files.push(FileLines {
            path: path.to_owned(),
            lines,
        });
    }
    if files.is_empty() {
        return Ok(partition_output(&[]));
    }
    // A `- -` row is a binary file or a count git hides: a `-diff` or
    // `binary` attribute still suppresses numstat under `--text`. A hidden
    // text file must not shrink to one line and move the cuts: judge the
    // content the way the patch does (attributes aside, binary is a zero
    // byte in the first 8,000 bytes), and give up partitioning when any
    // `- -` file is shown as text.
    if !dashed.is_empty() {
        let entries = match scoped.repo().changed(git, base, &tip) {
            Ok(entries) => entries,
            Err(_) => return Ok(incomplete("review_scope_incomplete")),
        };
        let by_path: std::collections::BTreeMap<&[u8], &crate::review_repo::ChangedEntry> = entries
            .iter()
            .map(|entry| (entry.path.as_slice(), entry))
            .collect();
        let mut wanted = Vec::new();
        let mut oids = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for path in &dashed {
            let Some(entry) = by_path.get(path.as_slice()) else {
                return Ok(incomplete("review_scope_incomplete"));
            };
            // A submodule is never shown; a mode-only change always is.
            if entry.is_submodule() {
                continue;
            }
            if entry.old_id == entry.new_id {
                return Ok(incomplete("review_scope_incomplete"));
            }
            wanted.push(*entry);
            for id in [&entry.old_id, &entry.new_id] {
                if id.bytes().any(|byte| byte != b'0') && seen.insert(id.as_str()) {
                    oids.push(id.clone());
                }
            }
        }
        let facts = match scoped.repo().probe(git, &oids) {
            Ok(facts) => facts,
            Err(_) => return Ok(incomplete("review_scope_incomplete")),
        };
        let text: std::collections::BTreeMap<&str, bool> = oids
            .iter()
            .map(String::as_str)
            .zip(facts.iter().map(|fact| fact.text))
            .collect();
        for entry in &wanted {
            let shown = [&entry.old_id, &entry.new_id]
                .into_iter()
                .filter(|id| id.bytes().any(|byte| byte != b'0'))
                .all(|id| text.get(id.as_str()).copied().unwrap_or(false));
            if shown {
                return Ok(incomplete("review_scope_incomplete"));
            }
        }
    }
    // Never infer coverage from a capped summary: cross-check the full
    // name-only count when available.
    if let Some(changed) =
        super::super::changed_files::review_changed_files(git, scoped.repo(), base, &tip)
        && changed.count != files.len()
    {
        return Ok(incomplete("review_scope_incomplete"));
    }
    Ok(complete(&files, &tip))
}

pub(crate) fn assign_partitioned(
    coordinator: &ReviewCoordinator,
    task_id: &str,
    actor: &str,
    assignments: &[JsonValue],
) -> Result<JsonValue, WeftonError> {
    use std::collections::BTreeSet;
    if assignments.len() < 2 || assignments.len() > crate::review::parts::MAX_PARTS {
        return Err(err_with_reason(
            ErrorCode::InvalidInput,
            "partitioned review requires 2-4 parts",
            "review_parts_invalid",
        ));
    }
    struct Part {
        reviewer: String,
        part: String,
        area: String,
        files: Vec<String>,
        lines: u64,
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut seen_parts = BTreeSet::new();
    for assignment in assignments {
        let fields = fields(assignment).ok_or_else(|| {
            err_with_reason(
                ErrorCode::InvalidInput,
                "partition assignment must be an object",
                "review_part_invalid",
            )
        })?;
        let reviewer = string(fields, "reviewer")
            .ok_or_else(|| {
                err_with_reason(
                    ErrorCode::InvalidInput,
                    "partition assignment is missing its reviewer",
                    "reviewer_invalid",
                )
            })?
            .to_owned();
        let part = string(fields, "part")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err_with_reason(
                    ErrorCode::InvalidInput,
                    "partition assignment is missing its part",
                    "review_part_invalid",
                )
            })?
            .to_owned();
        let area = string(fields, "area")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                err_with_reason(
                    ErrorCode::InvalidInput,
                    "partition assignment is missing its area",
                    "review_area_invalid",
                )
            })?
            .to_owned();
        crate::review::parts::validate_part_id(&part)?;
        crate::review::parts::validate_area(&area)?;
        if !seen_parts.insert(part.clone()) {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "duplicate review part id",
                "review_part_duplicate",
            ));
        }
        let files: Vec<String> = match fields.get("files") {
            Some(JsonValue::Array(items)) if items.len() <= 10_000 => items
                .iter()
                .map(|item| match item {
                    JsonValue::String(path)
                        if !path.is_empty()
                            && path.len() <= 512
                            && !path.chars().any(char::is_control) =>
                    {
                        Ok(path.clone())
                    }
                    _ => Err(err_with_reason(
                        ErrorCode::InvalidInput,
                        "invalid review scope file",
                        "review_scope_incomplete",
                    )),
                })
                .collect::<Result<_, _>>()?,
            None => Vec::new(),
            _ => {
                return Err(err_with_reason(
                    ErrorCode::InvalidInput,
                    "review scope cannot be represented",
                    "review_scope_incomplete",
                ));
            }
        };
        let lines = unsigned(fields, "lines").unwrap_or(0);
        parts.push(Part {
            reviewer,
            part,
            area,
            files,
            lines,
        });
    }
    parts.sort_by(|a, b| a.part.cmp(&b.part));
    // Each reviewer must receive the complete scope. A bounded request that
    // cannot represent the list holds rather than silently omitting files.
    if parts.iter().any(|part| {
        part.files.is_empty()
            || super::super::js_string_units(
                &part
                    .files
                    .iter()
                    .map(|file| format!("{file:?}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ) > 6_000
    }) {
        return Err(err_with_reason(
            ErrorCode::InvalidInput,
            "review scope cannot be represented",
            "review_scope_incomplete",
        ));
    }
    // Validate reviewers exist and are eligible before any effects.
    let (project, _) = scope(coordinator, task_id)?;
    let store = coordinator.state.project_store(&project)?;
    let review_guard = review_lock(store, &project)?;
    let project_guard = project_lock(store, &project)?;
    let existing = task(store, &project, task_id)?;
    sender(coordinator, &project, store, actor, &existing)?;
    if wefton_feature_ports::review_freshness::repair_confirmation_pending(&existing.fields)
        || wefton_feature_ports::review_freshness::repair_followup(&existing.fields)
    {
        return Err(super::super::repair_confirm::pending_error());
    }
    require_report(&existing)?;
    let revision = unsigned(&existing.fields, "reportRevision").unwrap_or(1);
    let author = worker(store, &project, &existing)?;
    let cwd = worker_worktree(&author.fields).ok_or_else(|| {
        err_with_reason(
            ErrorCode::NotFound,
            "Review worktree missing",
            "worktree_missing",
        )
    })?;
    let whose = super::super::seat_repo_for(coordinator, &project, cwd);
    let set_oid = match wefton_feature_ports::review_freshness::repair_tip(&existing.fields) {
        Some(tip) => tip.to_owned(),
        None => coordinator
            .copies
            ._git
            .as_deref()
            .unwrap_or(coordinator.git.as_ref())
            .head_commit(cwd, &whose)?,
    };
    // Recompute under both locks. The caller may have waited across a new report.
    let original = fields(&assignments[0]).and_then(|a| a.get("partition"));
    if let Some(captured) = original.and_then(fields)
        && (unsigned(captured, "reportRevision").unwrap_or(1) != revision
            || [
                "assignedBase",
                "base",
                "restackScope",
                "generation",
                "workerGeneration",
                "assignee",
            ]
            .iter()
            .any(|key| {
                captured.get(*key).unwrap_or(&JsonValue::Null)
                    != existing.fields.get(*key).unwrap_or(&JsonValue::Null)
            }))
    {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Review generation changed",
            "review_parts_revision_changed",
        ));
    }
    let mut changed = None;
    if original.is_some()
        || string(&existing.fields, "assignedBase").is_some()
        || string(&existing.fields, "base").is_some()
    {
        let bound = original
            .and_then(fields)
            .and_then(|scope| match scope.get("areas") {
                Some(JsonValue::Array(areas)) => Some(areas.len()),
                _ => None,
            })
            .unwrap_or(0);
        let fresh = partition_scope(coordinator, task_id, bound)?;
        let scope = fields(&fresh);
        if original.is_some_and(|o| o != &fresh)
            || scope.and_then(|s| string(s, "tip")) != Some(&set_oid)
        {
            return Err(crate::review_assign::drift(revision));
        }
        changed = scope.and_then(|s| s.get("changedFiles")).cloned();
        if changed.is_none() {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "Missing review coverage",
                "review_scope_incomplete",
            ));
        }
    }
    if unsigned(&existing.fields, "reviewPartsSuperseded") == Some(revision)
        || string(&existing.fields, "tip").is_some_and(|tip| tip != set_oid)
        || (unsigned(&existing.fields, "reviewPartsRevision") == Some(revision)
            && (unsigned(&existing.fields, "reviewPartsSuperseded") == Some(revision)
                || string(&existing.fields, "reviewPartsOid").is_some_and(|tip| tip != set_oid)))
    {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Review scope changed",
            "review_parts_superseded",
        ));
    }
    let policy = PolicyReview::new(
        coordinator.models.as_ref(),
        &policy(coordinator.state.as_ref(), &project)?,
    )?
    .with_work(store, &author, &existing.id)?;
    let authors = authors(store, &author, &existing)?;
    let held = held_seats(coordinator, &project)?;
    let manifest = (unsigned(&existing.fields, "reviewPartsRevision") == Some(revision))
        .then(|| {
            existing
                .fields
                .get(crate::review::parts::PARTS_FIELD)
                .and_then(fields)
        })
        .flatten();
    let automatic = original.is_some()
        && existing.fields.contains_key("reviewPartsFiles")
        && manifest.is_some()
        && wefton_feature_ports::review_freshness::coverage_complete(&existing.fields);
    let done = existing
        .fields
        .get(crate::review::parts::PART_VERDICTS_FIELD)
        .and_then(fields);
    let mut active = BTreeSet::new();
    for part in &parts {
        let entry = manifest
            .and_then(|entries| entries.get(&part.part))
            .and_then(fields);
        let owner = entry
            .and_then(|entry| string(entry, "reviewer"))
            .filter(|id| !id.is_empty());
        if done.is_some_and(|done| done.contains_key(&part.part)) && manifest.is_some() {
            if owner != Some(part.reviewer.as_str()) {
                return Err(err_with_reason(
                    ErrorCode::Conflict,
                    "Part already settled",
                    "review_parts_conflict",
                ));
            }
            continue;
        }
        if let Some(id) = owner.filter(|id| *id != part.reviewer)
            && (!automatic
                || store.get("agents", id)?.is_some_and(|row| {
                    string(&row.fields, "projectId") == Some(&project)
                        && string(&row.fields, "role") == Some("reviewer")
                        && string(&row.fields, "status") != Some("RETIRED")
                }))
        {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "Part already assigned",
                "review_parts_conflict",
            ));
        }
        if part.reviewer.is_empty() && automatic {
            continue;
        }
        if !active.insert(part.reviewer.as_str()) {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "a reviewer may have only one open part",
                "reviewer_invalid",
            ));
        }
        let candidate = reviewer(store, &project, &existing, &part.reviewer)?;
        let prior_request = entry
            .filter(|_| owner == Some(part.reviewer.as_str()))
            .and_then(|entry| string(entry, "request"));
        let already_queued = if let Some(request) = prior_request.filter(|id| !id.is_empty()) {
            store.get("messages", request)?.is_some_and(|message| {
                string(&message.fields, "project_id") == Some(project.as_str())
                    && string(&message.fields, "task_id") == Some(task_id)
                    && string(&message.fields, "to") == Some(part.reviewer.as_str())
                    && matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if string(body, "kind") == Some("review_request"))
            })
        } else {
            false
        };
        if !already_queued
            && (string(&candidate.fields, "status") != Some("IDLE")
                || !policy.cross_of_all(&authors, &candidate)
                || held(&candidate))
        {
            return Err(err_with_reason(
                ErrorCode::Forbidden,
                "partitioned review requires an idle cross-vendor reviewer",
                "reviewer_invalid",
            ));
        }
    }
    // The report's durable discovery record also lets the runner fill gaps
    // after a reviewer retires. It stays live until this review settles.
    const PENDING: &str = "review-part-dispatch-pending";
    let pending = store.get(PENDING, task_id)?;
    if let Some(row) = &pending
        && (string(&row.fields, "taskId") != Some(task_id)
            || string(&row.fields, "projectId") != Some(&project)
            || unsigned(&row.fields, "reportRevision") != Some(revision)
            || [
                "assignee",
                "workerGeneration",
                "generation",
                "tip",
                "assignedBase",
            ]
            .iter()
            .any(|key| {
                row.fields
                    .get(*key)
                    .is_some_and(|v| Some(v) != existing.fields.get(*key))
            }))
    {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Dispatch generation changed",
            "review_parts_revision_changed",
        ));
    }
    // Mirror the single path: researcher reports carry a source-check focus.
    let researcher_focus = if string(&author.fields, "role") == Some("researcher") {
        Some(
            "Research review: check that every cited source was opened (URL or file:line given and reachable/readable) and that each claim matches its source; list any claim without a source.",
        )
    } else {
        None
    };
    // Persist the complete coverage manifest (areas + files) before any
    // dispatch. An unassigned area remains in the manifest so a verdict
    // for another part cannot settle the whole review early.
    store.update("tasks", task_id, None, &mut |record| {
        // Clear stale verdicts when the revision changed.
        if let Some(stored) = unsigned(&record.fields, "reviewPartsRevision")
            && stored != revision
        {
            record.fields.remove("reviewPartVerdicts");
        }
        let mut manifest = match record.fields.get(crate::review::parts::PARTS_FIELD) {
            Some(JsonValue::Object(existing)) => existing.clone(),
            Some(JsonValue::Null) | None => Fields::new(),
            _ => {
                return Err(err_with_reason(
                    ErrorCode::InvalidInput,
                    "stored review parts are invalid",
                    "review_parts_invalid",
                ));
            }
        };
        let same_revision = unsigned(&record.fields, "reviewPartsRevision") == Some(revision);
        if !same_revision {
            manifest.clear();
            record
                .fields
                .remove(crate::review::parts::PART_VERDICTS_FIELD);
            record.fields.remove("reviewPartsSuperseded");
            record.fields.remove("reviewPartsFiles");
        }
        record
            .fields
            .insert("reviewPartsOid".into(), text(&set_oid));
        if !manifest.is_empty() {
            let valid = manifest.len() == parts.len()
                && parts.iter().all(|part| {
                    let Some(JsonValue::Object(entry)) = manifest.get(&part.part) else {
                        return false;
                    };
                    let expected_files =
                        JsonValue::Array(part.files.iter().map(|file| text(file)).collect());
                    entry.get("area") == Some(&text(&part.area))
                        && if part.files.is_empty() {
                            !entry.contains_key("files") && !entry.contains_key("lines")
                        } else {
                            entry.get("files") == Some(&expected_files)
                                && entry.get("lines") == Some(&number(part.lines))
                        }
                });
            if !valid {
                return Err(err_with_reason(
                    ErrorCode::Conflict,
                    "review parts changed during retry",
                    "review_parts_conflict",
                ));
            }
        } else {
            for part in &parts {
                let mut entry = Fields::new();
                entry.insert("area".into(), text(&part.area));
                entry.insert("reviewer".into(), text(""));
                entry.insert("request".into(), text(""));
                if !part.files.is_empty() {
                    entry.insert(
                        "files".into(),
                        JsonValue::Array(part.files.iter().map(|file| text(file)).collect()),
                    );
                    entry.insert("lines".into(), number(part.lines));
                }
                manifest.insert(part.part.clone(), JsonValue::Object(entry));
            }
        }
        if let Some(paths) = &changed {
            if let Some(JsonValue::Object(first)) = manifest.get_mut(&parts[0].part) {
                first.insert("overall".into(), JsonValue::Bool(true));
            }
            record
                .fields
                .insert("reviewPartsFiles".into(), paths.clone());
        }
        record.fields.insert(
            crate::review::parts::PARTS_FIELD.into(),
            JsonValue::Object(manifest),
        );
        record.fields.insert(
            crate::review::parts::PARTS_REVISION_FIELD.into(),
            number(revision),
        );
        if changed.is_some()
            && !wefton_feature_ports::review_freshness::coverage_complete(&record.fields)
        {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "Incomplete review coverage",
                "review_scope_incomplete",
            ));
        }
        Ok(None)
    })?;
    project_guard.release()?;
    drop(review_guard);
    // Assign each part sequentially. Each `assign` sends its own review
    // request after the complete manifest already exists.
    let mut requests: Vec<JsonValue> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let current = task(store, &project, task_id)?;
        if unsigned(&current.fields, "reportRevision") != Some(revision) {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "review report revision changed",
                "review_parts_revision_changed",
            ));
        }
        if part.reviewer.is_empty()
            || crate::review::parts::has_verdict(&current.fields, &part.part)
        {
            continue;
        }
        let existing = match current.fields.get(crate::review::parts::PARTS_FIELD) {
            Some(JsonValue::Object(entries)) => match entries.get(&part.part) {
                Some(JsonValue::Object(entry)) => Some(entry),
                _ => None,
            },
            _ => None,
        };
        if let Some(entry) = existing
            && let (Some(reviewer), Some(request)) =
                (string(entry, "reviewer"), string(entry, "request"))
            && reviewer == part.reviewer
            && !request.is_empty()
            && store.get("messages", request)?.is_some_and(|message| {
                string(&message.fields, "project_id") == Some(project.as_str())
                    && string(&message.fields, "task_id") == Some(task_id)
                    && string(&message.fields, "to") == Some(reviewer)
                    && matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if string(body, "kind") == Some("review_request"))
            })
        {
            if original.is_some() {
                announce_part(
                    coordinator,
                    store,
                    &current,
                    &author.id,
                    reviewer,
                    request,
                    index + 1,
                    parts.len(),
                )?;
            }
            coordinator.agents.queue_review_request(&project, task_id, reviewer, request, actor)?;
            requests.push(JsonValue::Object(
                [
                    ("part".into(), text(&part.part)),
                    ("area".into(), text(&part.area)),
                    ("reviewer".into(), text(reviewer)),
                    ("request".into(), text(request)),
                ]
                .into(),
            ));
            continue;
        }
        let mut focus = format!(
            "Part {} area {} (files: {}). Review only this scope; cut at file boundaries.",
            part.part,
            part.area,
            part.files
                .iter()
                .map(|file| format!("{file:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if index == 0 {
            focus.push_str(
                " Also perform the overall review of shared interfaces and end-to-end acceptance.",
            );
        }
        if let Some(research) = researcher_focus {
            focus = format!("{research} {focus}");
        }
        let outcome = assign_inner(
            coordinator,
            &AssignRequest {
                task_id: task_id.into(),
                actor: actor.into(),
                reviewer_agent_id: part.reviewer.clone(),
                focus: Some(focus),
                override_diversity: false,
                exact_reviewer: false,
                audit_of: None,
            },
            Some(&AssignmentPart {
                part: &part.part,
                area: &part.area,
                files: &part.files,
                lines: part.lines,
                revision,
            }),
        )?;
        let JsonValue::Object(assigned) = &outcome.task else {
            return Err(err_with_reason(
                ErrorCode::IntegrityFailure,
                "partition assignment produced no task",
                "review_run_binding_unconfirmed",
            ));
        };
        let reviewer = string(assigned, "reviewerAgentId").unwrap_or(&part.reviewer);
        let request = string(assigned, "reviewRequestMessageId").ok_or_else(|| {
            err_with_reason(
                ErrorCode::IntegrityFailure,
                "partition assignment produced no request",
                "review_run_binding_unconfirmed",
            )
        })?;
        #[cfg(feature = "test-runtime")]
        if index == 0 && coordinator.auto_part_fault.as_deref() == Some("before_queue") {
            return Err(err_with_reason(
                ErrorCode::IoError,
                "injected auto review dispatch failure",
                "test_auto_review_fault",
            ));
        }
        // The request is already bound. Deliver the idempotent notice before
        // queueing, since recovery treats a queued run as dispatched.
        if original.is_some() {
            announce_part(
                coordinator,
                store,
                &current,
                &author.id,
                reviewer,
                request,
                index + 1,
                parts.len(),
            )?;
        }
        #[cfg(feature = "test-runtime")]
        if index == 0 && coordinator.auto_part_fault.as_deref() == Some("notice_checkpoint") {
            let bound = store.get("tasks", task_id)?.is_some_and(|task| {
                matches!(task.fields.get(crate::review::parts::PARTS_FIELD), Some(JsonValue::Object(parts))
                    if matches!(parts.get(&part.part), Some(JsonValue::Object(entry))
                        if string(entry, "request") == Some(request)))
            });
            if !bound
                || store
                    .get("messages", &format!("review-part-assigned:{request}"))?
                    .is_none()
            {
                return Err(err_with_reason(
                    ErrorCode::IoError,
                    "partition notice or binding missing before queue",
                    "test_auto_review_fault",
                ));
            }
        }
        coordinator
            .agents
            .queue_review_request(&project, task_id, reviewer, request, actor)?;
        requests.push(JsonValue::Object(
            [
                ("part".into(), text(&part.part)),
                ("area".into(), text(&part.area)),
                ("reviewer".into(), text(reviewer)),
                ("request".into(), text(request)),
            ]
            .into(),
        ));
        #[cfg(feature = "test-runtime")]
        if index == 0 && coordinator.auto_part_fault.as_deref() == Some("after_queue") {
            return Err(err_with_reason(
                ErrorCode::IoError,
                "injected auto review dispatch failure",
                "test_auto_review_fault",
            ));
        }
    }
    // A direct assignment without verified automatic scope uses the
    // marker only to recover dispatch. Automatic parts keep it until verdict.
    if original.is_none()
        && let Some(pending) = pending
    {
        let cleanup_guard = project_lock(store, &project)?;
        store.delete(PENDING, task_id, Some(pending.version))?;
        cleanup_guard.release()?;
    }
    let latest = task(store, &project, task_id)?;
    let mut out = wire(&latest);
    if let JsonValue::Object(fields) = &mut out {
        fields.insert("assignedParts".into(), JsonValue::Array(requests));
        fields.insert(
            "reason".into(),
            JsonValue::String("review_parts_assigned".into()),
        );
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn announce_part(
    coordinator: &ReviewCoordinator,
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    author: &str,
    reviewer: &str,
    request: &str,
    position: usize,
    total: usize,
) -> Result<(), WeftonError> {
    let project = string(&task.fields, "projectId").ok_or_else(|| {
        err_with_reason(
            ErrorCode::IntegrityFailure,
            "Missing project",
            "review_task_scope",
        )
    })?;
    let Some(leader) = coordinator.agents.current_leader(project)? else {
        return Ok(());
    };
    let seat = store.get("agents", reviewer)?;
    let name = seat
        .as_ref()
        .and_then(|seat| string(&seat.fields, "name"))
        .unwrap_or(reviewer);
    tell_followups(
        coordinator,
        store,
        task,
        (author, &leader),
        format!("review-part-assigned:{request}"),
        &format!(
            "Review of task {}: part {position} of {total} with {name} / 任務 {} 的第 {position}/{total} 部分由 {name} 審查",
            task.id, task.id,
        ),
    )
}

pub(super) fn partition_output(parts: &[crate::review::partition::AreaPart]) -> JsonValue {
    let areas: Vec<JsonValue> = parts
        .iter()
        .map(|part| {
            JsonValue::Object(
                [
                    ("area".into(), text(&part.area)),
                    ("lines".into(), number(part.lines)),
                    (
                        "files".into(),
                        JsonValue::Array(part.files.iter().map(|file| text(file)).collect()),
                    ),
                ]
                .into(),
            )
        })
        .collect();
    JsonValue::Object(
        [
            ("complete".into(), JsonValue::Bool(true)),
            ("areas".into(), JsonValue::Array(areas)),
        ]
        .into(),
    )
}

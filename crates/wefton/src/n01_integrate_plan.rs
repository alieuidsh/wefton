//! Planning for `review integrate --json`.
//!
//! Reconciles missed queue admissions, measures each ready row's whole
//! reviewed delta, forecasts conflicts with Git, applies the pure batch
//! selection from `review-rules`, and persists the planned batch. A row
//! that conflicts with current main on its own is sent back to its
//! original worker for restack instead of blocking the batch.

use std::collections::BTreeMap;

use wefton_cli::cli_output::ExitCode;
use wefton_execution_ports::join_scope::parse_merge_tree_output;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::integration::{QueueCandidate, select_prefix};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use super::super::{Git, Repo, private_import, repo_unavailable};
use super::{Request, hold_body, refusal, strings_field, text_field, u64_field};

pub(super) struct Ready {
    #[allow(dead_code)]
    pub task: StoredRecord,
    pub task_id: String,
    pub base: String,
    pub tip: String,
    pub priority: bool,
    pub sequence: u64,
    pub lines: u64,
    pub singleton: bool,
    #[allow(dead_code)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
struct DeferredEntry {
    task: String,
    reason: String,
    against: Option<String>,
    /// Why a mismatch happened, when the source named it (for example the
    /// worker's commit moved past the reviewed one): the cure differs.
    cause: Option<String>,
}

impl DeferredEntry {
    fn to_json(&self) -> JsonValue {
        let mut item = BTreeMap::new();
        item.insert("task".into(), JsonValue::String(self.task.clone()));
        item.insert("reason".into(), JsonValue::String(self.reason.clone()));
        if let Some(against) = &self.against {
            item.insert("against".into(), JsonValue::String(against.clone()));
        }
        if let Some(cause) = &self.cause {
            item.insert("cause".into(), JsonValue::String(cause.clone()));
        }
        JsonValue::Object(item)
    }
}

#[derive(Debug, Clone)]
struct ProtectedLarge {
    task_id: String,
    base: String,
    tip: String,
    clean_on_main: bool,
}

/// Read-only view of the store for snapshot checks.
///
/// `ReadOnly` hands out owned records and file-level import handles, but
/// never a `StorePort`, `FilesystemPort`, audit, or credential handle, so a
/// store write (`commit_batch`, `insert`, `update`, `delete`, enqueue,
/// priority, or batch-field marks) inside `current()` and the other
/// read-path helpers below does not compile. Only `plan` and (for owners)
/// `status` reconcile the queue, inside their own command transaction.
///
/// The type lives in the private `ro` module with a private `state` field,
/// so plan code cannot reach the inner state at all: even `ro.state` does
/// not compile outside `ro`.
pub(super) use ro::ReadOnly;

mod ro {
    use super::super::repo_unavailable;
    use super::private_import;
    use wefton_foundation::core_error::WeftonError;
    use wefton_state_ports::store::{StatePorts, StoredRecord};

    pub(in super::super) struct ReadOnly<'a> {
        state: &'a dyn StatePorts,
    }

    impl<'a> ReadOnly<'a> {
        pub(in super::super) fn new(state: &'a dyn StatePorts) -> Self {
            Self { state }
        }

        pub(in super::super) fn project_row(
            &self,
            project: &str,
        ) -> Result<StoredRecord, WeftonError> {
            self.state
                .store()
                .get("projects", project)
                .map_err(|_| repo_unavailable())?
                .ok_or_else(repo_unavailable)
        }

        pub(in super::super) fn get(
            &self,
            project: &str,
            collection: &str,
            id: &str,
        ) -> Result<Option<StoredRecord>, WeftonError> {
            self.state
                .project_store(project)
                .map_err(|_| repo_unavailable())?
                .get(collection, id)
                .map_err(|_| repo_unavailable())
        }

        pub(in super::super) fn list_page(
            &self,
            project: &str,
            collection: &str,
            cursor: &str,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.state
                .project_store(project)
                .map_err(|_| repo_unavailable())?
                .list_page(collection, cursor, 128)
                .map_err(|_| repo_unavailable())
        }

        pub(in super::super) fn queue_task_ids(
            &self,
            project: &str,
        ) -> Result<std::collections::BTreeSet<String>, WeftonError> {
            Ok(
                wefton_review::integration_queue::queue_rows(self.state, project)
                    .map_err(|_| repo_unavailable())?
                    .into_iter()
                    .map(|row| row.task)
                    .collect(),
            )
        }

        pub(in super::super) fn queue_generation(&self, project: &str) -> Result<u64, WeftonError> {
            Ok(
                wefton_review::integration_queue::queue_meta(self.state, project)
                    .map_err(|_| repo_unavailable())?
                    .generation,
            )
        }

        pub(in super::super) fn queue_snapshot_rows(
            &self,
            project: &str,
        ) -> Result<Vec<String>, WeftonError> {
            Ok(
                wefton_review::integration_queue::queue_rows(self.state, project)
                    .map_err(|_| repo_unavailable())?
                    .into_iter()
                    .map(|q| format!("{}:{}:{}", q.task, q.sequence, q.priority))
                    .collect(),
            )
        }

        pub(in super::super) fn import_source(
            &self,
            project: &StoredRecord,
            task: &StoredRecord,
            branch: &str,
            expected: &str,
            tip: &str,
        ) -> Result<private_import::Source, WeftonError> {
            // Planning carries no acting principal; the exact
            // retry names the human placeholder (this caller discards errors).
            private_import::Source::open(self.state, project, task, branch, expected, tip, None)
        }
    }
}

fn is_oid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn load_task(
    ro: &ReadOnly,
    project: &str,
    task_id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    ro.get(project, "tasks", task_id)
}

fn fresh_reviewed(task: &StoredRecord) -> Option<String> {
    let tip = text_field(task, "tip")?.to_string();
    let freshness = wefton_feature_ports::review_freshness::compare(&task.fields, Some(&tip));
    let review = wefton_feature_ports::review_freshness::selected_pass(&task.fields)?;
    if freshness.state() == "fresh"
        && matches!(review.get("id"),Some(JsonValue::String(id)) if !id.trim().is_empty())
    {
        Some(tip)
    } else {
        None
    }
}

pub(super) fn promotion_evidence(task: &StoredRecord) -> Option<JsonValue> {
    if fresh_reviewed(task).is_some() {
        return wefton_feature_ports::review_freshness::selected_pass(&task.fields)?
            .get("id")
            .cloned();
    }
    // An explicit waiver names its author and reason, so it wins over a
    // policy skip when both cover the present report. A waiver written
    // in the audit with a reason counts for the promotion of exactly
    // the revision it was given for.
    if let Some((by, reason)) =
        wefton_feature_ports::messages::review_waiver_for_current(&task.fields)
    {
        return Some(JsonValue::Object(BTreeMap::from([(
            "notReviewed".into(),
            JsonValue::String(format!("waived by {by}: {reason}")),
        )])));
    }
    if let Some(reason) = wefton_feature_ports::messages::delivered_review_skip(&task.fields) {
        return Some(JsonValue::Object(BTreeMap::from([(
            "notReviewed".into(),
            JsonValue::String(reason.into()),
        )])));
    }
    None
}

fn promotion_tip(task: &StoredRecord) -> Option<String> {
    promotion_evidence(task)?;
    text_field(task, "tip")
        .filter(|tip| is_oid(tip))
        .map(str::to_owned)
}

fn report_promoted(
    ro: &ReadOnly,
    project: &str,
    repo: &Repo,
    git: &Git<'_>,
    task: &StoredRecord,
    current_main: &str,
) -> Result<bool, WeftonError> {
    wefton_feature_ports::main_ref::report_promoted_on_current_main(
        task,
        current_main,
        |id| ro.get(project, "integration-batches", id),
        |a, b| Ok(git.ok(&repo.path, &["merge-base", "--is-ancestor", a, b])),
    )
}

/// A fresh PASS missing its queue row makes the snapshot stale. Only planning
/// and owner status repair the queue.
fn has_unqueued_passed_task(
    ro: &ReadOnly,
    project: &str,
    repo: &Repo,
    git: &Git<'_>,
    current_main: &str,
) -> Result<bool, WeftonError> {
    let queued = ro.queue_task_ids(project)?;
    let mut cursor = String::new();
    loop {
        let page = ro.list_page(project, "tasks", &cursor)?;
        let Some(last) = page.last() else { break };
        cursor.clone_from(&last.id);
        for task in page.iter().filter(|row| {
            wefton_feature_ports::task_wait::delivery_task(row)
                && text_field(row, "projectId") == Some(project)
        }) {
            // Same eligibility as queue admission (including the reported
            // restack exclusion); freshness is additionally required here.
            let promoted = report_promoted(ro, project, repo, git, task, current_main)?;
            if !wefton_review::integration_queue::admission_eligible_on_main(
                task, project, promoted,
            ) {
                continue;
            }
            if promotion_tip(task).is_none() {
                continue;
            }
            if !queued.contains(&task.id) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Enqueue every freshly passed row that has no queue row yet. This is
/// the recovery half of queue admission: the record path enqueues at
/// PASS, and planning repairs any missed write.
pub(super) fn reconcile_queue(state: &dyn StatePorts, project: &str) -> Result<(), WeftonError> {
    let store = state
        .project_store(project)
        .map_err(|_| repo_unavailable())?;
    let main = crate::project_main::resolve_for_project(state.store(), project)?;
    let mut cursor = String::new();
    loop {
        let page = store.list_page("tasks", &cursor, 128)?;
        let Some(last) = page.last() else { break };
        cursor.clone_from(&last.id);
        for task in page.iter().filter(|row| {
            wefton_feature_ports::task_wait::delivery_task(row)
                && text_field(row, "projectId") == Some(project)
        }) {
            // Same eligibility as queue admission (including the reported
            // restack exclusion); freshness is additionally required here.
            let promoted = if let Some((path, resolved, whose)) = &main {
                wefton_feature_ports::main_ref::report_promoted_on_current_main(
                    task,
                    &resolved.oid,
                    |id| store.get("integration-batches", id),
                    |a, b| crate::project_main::commit_is_ancestor(path, a, b, whose),
                )?
            } else {
                false
            };
            if !wefton_review::integration_queue::admission_eligible_on_main(
                task, project, promoted,
            ) {
                continue;
            }
            if promotion_tip(task).is_none() {
                continue;
            }
            wefton_review::integration_queue::enqueue_under_project_lock(
                state, project, &task.id, promoted,
            )?;
        }
    }
    Ok(())
}

fn worker_branch(
    ro: &ReadOnly,
    project: &str,
    task: &StoredRecord,
    expected_base: &str,
) -> Result<(String, private_import::Source), WeftonError> {
    let assignee = text_field(task, "assignee").ok_or_else(|| {
        refusal(
            "measure_unavailable",
            "Queued row has no worker to import from.",
            "佇列列沒有可匯入的工人。",
        )
    })?;
    let agent = ro.get(project, "agents", assignee)?.ok_or_else(|| {
        refusal(
            "measure_unavailable",
            "Queued row worker is unavailable.",
            "佇列列的工人無法使用。",
        )
    })?;
    let name = text_field(&agent, "name").ok_or_else(|| {
        refusal(
            "measure_unavailable",
            "Queued row worker is unavailable.",
            "佇列列的工人無法使用。",
        )
    })?;
    let branch = wefton_projects::worktree_alloc::seat_branch_ref(
        text_field(&agent, "branch"),
        Some(name),
        project,
    )
    .map_err(|_| repo_unavailable())?;
    let tip = text_field(task, "tip").ok_or_else(|| {
        refusal(
            "measure_unavailable",
            "Queued row has no reported tip.",
            "佇列列沒有回報的尖端。",
        )
    })?;
    let project_row = ro.project_row(project)?;
    // The private source binds the agent's allocation base; a restacked
    // row's pinned base may be newer (its verified restack target). The
    // import still packs from the row's own pinned base.
    let _ = expected_base;
    let agent_base = text_field(&agent, "base").ok_or_else(|| {
        refusal(
            "measure_unavailable",
            "Queued row worker is unavailable.",
            "佇列列的工人無法使用。",
        )
    })?;
    let source = ro.import_source(&project_row, task, &branch, agent_base, tip)?;
    Ok((branch, source))
}

fn measure_range(
    repo: &Repo,
    git: &Git<'_>,
    base: &str,
    tip: &str,
) -> Result<(u64, bool, Vec<String>), WeftonError> {
    if !git.ok(&repo.path, &["merge-base", "--is-ancestor", base, tip]) {
        return Err(refusal(
            "measure_unavailable",
            "Reviewed tip does not descend from its pinned base.",
            "審查尖端不是固定基準的後代。",
        ));
    }
    let out = git
        .run(
            &repo.path,
            &[
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--text",
                base,
                tip,
                "--",
            ],
        )
        .map_err(|_| repo_unavailable())?;
    if out.exit_code != 0 {
        return Err(refusal(
            "measure_unavailable",
            "Could not measure the reviewed change.",
            "無法測量審查變更。",
        ));
    }
    let mut lines: u64 = 0;
    let mut singleton = false;
    let mut files = Vec::new();
    for entry in out.stdout.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        // A numstat record is `<added>\t<deleted>\t<path>`; only the two
        // counts must be UTF-8. The path is raw bytes, quoted the way git
        // does, so a non-UTF-8 name never wedges the measurement.
        let mut parts = entry.splitn(3, |byte| *byte == b'\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(refusal(
                "measure_unavailable",
                "Could not measure the reviewed change.",
                "無法測量審查變更。",
            ));
        };
        let added = std::str::from_utf8(added).map_err(|_| {
            refusal(
                "measure_unavailable",
                "Could not measure the reviewed change.",
                "無法測量審查變更。",
            )
        })?;
        let deleted = std::str::from_utf8(deleted).map_err(|_| {
            refusal(
                "measure_unavailable",
                "Could not measure the reviewed change.",
                "無法測量審查變更。",
            )
        })?;
        files.push(wefton_foundation::git_path::quote_lossless(path));
        if added == "-" || deleted == "-" || (added == "0" && deleted == "0") {
            singleton = true;
            lines = lines.saturating_add(1);
            continue;
        }
        let added: u64 = added.parse().map_err(|_| {
            refusal(
                "measure_unavailable",
                "Could not measure the reviewed change.",
                "無法測量審查變更。",
            )
        })?;
        let deleted: u64 = deleted.parse().map_err(|_| {
            refusal(
                "measure_unavailable",
                "Could not measure the reviewed change.",
                "無法測量審查變更。",
            )
        })?;
        lines = lines
            .checked_add(added)
            .and_then(|v| v.checked_add(deleted))
            .ok_or_else(|| {
                refusal(
                    "measure_unavailable",
                    "Reviewed change is too large to measure.",
                    "審查變更過大，無法測量。",
                )
            })?;
    }
    Ok((lines, singleton, files))
}

/// Measure one ready row: import its private objects, then sum the
/// complete net diff. Returns (lines, singleton, files).
fn measure(
    ro: &ReadOnly,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    task: &StoredRecord,
) -> Result<(u64, bool, Vec<String>), WeftonError> {
    let project = &project_row.id;
    let base = text_field(task, "assignedBase")
        .filter(|oid| is_oid(oid))
        .ok_or_else(|| {
            refusal(
                "measure_base_unknown",
                "Queued row has no pinned assignment base.",
                "佇列列沒有固定的指派基準。",
            )
        })?;
    let tip = text_field(task, "tip")
        .filter(|oid| is_oid(oid))
        .ok_or_else(|| {
            refusal(
                "measure_unavailable",
                "Queued row has no reported tip.",
                "佇列列沒有回報的尖端。",
            )
        })?;
    let (_branch, source) = worker_branch(ro, project, task, base)?;
    source.import(git, &repo.path, tip, base)?;
    measure_range(repo, git, base, tip)
}

/// Whether `side` holds the commit `base` in its history.
pub(super) fn holds(dir: &std::path::Path, git: &Git<'_>, base: &str, side: &str) -> bool {
    git.ok(dir, &["merge-base", "--is-ancestor", base, side])
}

/// The commit where `ours` and `theirs` parted, when there is exactly one. Two
/// lines that were merged into each other have several, and then only git's own
/// merge of the two is an answer.
pub(super) fn parted(
    dir: &std::path::Path,
    git: &Git<'_>,
    ours: &str,
    theirs: &str,
) -> Option<String> {
    git.stdout(dir, &["merge-base", "--all", ours, theirs])
        .filter(|only| is_oid(only))
}

/// Extract the one-line merge-driver conflict note from git stderr, if present.
fn extract_merge_driver_note(stderr: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .find(|line| line.contains(wefton_process::git_drivers::MERGE_DRIVER_CONFLICT_MARKER))
        .map(|line| line.trim().to_owned())
}

/// What git makes of `theirs` on top of `ours`. Not clean and no conflict in
/// the answer: git cannot decide it from the two histories.
pub(in super::super) struct Merged {
    pub tree: String,
    pub clean: bool,
    /// The whole answer: the tree, then one record per conflicting stage.
    pub answer: Vec<u8>,
    /// Optional one-line explanation when a neutralized merge driver left an
    /// ordinary conflict.
    pub merge_driver_note: Option<String>,
}

/// THE merge of approved work, without touching a ref or a folder. Git gets the
/// two real commits and finds the base by itself, a virtual one when the two
/// were merged into each other. Only when `ours` does not hold the pinned
/// `base` (main was set back) that base is used instead, and never when git
/// sees more than one: then the work has to merge main once more. `None` when
/// git cannot say.
pub(super) fn merge_tree(
    dir: &std::path::Path,
    git: &Git<'_>,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<Option<Merged>, WeftonError> {
    if holds(dir, git, base, ours) {
        return ask(dir, git, ours, theirs);
    }
    if parted(dir, git, ours, theirs).is_none() {
        return Ok(Some(Merged {
            tree: String::new(),
            clean: false,
            answer: Vec::new(),
            merge_driver_note: None,
        }));
    }
    replay(dir, git, base, ours, theirs)
}

/// What the step from `base` to `theirs` makes of `ours`. For a caller that
/// knows the step exactly and must leave the histories out of it.
pub(in super::super) fn replay(
    dir: &std::path::Path,
    git: &Git<'_>,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<Option<Merged>, WeftonError> {
    // Two commits with the trees of both sides and `base` as their one parent:
    // git before 2.40 has no `--merge-base` option.
    let side = |side: &str| {
        let tree = format!("{side}^{{tree}}");
        let args = [
            "-c",
            "user.name=Wefton",
            "-c",
            "user.email=wefton@localhost",
            "commit-tree",
            &tree,
            "-p",
            base,
            "-m",
            "wefton-forecast",
        ];
        git.stdout(dir, &args).filter(|oid| is_oid(oid))
    };
    let (Some(ours), Some(theirs)) = (side(ours), side(theirs)) else {
        return Ok(None);
    };
    ask(dir, git, &ours, &theirs)
}

fn ask(
    dir: &std::path::Path,
    git: &Git<'_>,
    ours: &str,
    theirs: &str,
) -> Result<Option<Merged>, WeftonError> {
    let out = git.run(dir, &["merge-tree", "--write-tree", "-z", ours, theirs])?;
    let (Some(tree), 0 | 1) = (parse_merge_tree_output(&out.stdout).0, out.exit_code) else {
        return Ok(None);
    };
    Ok(Some(Merged {
        tree,
        clean: out.exit_code == 0,
        answer: out.stdout,
        merge_driver_note: extract_merge_driver_note(&out.stderr),
    }))
}

fn forecast_unavailable() -> WeftonError {
    refusal(
        "prediction_unavailable",
        "Conflict forecast is unavailable.",
        "衝突預測無法使用。",
    )
}

/// Merge `ours` and `theirs` from `base` with `git merge-tree`.
/// Returns `Ok(Some(tree_oid))` on clean merge, `Ok(None)` on verified content
/// conflict, and `Err(prediction_unavailable)` on any indeterminate outcome.
fn merge_tree_probe(
    repo: &Repo,
    git: &Git<'_>,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<Option<String>, WeftonError> {
    let merged =
        merge_tree(&repo.path, git, base, ours, theirs)?.ok_or_else(forecast_unavailable)?;
    Ok(merged.clean.then_some(merged.tree))
}

/// True when `tip` conflicts with `main` on its own (Git merge-tree).
/// Indeterminate outcomes hold planning rather than guessing.
fn conflicts_with_main(
    repo: &Repo,
    git: &Git<'_>,
    base: &str,
    main: &str,
    tip: &str,
) -> Result<bool, WeftonError> {
    if merge_tree_probe(repo, git, base, main, tip)?.is_some() {
        return Ok(false);
    }
    // The probe conflicts, but a tip that already contains main lands as
    // a fast-forward: a stale-base phantom, not a real conflict.
    if git.ok(&repo.path, &["merge-base", "--is-ancestor", main, tip]) {
        return Ok(false);
    }
    Ok(true)
}

/// Every conflicting path between `tip` and `main`, plus a count of
/// records too broken to name: names are raw bytes, quoted the way git
/// does, so a newline or a non-UTF-8 name is never dropped. `None` when
/// the merge is clean. Indeterminate outcomes hold planning rather than
/// guessing.
pub(super) fn conflict_files_with_main(
    repo: &Repo,
    git: &Git<'_>,
    base: &str,
    main: &str,
    tip: &str,
) -> Result<Option<(Vec<String>, usize)>, WeftonError> {
    let merged = merge_tree(&repo.path, git, base, main, tip)?.ok_or_else(forecast_unavailable)?;
    let (_, files, unnamed) = parse_merge_tree_output(&merged.answer);
    Ok((!merged.clean).then_some((files, unnamed)))
}

/// Simulate applying `tip` (with `row_base`) onto `parent_commit` without
/// touching any ref, returning a temporary commit OID or `None` on conflict.
fn simulate_apply(
    repo: &Repo,
    git: &Git<'_>,
    parent_commit: &str,
    row_base: &str,
    row_tip: &str,
) -> Result<Option<String>, WeftonError> {
    let Some(tree) = merge_tree_probe(repo, git, row_base, parent_commit, row_tip)? else {
        return Ok(None);
    };
    let out = git
        .run(
            &repo.path,
            &[
                "-c",
                "user.name=Wefton",
                "-c",
                "user.email=wefton@localhost",
                "commit-tree",
                &tree,
                "-p",
                parent_commit,
                "-m",
                "wefton-forecast",
            ],
        )
        .map_err(|_| repo_unavailable())?;
    let commit = String::from_utf8(out.stdout)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|oid| out.exit_code == 0 && is_oid(oid))
        .ok_or_else(forecast_unavailable)?;
    Ok(Some(commit))
}

/// True when applying `cand_tip` onto `main` would cause a merge conflict for
/// `large_tip` (measured from `large_base`).
fn conflicts_with_protected(
    repo: &Repo,
    git: &Git<'_>,
    main: &str,
    cand_base: &str,
    cand_tip: &str,
    large_base: &str,
    large_tip: &str,
) -> Result<bool, WeftonError> {
    let Some(proposed) = simulate_apply(repo, git, main, cand_base, cand_tip)? else {
        return Ok(true);
    };
    Ok(merge_tree_probe(repo, git, large_base, &proposed, large_tip)?.is_none())
}

fn is_reserved_large(task: &StoredRecord, budget: u64) -> bool {
    if matches!(task.fields.get("largeWork"), Some(JsonValue::Bool(true)))
        || matches!(
            task.fields.get("protectedLarge"),
            Some(JsonValue::Bool(true))
        )
    {
        return true;
    }
    u64_field(task, "estimatedLines").is_some_and(|est| budget > 0 && est > budget)
}

/// Import a live worker's committed checkpoint (never uncommitted files) into
/// `repo.path` and return its committed OID if it advances past `base`.
fn import_inflight_tip(
    ro: &ReadOnly,
    project: &str,
    repo: &Repo,
    git: &Git<'_>,
    task: &StoredRecord,
    base: &str,
) -> Option<String> {
    let assignee = text_field(task, "assignee")?;
    let agent = ro.get(project, "agents", assignee).ok()??;
    let name = text_field(&agent, "name")?;
    let reference = wefton_projects::worktree_alloc::seat_branch_ref(
        text_field(&agent, "branch"),
        Some(name),
        project,
    )
    .ok()?;
    let project_row = ro.project_row(project).ok()?;
    let source = ro
        .import_source(
            &project_row,
            task,
            &reference,
            text_field(&agent, "base")?,
            "",
        )
        .ok()?;
    let head = source.tip(&reference).ok()?;
    if head == base {
        return Some(head);
    }
    source.import(git, &repo.path, &head, base).ok()?;
    source.check(&reference, &head).ok()?;
    git.ok(&repo.path, &["merge-base", "--is-ancestor", base, &head])
        .then_some(head)
}

/// Scan in-flight tasks for large work that must be protected during planning.
/// Returns `(protected_rows, unknown_tip_task_ids)`.
fn scan_protected_large(
    ro: &ReadOnly,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    budget: u64,
    current_main: &str,
) -> Result<(Vec<ProtectedLarge>, Vec<String>), WeftonError> {
    let project = &project_row.id;
    let mut protected = Vec::new();
    let mut unknown_tip = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = ro.list_page(project, "tasks", &cursor)?;
        let Some(last) = page.last() else { break };
        cursor.clone_from(&last.id);
        for task in page.iter().filter(|row| {
            wefton_feature_ports::task_wait::delivery_task(row)
                && text_field(row, "projectId") == Some(project)
        }) {
            if report_promoted(ro, project, repo, git, task, current_main)?
                || task.fields.contains_key("resolutionBatch")
            {
                continue;
            }
            let state_name = text_field(task, "state").unwrap_or("");
            if matches!(state_name, "DONE" | "CLOSED" | "CANCELLED" | "ARCHIVED") {
                continue;
            }
            // A freshly PASSed REPORTED task is already a merge-queue candidate,
            // not in-flight work.
            if state_name == "REPORTED" && promotion_tip(task).is_some() {
                continue;
            }
            let reserved = is_reserved_large(task, budget);
            if !reserved && !matches!(state_name, "ASSIGNED" | "IN_PROGRESS" | "REPORTED") {
                continue;
            }
            if !reserved
                && let Some(id) = text_field(task, "assignee")
                && let Some(agent) = ro.get(project, "agents", id)?
                && text_field(&agent, "projectId") == Some(project)
                && matches!(
                    text_field(&agent, "role"),
                    Some("integrator" | "leader" | "reviewer" | "researcher" | "dispatcher")
                )
            {
                continue;
            }
            let base = text_field(task, "assignedBase").filter(|oid| is_oid(oid));
            let Some(base) = base else {
                unknown_tip.push(task.id.clone());
                continue;
            };
            let Some(tip) = import_inflight_tip(ro, project, repo, git, task, base) else {
                unknown_tip.push(task.id.clone());
                continue;
            };
            if tip == base {
                if reserved {
                    unknown_tip.push(task.id.clone())
                }
                continue;
            }
            let Ok((lines, singleton, _files)) = measure_range(repo, git, base, &tip) else {
                unknown_tip.push(task.id.clone());
                continue;
            };
            if reserved || singleton || wefton_review_rules::integration::is_large(lines, budget) {
                let clean_on_main = !conflicts_with_main(repo, git, base, current_main, &tip)?;
                protected.push(ProtectedLarge {
                    task_id: task.id.clone(),
                    base: base.to_string(),
                    tip,
                    clean_on_main,
                });
            }
        }
    }
    protected.sort_by(|a, b| a.task_id.cmp(&b.task_id));
    unknown_tip.sort();
    Ok((protected, unknown_tip))
}

fn line_budget(project_row: &StoredRecord) -> u64 {
    let policy = project_row.fields.get("policy");
    let budget = match policy {
        Some(JsonValue::Object(fields)) => match fields.get("integration") {
            Some(JsonValue::Object(integration)) => match integration.get("lineBudget") {
                Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Some(*v),
                Some(JsonValue::Number(JsonNumber::Signed(v))) => u64::try_from(*v).ok(),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    budget
        .filter(|v| *v > 0)
        .unwrap_or(wefton_review_rules::integration::DEFAULT_LINE_BUDGET)
}

#[path = "n01_integrate_selection.rs"]
mod selection;
#[path = "n01_integrate_status.rs"]
mod status;
use super::{OwnerCap, machine, owed, promote, result_body};
pub(super) use selection::op_plan;
pub(super) use status::op_status;
fn snapshot(
    ro: &ReadOnly,
    p: &StoredRecord,
    ids: &[String],
    protected: &[ProtectedLarge],
) -> Result<JsonValue, WeftonError> {
    let mut rows = Vec::new();
    for id in ids {
        let t = ro.get(&p.id, "tasks", id)?.ok_or_else(repo_unavailable)?;
        rows.push(JsonValue::Array(vec![
            JsonValue::String(id.clone()),
            promotion_evidence(&t).unwrap_or(JsonValue::Null),
            t.fields
                .get("assignedBase")
                .cloned()
                .unwrap_or(JsonValue::Null),
            promotion_tip(&t)
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
            JsonValue::String("REPORTED".into()), // Closing retains the same approved report.
            t.fields
                .get("reportRevision")
                .cloned()
                .unwrap_or(JsonValue::Null),
            t.fields.get("report").cloned().unwrap_or(JsonValue::Null),
            t.fields.get("assignee").cloned().unwrap_or(JsonValue::Null),
        ]));
    }
    let checkpoints = protected
        .iter()
        .map(|r| {
            JsonValue::Array(vec![
                JsonValue::String(r.task_id.clone()),
                JsonValue::String(r.base.clone()),
                JsonValue::String(r.tip.clone()),
            ])
        })
        .collect();
    let policy = p
        .fields
        .get("policy")
        .cloned()
        .unwrap_or(JsonValue::Object(BTreeMap::new()));
    let plan = wefton_storage::st_audit_log::canonical_json(&policy);
    let generation = ro.queue_generation(&p.id)?;
    let queue = ro
        .queue_snapshot_rows(&p.id)?
        .into_iter()
        .map(JsonValue::String)
        .collect();
    Ok(JsonValue::Object(BTreeMap::from([
        (
            "mainRef".into(),
            p.fields.get("mainRef").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "policyRevision".into(),
            p.fields
                .get("policyRevision")
                .cloned()
                .unwrap_or(JsonValue::Null),
        ),
        (
            "checkPlanDigest".into(),
            JsonValue::String(wefton_foundation::sha256_hex(
                format!("{}:{plan}", std::env::consts::OS).as_bytes(),
            )),
        ),
        (
            "generation".into(),
            JsonValue::Number(JsonNumber::Unsigned(generation)),
        ),
        ("members".into(), JsonValue::Array(rows)),
        ("queue".into(), JsonValue::Array(queue)),
        ("protected".into(), JsonValue::Array(checkpoints)),
    ])))
}

/// Fixture batches written before `mainRef` entered the snapshot still
/// match; a plan that recorded `mainRef` is out of date after the branch
/// changes.
fn snapshot_matches(batch: &StoredRecord, expected: &JsonValue) -> bool {
    let Some(saved) = batch.fields.get("snapshot") else {
        return false;
    };
    match (saved, expected) {
        (JsonValue::Object(saved), JsonValue::Object(expected))
            if !saved.contains_key("mainRef") =>
        {
            let mut trimmed = expected.clone();
            trimmed.remove("mainRef");
            saved == &trimmed
        }
        _ => saved == expected,
    }
}
pub(super) fn current(
    ro: &ReadOnly,
    p: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    batch: &StoredRecord,
    tip: Option<&str>,
) -> Result<bool, WeftonError> {
    let current = ro.project_row(&p.id)?;
    let base = text_field(batch, "base").ok_or_else(repo_unavailable)?;
    let (protected, unknown) =
        scan_protected_large(ro, &current, repo, git, line_budget(&current), base)?;
    // Reads never write: an un-queued freshly passed task makes the snapshot
    // stale here without enqueuing it. Only `plan` and (for owners) `status`
    // reconcile the queue, inside their own command transaction.
    let mut valid = !has_unqueued_passed_task(ro, &p.id, repo, git, base)?;
    let ids = strings_field(batch, "members");
    let mut present = true;
    for id in &ids {
        present &= load_task(ro, &p.id, id)?.is_some();
    }
    valid &= present
        && git.commit_ref(&repo.path, repo.main_ref()).as_deref() == Some(base)
        && unknown.is_empty()
        && !ids.is_empty()
        && snapshot_matches(batch, &snapshot(ro, &current, &ids, &protected)?);
    // A crash between saving the stack and creating the ref is resumable.
    // Once the ref was published, losing it or changing it invalidates the batch.
    if let Some(saved) = text_field(batch, "stackedTip").filter(|tip| !tip.is_empty()) {
        let reference = text_field(batch, "integrationRef").ok_or_else(repo_unavailable)?;
        let observed = git.commit_ref(&repo.path, reference);
        valid &= observed.as_deref() == Some(saved)
            || (text_field(batch, "state") == Some("stacked") && observed.is_none());
    }
    let tips = strings_field(batch, "reviewedOids");
    let bases = strings_field(batch, "memberBases");
    valid &= ids.len() == tips.len() && ids.len() == bases.len();
    for (i, id) in ids.iter().enumerate() {
        let Some(task) = load_task(ro, &p.id, id)? else {
            valid = false;
            break;
        };
        valid &= bases
            .get(i)
            .is_some_and(|base| worker_branch(ro, &p.id, &task, base).is_ok())
            && tips.get(i).is_some()
            && promotion_tip(&task).as_ref() == tips.get(i)
            && text_field(&task, "assignedBase") == bases.get(i).map(String::as_str)
            && !report_promoted(ro, &p.id, repo, git, &task, base)?
            && matches!(text_field(&task, "state"), Some("REPORTED" | "DONE"));
    }
    if let Some(tip) = tip {
        for r in protected.iter().filter(|r| r.clean_on_main) {
            if merge_tree_probe(repo, git, &r.base, tip, &r.tip)?.is_none() {
                valid = false;
                break;
            }
        }
    }
    Ok(valid)
}
pub(super) fn validate(
    state: &dyn StatePorts,
    p: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    batch: &StoredRecord,
    tip: Option<&str>,
) -> Result<bool, WeftonError> {
    // The read half goes through the read-only view; the only write below is
    // the documented supersede mark on an already-invalid batch.
    let valid = current(&ReadOnly::new(state), p, repo, git, batch, tip)?;
    if !valid {
        super::resolve::save_batch_fields(
            state,
            &p.id,
            batch,
            BTreeMap::from([
                ("state".into(), JsonValue::String("superseded".into())),
                (
                    "holdReason".into(),
                    JsonValue::String("batch_snapshot_changed".into()),
                ),
            ]),
        )?;
    }
    Ok(valid)
}
pub(super) fn require(
    state: &dyn StatePorts,
    p: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    batch: &StoredRecord,
    tip: Option<&str>,
) -> Result<(), WeftonError> {
    if validate(state, p, repo, git, batch, tip)? {
        Ok(())
    } else {
        Err(refusal(
            "batch_snapshot_changed",
            "Batch inputs changed. Replan.",
            "批次已變更，請重新規劃。",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waived_and_skipped() -> StoredRecord {
        let tip = "ffffffffffffffffffffffffffffffffffffffff";
        let waiver = JsonValue::Object(BTreeMap::from([
            ("reason".to_string(), JsonValue::String("ship it".into())),
            ("by".to_string(), JsonValue::String("human:test".into())),
            (
                "at".to_string(),
                JsonValue::String("2026-12-28T00:00:00Z".into()),
            ),
            (
                "reportRevision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("tip".to_string(), JsonValue::String(tip.into())),
        ]));
        let receipt = JsonValue::Object(BTreeMap::from([
            ("tier".to_string(), JsonValue::String("T2".into())),
            ("tip".to_string(), JsonValue::String(tip.into())),
            (
                "ownerEpoch".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("assignedBase".to_string(), JsonValue::String("base".into())),
            (
                "reviewSkip".to_string(),
                JsonValue::String("review mode off".into()),
            ),
        ]));
        let deliveries = JsonValue::Object(BTreeMap::from([("1".to_string(), receipt)]));
        StoredRecord {
            id: "task-1".into(),
            version: 1,
            fields: BTreeMap::from([
                ("state".to_string(), JsonValue::String("DONE".into())),
                (
                    "reportRevision".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("tip".to_string(), JsonValue::String(tip.into())),
                ("tier".to_string(), JsonValue::String("T2".into())),
                (
                    "ownerEpoch".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("assignedBase".to_string(), JsonValue::String("base".into())),
                ("reportDeliveries".to_string(), deliveries),
                ("reviewWaiver".to_string(), waiver),
            ]),
        }
    }

    /// An explicit waiver names its author
    /// and reason, so it wins over a policy skip in the promotion's
    /// evidence when both cover the present report.
    #[test]
    fn promotion_evidence_prefers_waiver_over_policy_skip() {
        let task = waived_and_skipped();
        assert!(
            wefton_feature_ports::messages::delivered_review_skip(&task.fields).is_some(),
            "the fixture really holds a skip receipt"
        );
        assert!(
            wefton_feature_ports::messages::review_waiver_for_current(&task.fields).is_some(),
            "the fixture really holds a waiver for the present report"
        );
        let evidence = promotion_evidence(&task).expect("evidence");
        let JsonValue::Object(evidence) = evidence else {
            panic!("evidence is an object: {evidence:?}");
        };
        assert_eq!(
            evidence.get("notReviewed"),
            Some(&JsonValue::String("waived by human:test: ship it".into())),
            "the waiver's author and reason win: {evidence:?}"
        );
    }
}

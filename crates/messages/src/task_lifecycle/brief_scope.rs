//! Brief-scope check at report time: compare the reported commit's changed
//! files with the brief's `entries:` paths and name the files outside.
//! A line, never a refusal: a repair may need a neighbour file.
//!
//! This is the one place that computes the note, on the report path every
//! completed report passes (a worker's reply and `task report` alike). A new
//! report writes the note new or clears it, never a stale one. The note is
//! always computed from the whole list of changed names, never from a list
//! shortened for display.

use super::*;
#[cfg(not(windows))]
use std::collections::BTreeSet;
#[cfg(not(windows))]
use wefton_execution_ports::process::GitRunPort;

/// How many outside files the one-line note names before it counts the rest.
const DISPLAY_CAP: usize = 10;

pub(super) struct BriefScope {
    pub(super) revision: u64,
    pub(super) changed: usize,
    pub(super) outside: Vec<String>,
    pub(super) command: String,
    /// Bilingual one-liner for the leader's answer and `task show`.
    pub(super) note: String,
    /// The sentence for the review request; `None` when nothing is outside.
    pub(super) review_note: Option<String>,
}

fn text<'a>(
    fields: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value),
        _ => None,
    }
}

/// A folder entry covers what is in it; a file entry covers itself.
fn covers(entry: &str, path: &str) -> bool {
    let entry = entry.trim().trim_start_matches("./").trim_end_matches('/');
    if entry.is_empty() {
        return false;
    }
    path == entry || path.starts_with(&format!("{entry}/"))
}

fn outside_files(entries: &[String], changed: &[String]) -> Vec<String> {
    changed
        .iter()
        .filter(|path| !entries.iter().any(|entry| covers(entry, path)))
        .cloned()
        .collect()
}

fn display_list(outside: &[String]) -> String {
    let mut shown: Vec<String> = outside.iter().take(DISPLAY_CAP).cloned().collect();
    if outside.len() > DISPLAY_CAP {
        shown.push(format!("and {} more", outside.len() - DISPLAY_CAP));
    }
    shown.join(", ")
}

fn display_list_zh(outside: &[String]) -> String {
    let mut shown: Vec<String> = outside.iter().take(DISPLAY_CAP).cloned().collect();
    if outside.len() > DISPLAY_CAP {
        shown.push(format!("等 {} 個", outside.len() - DISPLAY_CAP));
    }
    shown.join("，")
}

/// The command that prints every changed name, so a shortened display never
/// hides a file.
fn full_list_command(base: &str, tip: &str) -> String {
    format!("git diff --name-only --no-renames {base} {tip} --")
}

pub(super) fn scope_note(changed: usize, outside: &[String], base: &str, tip: &str) -> String {
    if outside.is_empty() {
        format!(
            "brief scope: {changed} files changed, all within the brief entries / 簡報範圍：{changed} 個檔案變更，全部在簡報範圍內"
        )
    } else {
        let command = full_list_command(base, tip);
        format!(
            "brief scope: {changed} files changed, {} outside the brief ({}); full list: {command} / 簡報範圍：{changed} 個檔案變更，{} 個超出簡報範圍（{}）；完整清單：{command}",
            outside.len(),
            display_list(outside),
            outside.len(),
            display_list_zh(outside),
        )
    }
}

pub(super) fn review_note(outside: &[String], base: &str, tip: &str) -> Option<String> {
    if outside.is_empty() {
        return None;
    }
    Some(format!(
        "outside the brief: {}; judge whether each is needed, else it is a finding. Full list: {} / 超出簡報範圍：{}；請判斷每個是否必要，否則記為 finding。完整清單：{}",
        display_list(outside),
        full_list_command(base, tip),
        display_list_zh(outside),
        full_list_command(base, tip),
    ))
}

/// Every changed name between the assigned base and the reported commit,
/// sorted, none dropped. A shortened list would let an outside file hide
/// behind in-scope names.
#[cfg(not(windows))]
fn full_changed_names(
    git: &dyn GitRunPort,
    worktree: &std::path::Path,
    base: &str,
    tip: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<Vec<String>> {
    let base = base.trim();
    let tip = tip.trim();
    if base.is_empty() || tip.is_empty() || base.starts_with('-') || tip.starts_with('-') {
        return None;
    }
    // Through the one function: replace refs stay unread, submodule bumps
    // are never hidden, and no outside program runs for the brief.
    let argv = wefton_execution_ports::process::review_git_argv(&[
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        base,
        tip,
        "--",
    ]);
    let output = git
        .run_git(
            worktree,
            &argv,
            &std::collections::BTreeMap::new(),
            None,
            whose,
        )
        .ok()?;
    if output.exit_code != 0 {
        return None;
    }
    // Names are bytes: spaces at either end are part of the name.
    let found: BTreeSet<String> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    Some(found.into_iter().collect())
}

/// Compare the reported commit (assigned base..tip) with the brief entries.
/// `None` when there is nothing to compare (no entries, no seat, no diff);
/// the caller clears the stored note then, never keeps a stale one.
// gitrepo-reviewed: compute
pub(super) fn compute(
    tasks: &TaskLifecycle,
    task: &wefton_state_ports::store::StoredRecord,
    tip: &str,
    revision: u64,
) -> Result<Option<BriefScope>, WeftonError> {
    compute_with(
        task,
        tip,
        revision,
        |assignee| tasks._state.store().get("agents", assignee),
        |path, base, tip| {
            let project = super::restack::project_repo(tasks, task).ok().flatten();
            let verified = super::restack::project_verified(tasks, task).ok().flatten();
            let whose = match project {
                Some(project) => wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
                    path, verified, &project,
                ),
                None => wefton_foundation::git_repo::GitRepo::wefton_made(),
            };
            changed_names(tasks, path, base, tip, &whose)
        },
    )
}

fn compute_with(
    task: &wefton_state_ports::store::StoredRecord,
    tip: &str,
    revision: u64,
    read_worker: impl FnOnce(
        &str,
    )
        -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError>,
    changed: impl FnOnce(&std::path::Path, &str, &str) -> Option<Vec<String>>,
) -> Result<Option<BriefScope>, WeftonError> {
    let Some(brief) = wefton_contracts::dispatch_directives::task_brief(&task.fields) else {
        return Ok(None);
    };
    let entries = wefton_task_rules::brief_cap::brief_entries(brief);
    if entries.is_empty() {
        return Ok(None);
    }
    let Some(assignee) = text(&task.fields, "assignee") else {
        return Ok(None);
    };
    let Some(worker) = read_worker(assignee)? else {
        return Ok(None);
    };
    let Some(worktree) = text(&worker.fields, "worktree") else {
        return Ok(None);
    };
    let path = std::path::Path::new(worktree);
    if !path.is_absolute() {
        return Ok(None);
    }
    let Some(base) = text(&task.fields, "assignedBase").or_else(|| text(&task.fields, "base"))
    else {
        return Ok(None);
    };
    let Some(changed) = changed(path, base, tip) else {
        return Ok(None);
    };
    let outside = outside_files(&entries, &changed);
    Ok(Some(BriefScope {
        revision,
        changed: changed.len(),
        note: scope_note(changed.len(), &outside, base, tip),
        review_note: review_note(&outside, base, tip),
        command: full_list_command(base, tip),
        outside,
    }))
}

#[cfg(not(windows))]
fn changed_names(
    tasks: &TaskLifecycle,
    path: &std::path::Path,
    base: &str,
    tip: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<Vec<String>> {
    let git = tasks.git.as_ref()?;
    full_changed_names(git.as_ref(), path, base, tip, whose)
}

/// Without a git port the scope cannot be compared; the caller reports that limit.
#[cfg(windows)]
fn changed_names(
    _tasks: &TaskLifecycle,
    _path: &std::path::Path,
    _base: &str,
    _tip: &str,
    _whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<Vec<String>> {
    None
}

/// The stored value for this report: a fresh comparison or an explicit
/// warning when a brief has entries but its scope could not be checked.
pub(super) fn store_value_for(
    tasks: &TaskLifecycle,
    task: &wefton_state_ports::store::StoredRecord,
    tip: Option<&str>,
    revision: u64,
) -> Result<JsonValue, WeftonError> {
    let scope = match tip {
        Some(tip) => compute(tasks, task, tip, revision)?,
        None => None,
    };
    Ok(match scope {
        Some(scope) => store_value(&scope),
        None if wefton_contracts::dispatch_directives::task_brief(&task.fields).is_some_and(
            |brief| !wefton_task_rules::brief_cap::brief_entries(brief).is_empty(),
        ) =>
        {
            let warning = "brief scope was not checked; compare the changed files between the assigned base and reported tip with the brief entries / 簡報範圍未檢查；請將指派基準與回報版本之間的變更檔案和簡報範圍比對";
            JsonValue::Object(std::collections::BTreeMap::from([
                (
                    "revision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(revision)),
                ),
                ("note".into(), JsonValue::String(warning.into())),
                ("reviewNote".into(), JsonValue::String(warning.into())),
            ]))
        }
        None => JsonValue::Null,
    })
}

pub(super) fn store_value(scope: &BriefScope) -> JsonValue {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(
        "revision".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(scope.revision)),
    );
    fields.insert(
        "changed".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(
            u64::try_from(scope.changed).unwrap_or(u64::MAX),
        )),
    );
    fields.insert(
        "outside".to_string(),
        JsonValue::Array(
            scope
                .outside
                .iter()
                .cloned()
                .map(JsonValue::String)
                .collect(),
        ),
    );
    fields.insert("note".to_string(), JsonValue::String(scope.note.clone()));
    fields.insert(
        "reviewNote".to_string(),
        scope
            .review_note
            .clone()
            .map(JsonValue::String)
            .unwrap_or(JsonValue::Null),
    );
    fields.insert(
        "command".to_string(),
        JsonValue::String(scope.command.clone()),
    );
    JsonValue::Object(fields)
}

/// The stored leader-facing line, if this task's report was scope-checked.
pub fn read_note(task: &wefton_state_ports::store::StoredRecord) -> Option<String> {
    match task.fields.get("briefScope") {
        Some(JsonValue::Object(scope)) => match scope.get("note") {
            Some(JsonValue::String(note)) if !note.is_empty() => Some(note.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod brief_scope_tests {
    use super::*;

    #[test]
    fn folder_entry_covers_children_but_not_siblings() {
        assert!(covers("crates/mods", "crates/mods/foo.rs"));
        assert!(covers("crates/mods/", "crates/mods/foo.rs"));
        assert!(covers("./crates/mods", "crates/mods/foo.rs"));
        assert!(covers("crates/mods/foo.rs", "crates/mods/foo.rs"));
        assert!(!covers("crates/mods", "crates/mods-other/foo.rs"));
        assert!(!covers("crates/mods", "build-env/linux/build.sh"));
        assert!(!covers("", "crates/mods/foo.rs"));
    }

    #[test]
    fn outside_lists_only_uncovered_paths() {
        let entries = vec!["crates/mods".to_string(), "docs/plan.md".to_string()];
        let changed = vec![
            "build-env/linux/build.sh".to_string(),
            "crates/mods/foo.rs".to_string(),
            "docs/plan.md".to_string(),
        ];
        assert_eq!(
            outside_files(&entries, &changed),
            vec!["build-env/linux/build.sh".to_string()]
        );
    }

    #[test]
    fn notes_name_every_outside_file_and_the_full_list_command() {
        let outside = vec!["build-env/linux/build.sh".to_string()];
        let note = scope_note(4, &outside, "base000", "tip111");
        assert!(note.contains("4 files changed"), "{note}");
        assert!(note.contains("1 outside the brief"), "{note}");
        assert!(note.contains("build-env/linux/build.sh"), "{note}");
        assert!(note.contains("簡報範圍"), "{note}");
        assert!(
            note.contains("git diff --name-only --no-renames base000 tip111 --"),
            "{note}"
        );
        let review = review_note(&outside, "base000", "tip111")
            .expect("outside files get a review sentence");
        assert!(
            review.contains(
                "outside the brief: build-env/linux/build.sh; judge whether each is needed, else it is a finding"
            ),
            "{review}"
        );
        assert!(
            review.contains("git diff --name-only --no-renames base000 tip111 --"),
            "{review}"
        );
        assert!(review_note(&[], "base000", "tip111").is_none());
        assert!(scope_note(3, &[], "base000", "tip111").contains("all within the brief entries"));
    }

    #[test]
    fn long_outside_lists_show_ten_count_the_rest_and_name_the_command() {
        let outside: Vec<String> = (1..=11).map(|n| format!("outside-{n:02}")).collect();
        let note = scope_note(11, &outside, "base000", "tip111");
        assert!(note.contains("outside-10"), "{note}");
        assert!(!note.contains("outside-11"), "{note}");
        assert!(note.contains("and 1 more"), "{note}");
        assert!(
            note.contains("git diff --name-only --no-renames base000 tip111 --"),
            "{note}"
        );
    }

    #[cfg(not(windows))]
    struct FixedDiff {
        names: Vec<String>,
    }

    #[cfg(not(windows))]
    impl GitRunPort for FixedDiff {
        fn run_git(
            &self,
            _cwd: &std::path::Path,
            args: &[String],
            _env: &wefton_contracts::child_env::ChildEnvironment,
            _input: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<
            wefton_execution_ports::process::GitRunOutput,
            wefton_foundation::core_error::WeftonError,
        > {
            assert!(
                args.iter().any(|arg| arg == "diff") && args.iter().any(|arg| arg == "--name-only"),
                "the scope reads the whole changed list: {args:?}"
            );
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: self.names.join("\0").into_bytes(),
                stderr: Vec::new(),
            })
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn scope_reads_every_changed_name_not_a_shortened_list() {
        // One hundred in-scope names must not hide the one outside file.
        let mut names: Vec<String> = (0..100).map(|n| format!("allowed/{n:03}")).collect();
        names.push("release.sh".to_string());
        let git = FixedDiff { names };
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let changed = full_changed_names(
            &git,
            std::path::Path::new("/work/seat"),
            "base000",
            "tip111",
            &fresh,
        )
        .expect("the diff runs");
        assert_eq!(changed.len(), 101);
        assert!(changed.contains(&"release.sh".to_string()));
        let entries = vec!["allowed".to_string()];
        assert_eq!(
            outside_files(&entries, &changed),
            vec!["release.sh".to_string()]
        );
    }
}

#[cfg(test)]
mod read_fault_scope_tests {
    use super::*;
    #[test]
    fn read_fault_worker_is_not_empty_scope() {
        let task = wefton_state_ports::store::StoredRecord {
            id: "t".into(),
            version: 1,
            fields: [
                ("brief".into(), JsonValue::String("entries:\n- src/".into())),
                ("assignee".into(), JsonValue::String("w".into())),
            ]
            .into(),
        };
        let error = WeftonError {
            code: ErrorCode::IoError,
            message: "injected read failure".into(),
            details: Default::default(),
        };
        assert!(
            compute_with(
                &task,
                "tip",
                1,
                |_| Err(error),
                |_, _, _| panic!("must not run git")
            )
            .is_err()
        );
    }
}

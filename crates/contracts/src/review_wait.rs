//! The wish of a review no seat can take yet, kept on its task.
//! 尚無席位可接的審查，在任務上留下的待辦。

use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// The task field.
pub const SEAT_WAIT: &str = "reviewSeatWait";

/// The stored reason of a genuine wait for a reviewer seat of another
/// vendor. Failed starts store their own reason instead, so only this
/// reason means "another vendor".
pub const NO_OTHER_VENDOR_SEAT_REASON: &str = "no seat of another vendor";

pub const DISPATCH_WAIT: &str = "dispatch";

pub const DISPATCH_WAIT_NOTICE: &str = "The review starts by itself as soon as a reviewer can take it / 有審查員可接手時，審查會自動開始";

/// The explicit dispatch request for this report round, when one is waiting.
pub fn dispatch_wait(fields: &BTreeMap<String, JsonValue>) -> Option<(&str, &str, bool)> {
    let wish = object_fields(fields.get(SEAT_WAIT)?)?;
    let first = JsonValue::Number(JsonNumber::Unsigned(1));
    if wish.get("revision") != Some(fields.get("reportRevision").unwrap_or(&first)) {
        return None;
    }
    let request = object_fields(wish.get(DISPATCH_WAIT)?)?;
    Some((
        non_empty_str(request, "plan")?,
        non_empty_str(request, "actor")?,
        request.get("overrideDiversity") == Some(&JsonValue::Bool(true)),
    ))
}

/// The task field that keeps why the instruction-file check could not be
/// read. Present only when the check failed and the task counts as changed.
pub const INSTRUCTION_CHECK_REASON: &str = "instructionFileCheckReason";

/// The one task field that holds the names of the changed files whose
/// lines the person's list kept from the reviewer. Every surface that
/// speaks about them derives its sentence from this field alone.
pub const UNREVIEWED_FILES_FIELD: &str = "reviewProtectedFiles";

/// The one sentence that names a file the reviewer never saw. The
/// reviewer, the task record and the leader all use this wording.
pub fn unreviewed_sentence(path: &str) -> String {
    format!("not reviewed: {path} (on the person's list)")
}

/// The names held in the one field, in stored order.
pub fn unreviewed_names(fields: &BTreeMap<String, JsonValue>) -> Vec<String> {
    match fields.get(UNREVIEWED_FILES_FIELD) {
        Some(JsonValue::Array(names)) => names
            .iter()
            .filter_map(|name| match name {
                JsonValue::String(name) if !name.is_empty() => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// One sentence per unreviewed name, all from the one field.
pub fn unreviewed_sentences(fields: &BTreeMap<String, JsonValue>) -> Vec<String> {
    unreviewed_names(fields)
        .iter()
        .map(|name| unreviewed_sentence(name))
        .collect()
}

/// An instruction file by its own name, at any depth and in any letter case.
const INSTRUCTION_FILES: &[&str] = &[
    "agents.md",
    "agents.override.md",
    "claude.md",
    "claude.local.md",
    "gemini.md",
    "grok.md",
    "muse.md",
    ".cursorrules",
];

/// Whether a repository path is an instruction file: a settings file or anything in a
/// command-line folder (the table of `project_autorun`, which also decides what an agent sees),
/// anything below `.github/instructions/`, and the names above, at any depth and in any case.
/// The one classifier every instruction-file question asks: the review
/// copy, the t3-only rule, the off notice and promote's lines.
pub fn is_instruction_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    crate::project_autorun::is_protected(path)
        || format!("/{lower}/").contains("/.github/instructions/")
        || lower
            .split('/')
            .any(|name| INSTRUCTION_FILES.contains(&name))
}

/// Whether a link at this repository path can stand where an instruction
/// path would resolve below it: the link's own path, or a folder such as `.github` that
/// holds one. Both the review copy (the base version stands where such a link is) and the
/// changed-name check (a changed name may be the link) ask this one function.
pub fn is_instruction_link_path(path: &str) -> bool {
    is_instruction_path(path) || crate::project_autorun::is_guarded(path, true)
}

/// Every write that changes a task's state, its report or its assignee ends
/// the wish of the report that was: called with the fields being written.
/// 任務狀態、回報或受派人一變，舊回報的待辦就結束。
pub fn end_review_wait(fields: &mut BTreeMap<String, JsonValue>) {
    fields.remove(SEAT_WAIT);
}

/// How many files a line names that programs run by themselves.
const NAMED: usize = 20;

/// "changes the instruction file X" and "adds or changes files that programs on your computer
/// run by themselves: Y", for every line that lets a change through: English and 繁體中文.
/// `None` when the report changes none. When the check itself could not be read, the reason
/// is named instead: the task counts as changed.
pub fn instruction_note(fields: &BTreeMap<String, JsonValue>) -> Option<String> {
    let paths: Vec<&str> = match fields.get("instructionFileChanges") {
        Some(JsonValue::Array(paths)) => paths
            .iter()
            .filter_map(|path| match path {
                JsonValue::String(path) => Some(path.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let reason: Option<&str> = match fields.get(INSTRUCTION_CHECK_REASON) {
        Some(JsonValue::String(reason)) if !reason.trim().is_empty() => Some(reason.as_str()),
        _ => None,
    };
    // A path that came in through a link carries an ordinary name: an instruction file.
    let (host, instructions): (Vec<_>, Vec<_>) =
        paths.into_iter().partition(|path| only_host_file(path));
    let (mut en, mut zh) = (Vec::new(), Vec::new());
    if !instructions.is_empty() {
        let list = instructions.join(", ");
        en.push(format!("changes the instruction file {list}"));
        zh.push(format!("變更了指示檔 {list}"));
    }
    if !host.is_empty() {
        let named = |text: fn(crate::project_autorun::Reason) -> &'static str| {
            host.iter()
                .take(NAMED)
                .filter_map(|path| {
                    let reason = crate::host_files::host_place(crate::host_files::found_at(path))?;
                    Some(format!("{path} ({})", text(reason)))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let more = host.len() > NAMED;
        en.push(format!(
            "adds or changes files that programs on your computer run or obey by themselves: {}{}",
            named(|reason| reason.en),
            if more {
                ", and more (see the diff)"
            } else {
                ""
            }
        ));
        zh.push(format!(
            "新增或變更了你電腦上的程式會自行執行或遵從的檔案：{}{}",
            named(|reason| reason.zh),
            if more {
                "，以及其他（見差異）"
            } else {
                ""
            }
        ));
    }
    if let Some(reason) = reason {
        if en.is_empty() {
            en.push("changes an instruction file".into());
            zh.push("變更了指示檔".into());
        }
        en.push(format!(
            "(the instruction-file check failed: {reason}; treated as changed)"
        ));
        zh.push(format!("（指示檔檢查失敗：{reason}，視為已變更）"));
    }
    (!en.is_empty()).then(|| format!("{} / {}", en.join("; "), zh.join("；")))
}

/// Whether the kept name is a file that programs run by themselves and no instruction file.
pub fn only_host_file(name: &str) -> bool {
    let place = crate::host_files::found_at(name);
    crate::host_files::host_place(place).is_some() && !is_instruction_link_path(place)
}

/// Why a wish whose review could not be started is still waiting, when it is one.
/// 審查無法開始時留下的原因。
pub fn start_failure(fields: &BTreeMap<String, JsonValue>) -> Option<(&str, u64)> {
    let Some(JsonValue::Object(wish)) = fields.get(SEAT_WAIT) else {
        return None;
    };
    match (wish.get("failed"), wish.get("reason"), wish.get("nextAt")) {
        (
            Some(JsonValue::Bool(true)),
            Some(JsonValue::String(reason)),
            Some(JsonValue::Number(JsonNumber::Unsigned(next))),
        ) => Some((reason, *next)),
        _ => None,
    }
}

/// Why the notice of a kept start failure could not be sent, when the record
/// says. The failure stands whether or not anybody heard it.
pub fn notice_error(fields: &BTreeMap<String, JsonValue>) -> Option<&str> {
    let Some(JsonValue::Object(wish)) = fields.get(SEAT_WAIT) else {
        return None;
    };
    match wish.get("noticeError") {
        Some(JsonValue::String(why)) if !why.trim().is_empty() => Some(why),
        _ => None,
    }
}

/// The detail of an error that says a review could not be started.
pub const START_FAILED: &str = "reviewStart";
/// A refused filesystem boundary on the assigned review copy, known before sending.
pub const COPY_START_REFUSAL: &str = "review_copy_boundary";

fn non_empty_str<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    }
}

fn object_fields(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

/// True when the recorded task carries a verified restack scope bound to
/// its current tip, so the verdict settles only the restack delta.
pub fn scoped_restack_verdict(fields: &BTreeMap<String, JsonValue>) -> bool {
    fields
        .get("restackScope")
        .and_then(crate::restack_scope::RestackScope::from_json)
        .is_some_and(|s| {
            s.verify()
                && non_empty_str(fields, "tip") == Some(&s.new_tip)
                && matches!(fields.get("restack"), Some(JsonValue::Object(r))
                    if non_empty_str(r, "target") == Some(&s.new_base)
                        && non_empty_str(r, "reviewed") == Some(&s.old_tip)
                        && non_empty_str(r, "oldBase") == Some(&s.old_base))
        })
}

/// Single source of truth for the base commit of a task's reviewed diff.
/// A worker/engineer seat's recorded base is where its folder was cut, not
/// where this task started, so it is never used as a fallback for those roles.
pub fn review_diff_base<'a>(
    task: &'a BTreeMap<String, JsonValue>,
    worker: Option<&'a BTreeMap<String, JsonValue>>,
) -> Option<&'a str> {
    if scoped_restack_verdict(task) {
        return task
            .get("restackScope")
            .and_then(object_fields)
            .and_then(|s| non_empty_str(s, "newBase"));
    }
    task.get("winCandidate")
        .and_then(object_fields)
        .and_then(|candidate| non_empty_str(candidate, "base"))
        .or_else(|| non_empty_str(task, "assignedBase"))
        .or_else(|| non_empty_str(task, "base"))
        .or_else(|| {
            let worker = worker?;
            (!matches!(non_empty_str(worker, "role"), Some("worker" | "engineer")))
                .then(|| non_empty_str(worker, "base"))
                .flatten()
        })
}

/// Single source of truth for the `(base, tip)` endpoints of a task's
/// reviewed diff. Returns `None` when either endpoint is missing or empty.
pub fn review_diff_endpoints<'a>(
    task: &'a BTreeMap<String, JsonValue>,
    worker: Option<&'a BTreeMap<String, JsonValue>>,
) -> Option<(&'a str, &'a str)> {
    let base = review_diff_base(task, worker)?;
    let tip = non_empty_str(task, "tip")?;
    Some((base, tip))
}

#[cfg(test)]
mod review_diff_endpoints_tests {
    use super::*;

    fn s(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    fn map(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn base_precedence_and_worker_fallback() {
        let worker = map(&[("role", s("worker")), ("base", s("seat-base"))]);
        let other = map(&[("role", s("reviewer")), ("base", s("other-base"))]);

        // winCandidate.base wins over assignedBase and base
        let task = map(&[
            (
                "winCandidate",
                JsonValue::Object(map(&[("base", s("win-base"))])),
            ),
            ("assignedBase", s("assigned-base")),
            ("base", s("task-base")),
            ("tip", s("tip-sha")),
        ]);
        assert_eq!(
            review_diff_endpoints(&task, Some(&worker)),
            Some(("win-base", "tip-sha"))
        );

        // assignedBase wins over base
        let task = map(&[
            ("assignedBase", s("assigned-base")),
            ("base", s("task-base")),
            ("tip", s("tip-sha")),
        ]);
        assert_eq!(
            review_diff_endpoints(&task, Some(&worker)),
            Some(("assigned-base", "tip-sha"))
        );

        // base when assignedBase absent
        let task = map(&[("base", s("task-base")), ("tip", s("tip-sha"))]);
        assert_eq!(
            review_diff_endpoints(&task, Some(&worker)),
            Some(("task-base", "tip-sha"))
        );

        // worker/engineer seat base is NEVER used as fallback
        let task = map(&[("tip", s("tip-sha"))]);
        assert_eq!(review_diff_endpoints(&task, Some(&worker)), None);
        // non-worker role may fall back to seat base
        assert_eq!(
            review_diff_endpoints(&task, Some(&other)),
            Some(("other-base", "tip-sha"))
        );
    }

    #[test]
    fn scoped_restack_uses_new_base_and_tip() {
        let old_base = "1".repeat(40);
        let old_tip = "2".repeat(40);
        let new_base = "3".repeat(40);
        let new_tip = "4".repeat(40);
        let scope = crate::restack_scope::RestackScope::new(
            old_base.clone(),
            old_tip.clone(),
            new_base.clone(),
            new_tip.clone(),
            true,
            vec!["a.rs".into()],
            vec![],
            vec![],
        );
        let task = map(&[
            ("tip", s(&new_tip)),
            ("base", s("ignored-base")),
            ("restackScope", scope.to_json()),
            (
                "restack",
                JsonValue::Object(map(&[
                    ("target", s(&new_base)),
                    ("reviewed", s(&old_tip)),
                    ("oldBase", s(&old_base)),
                ])),
            ),
        ]);
        assert!(scoped_restack_verdict(&task));
        assert_eq!(
            review_diff_endpoints(&task, None),
            Some((new_base.as_str(), new_tip.as_str()))
        );
    }
}

#[cfg(test)]
mod notice_error_tests {
    use super::{SEAT_WAIT, notice_error};
    use wefton_foundation::core_error::JsonValue;

    fn fields(pairs: Vec<(&str, JsonValue)>) -> std::collections::BTreeMap<String, JsonValue> {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect()
    }

    #[test]
    fn the_kept_notice_error_is_read_back() {
        let with = fields(vec![(
            SEAT_WAIT,
            JsonValue::Object(fields(vec![(
                "noticeError",
                JsonValue::String("agent not found in project".to_string()),
            )])),
        )]);
        assert_eq!(notice_error(&with), Some("agent not found in project"));
        let without = fields(vec![(
            SEAT_WAIT,
            JsonValue::Object(fields(vec![(
                "reason",
                JsonValue::String("full".to_string()),
            )])),
        )]);
        assert_eq!(notice_error(&without), None);
        let empty = fields(vec![(
            SEAT_WAIT,
            JsonValue::Object(fields(vec![(
                "noticeError",
                JsonValue::String("  ".to_string()),
            )])),
        )]);
        assert_eq!(notice_error(&empty), None);
        assert_eq!(notice_error(&fields(vec![])), None);
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn the_note_has_two_groups_and_says_what_runs() {
        let fields = |paths: &[String]| {
            BTreeMap::from([(
                "instructionFileChanges".to_string(),
                JsonValue::Array(paths.iter().cloned().map(JsonValue::String).collect()),
            )])
        };
        let note = instruction_note(&fields(&[
            "CLAUDE.md".into(),
            ".vscode/tasks.json".into(),
            crate::host_files::read_as("ci/a.yml", ".github/workflows/a.yml"),
        ]));
        let note = note.unwrap();
        for part in [
            "changes the instruction file CLAUDE.md; adds or changes files",
            ".vscode/tasks.json (an editor runs its tasks",
            "ci/a.yml, read as .github/workflows/a.yml (the CI runs it",
            "變更了指示檔 CLAUDE.md；新增或變更了",
        ] {
            assert!(note.contains(part), "{part}: {note}");
        }
        let many: Vec<String> = (0..30).map(|n| format!(".husky/{n:02}")).collect();
        let note = instruction_note(&fields(&many)).unwrap();
        assert!(
            note.contains(".husky/19") && !note.contains(".husky/20"),
            "{note}"
        );
        assert!(note.contains("and more"), "{note}");
        assert!(!note.contains("instruction file"), "{note}");
        assert_eq!(instruction_note(&BTreeMap::new()), None);
    }

    #[test]
    fn unreviewed_sentences_come_from_the_one_field() {
        let fields = BTreeMap::from([(
            UNREVIEWED_FILES_FIELD.to_string(),
            JsonValue::Array(vec![
                JsonValue::String("src/secret.py".into()),
                JsonValue::String("docs/x.md".into()),
            ]),
        )]);
        assert_eq!(
            unreviewed_sentences(&fields),
            vec![
                "not reviewed: src/secret.py (on the person's list)".to_string(),
                "not reviewed: docs/x.md (on the person's list)".to_string(),
            ]
        );
        assert!(unreviewed_sentences(&BTreeMap::new()).is_empty());
    }
}

#[cfg(test)]
mod instruction_descendant_tests {
    use super::is_instruction_path;

    #[test]
    fn instruction_file_names_include_descendants() {
        for path in [
            "AGENTS.md/payload",
            "nested/CLAUDE.local.md/payload",
            ".github/copilot-instructions.md/payload",
            "nested/.github/copilot-instructions.md/payload",
        ] {
            assert!(is_instruction_path(path), "{path}");
        }
        assert!(!is_instruction_path("AGENTS.md-extra/payload"));
    }
}

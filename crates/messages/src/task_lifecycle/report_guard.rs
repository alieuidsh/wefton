use super::{TaskLifecycle, TaskRecord};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

type Fields = BTreeMap<String, JsonValue>;

pub(super) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(super) fn string<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", windows, test))]
pub(super) fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn refuse(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), text(reason))].into(),
    }
}

pub(super) fn writer(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
) -> Result<Option<StoredRecord>, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    let Some(assignee) = task.assignee.as_deref() else {
        return Ok(None);
    };
    let invalid_err = || {
        refuse(
            ErrorCode::Forbidden,
            "report_owner_unconfirmed",
            "The report assignee's role or workload could not be confirmed",
        )
    };
    let Some(agent) = tasks._state.store().get("agents", assignee)? else {
        return if matches!(task.role.as_deref(), Some("worker" | "engineer")) {
            Err(CheckError::refused(assignee, invalid_err()))
        } else {
            Ok(None)
        };
    };
    let worker = matches!(string(&agent.fields, "role"), Some("worker" | "engineer"));
    if !worker {
        return Ok(None);
    }
    if string(&agent.fields, "projectId") != Some(task.project_id.as_str())
        || string(&agent.fields, "status") == Some("RETIRED")
        || agent
            .fields
            .get("worktreeOf")
            .is_some_and(|value| *value != JsonValue::Null)
    {
        return Err(CheckError::refused(&agent, invalid_err()));
    }
    let has_worktree = ["worktree", "worktreePath"].iter().any(|key| {
        agent
            .fields
            .get(*key)
            .is_some_and(|v| *v != JsonValue::Null)
    });
    let project = tasks
        .report_root
        .store()
        .get("projects", &task.project_id)?;
    let has_repo = project.as_ref().is_some_and(|row| {
        row.fields
            .get("repo")
            .is_some_and(|value| *value != JsonValue::Null)
    });
    Ok((has_worktree || has_repo).then_some(agent))
}

#[cfg(any(target_os = "linux", windows))]
pub(super) fn worker_path(agent: &StoredRecord) -> Option<&std::path::Path> {
    let current = string(&agent.fields, "worktree");
    let legacy = string(&agent.fields, "worktreePath");
    if matches!((current, legacy), (Some(a), Some(b)) if a != b) {
        return None;
    }
    current
        .or(legacy)
        .map(std::path::Path::new)
        .filter(|path| path.is_absolute())
}

#[cfg(any(target_os = "linux", windows))]
/// A report that names the commit the newest review just failed changes
/// nothing: it goes back to the worker and no review is spent on it.
pub(super) fn require_new_commit(
    task: &Fields,
    tip: Option<&str>,
) -> Result<(), wefton_feature_ports::CheckError> {
    let Some(tip) = tip.filter(|tip| tip.len() >= super::flow::TIP_MIN) else {
        return Ok(());
    };
    let Some(JsonValue::Array(reviews)) = task.get("reviews") else {
        return Ok(());
    };
    let Some(JsonValue::Object(last)) = reviews.last() else {
        return Ok(());
    };
    let last: Fields = last.clone().into_iter().collect();
    if string(&last, "verdict") == Some("FAIL")
        && string(&last, "reviewedOid").is_some_and(|reviewed| reviewed.starts_with(tip))
    {
        return Err(wefton_feature_ports::CheckError::refused(
            tip,
            refuse(
                ErrorCode::Conflict,
                "report_same_commit",
                "The reported commit is the one the last review failed: commit the repair first, or report PARTIAL BLOCKED with the reason no change is right / 回報的提交就是上次審查未通過的那一個：請先提交修正，或以 PARTIAL BLOCKED 回報不需修改的理由",
            ),
        ));
    }
    Ok(())
}

/// The notice stored with a Linux report whose `tip=` claim does not name
/// the seat HEAD: a wrong or missing claim is noted, never refused — the
/// seat HEAD is the filed tip. None when the claim names HEAD.
#[cfg(any(target_os = "linux", test))]
pub(super) fn claim_note(claim: Option<&str>, tip: &str) -> Option<String> {
    if claim.is_some_and(|claim| claim.len() >= super::flow::TIP_MIN && tip.starts_with(claim)) {
        return None;
    }
    Some(match claim {
        Some(named) => format!(
            "reported tip={named} is not the seat HEAD; the filed tip is tip={tip} / 回報的 tip={named} 不是工作區 HEAD；登記的提交是 tip={tip}"
        ),
        None => format!(
            "tip read by wefton, not named in the report; the filed tip is tip={tip} / 提交由 wefton 讀取，回覆未寫明；登記的提交是 tip={tip}"
        ),
    })
}

#[cfg(any(windows, test))]
pub(super) fn require_claim(
    claim: Option<&str>,
    tip: &str,
    complete_head: bool,
    tip_word: bool,
    expected: &str,
) -> Result<(), wefton_feature_ports::CheckError> {
    // A prefix names HEAD only if it is long enough and HEAD really starts with it.
    if claim.is_some_and(|claim| claim.len() >= super::flow::TIP_MIN && tip.starts_with(claim)) {
        return Ok(());
    }
    // The seat's checked commit is evidence the report must name: a bare
    // "done" that names no commit is refused once, with the exact line to
    // resend. Anything else is refused the same way.
    let (what, what_zh) = match (claim, complete_head, tip_word) {
        (Some(named), _, _) => (
            format!("it named tip={named}, but the seat's checked commit is tip={tip}"),
            format!("它寫的是 tip={named}，但工作區確認的提交是 tip={tip}"),
        ),
        (None, false, _) => (
            "it does not start with done or COMPLETE".to_string(),
            "它不是以 done 或 COMPLETE 開頭".to_string(),
        ),
        (None, true, true) => (
            format!("its tip= word is not usable; the seat's checked commit is tip={tip}"),
            format!("它的 tip= 寫法無法使用；工作區確認的提交是 tip={tip}"),
        ),
        (None, true, false) => (
            format!("it names no commit; the seat's checked commit is tip={tip}"),
            format!("它沒有寫出提交；工作區確認的提交是 tip={tip}"),
        ),
    };
    Err(wefton_feature_ports::CheckError::refused(
        tip,
        refuse(
            ErrorCode::Conflict,
            "report_tip_mismatch",
            &format!(
                "a completed write report was refused because {what}; resend this line: `{expected}` / 完成回報被拒絕，因為{what_zh}；請重送這一行：`{expected}`"
            ),
        ),
    ))
}

#[cfg(target_os = "linux")]
pub(super) mod hidden;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::expected_branch;
#[cfg(target_os = "linux")]
pub(super) use linux::{SeatTip, clean_tip, clean_tip_counted};
#[cfg(any(windows, test))]
pub(super) mod native;
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod status;

#[cfg(not(target_os = "linux"))]
pub(super) fn require_supported_checks(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
) -> Result<(), wefton_feature_ports::CheckError> {
    let project = tasks
        .report_root
        .store()
        .get("projects", &task.project_id)?;
    let required = project.as_ref().is_some_and(|project| {
        let Some(JsonValue::Object(policy)) = project.fields.get("policy") else {
            return false;
        };
        let as_array = |key| match policy.get(key) {
            Some(JsonValue::Array(values)) => Some(values),
            _ => None,
        };
        as_array("requiredChecks")
            .or_else(|| as_array("required_checks"))
            .is_some_and(|names| {
                names
                    .iter()
                    .any(|name| matches!(name, JsonValue::String(_)))
            })
    });
    if required
        || task
            .meta
            .as_ref()
            .is_some_and(|meta| !meta.checks.is_empty())
    {
        return Err(wefton_feature_ports::CheckError::refused(
            &required,
            refuse(
                ErrorCode::Unsupported,
                "runner_checks_platform_unsupported",
                "Configured automatic shell checks are not supported on this platform",
            ),
        ));
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod claim_tests {
    fn refused(
        result: Result<(), wefton_feature_ports::CheckError>,
    ) -> wefton_foundation::core_error::WeftonError {
        match result {
            Err(wefton_feature_ports::CheckError::Refused(refusal)) => refusal.into_error(),
            Err(wefton_feature_ports::CheckError::Machine(error)) => {
                panic!("expected refusal, got machine error: {error:?}")
            }
            Ok(()) => panic!("expected refusal"),
        }
    }

    #[test]
    fn a_prefix_names_head_only_when_head_starts_with_it() {
        let head = "0123456789abcdef0123456789abcdef01234567";
        let expected = "TASK_REPORT t: COMPLETE x";
        for claim in [&head[..12], head] {
            assert!(
                super::require_claim(Some(claim), head, true, true, expected).is_ok(),
                "{claim}"
            );
        }
        for claim in [Some(&head[..11]), Some("0123456789ac")] {
            assert!(
                super::require_claim(claim, head, true, true, expected).is_err(),
                "{claim:?}"
            );
        }
    }

    #[test]
    fn a_wrong_or_missing_claim_is_noted_never_refused() {
        let head = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(super::claim_note(Some(head), head), None);
        assert_eq!(super::claim_note(Some(&head[..12]), head), None);
        for claim in [
            None,
            Some(&head[..11]),
            Some("aaaaaaaabbbbccccddddeeeeffff000011112222"),
        ] {
            let note = super::claim_note(claim, head).expect("a note, not a refusal");
            assert!(note.contains(&format!("tip={head}")), "{note}");
            assert!(note.contains("filed tip"), "{note}");
        }
    }

    #[test]
    fn a_bare_done_names_no_commit_and_is_refused_with_the_line() {
        let head = "0123456789abcdef0123456789abcdef01234567";
        let expected = "TASK_REPORT t: COMPLETE x";
        // A bare "done" carries no evidence: refused with the exact line.
        let error = refused(super::require_claim(None, head, true, false, expected));
        assert!(error.message.contains(expected), "{}", error.message);
        assert!(
            error.message.contains(&format!("tip={head}")),
            "{}",
            error.message
        );
        // No completion head, or a broken tip= word, is refused with the
        // exact line.
        for (complete, word) in [(false, false), (false, true), (true, true)] {
            let error = refused(super::require_claim(None, head, complete, word, expected));
            assert!(error.message.contains(expected), "{}", error.message);
        }
    }
}

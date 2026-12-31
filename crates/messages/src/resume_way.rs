//! One printed command that sets a failed turn going again, on the kept work.
//!
//! A turn that failed before it delivered is re-driven by exactly one
//! command, named by the request kind: a worker's `TASK_ASSIGN` by
//! asking the same seat for the same task again (its folder kept
//! everything, the retry brief lists it); a reviewer's `REVIEW_REQUEST`
//! by assigning the review again; a `QUESTION`, with a task or without
//! one, by re-sending the same message by its id — the full text, the
//! type, with an answer wanted. Anything else points at the inbox,
//! where the leader decides. Callers that must not repeat (a live
//! turn, delivered work) refuse with their reason and name their own
//! other way.

/// The one command that re-drives the failed turn, as words (render with
/// [`wefton_foundation::next_command::command`]).
pub fn resume_words(
    kind: &str,
    seat: &str,
    task: Option<&str>,
    project: &str,
    actor: &str,
    message_id: Option<&str>,
) -> Vec<String> {
    let task = task.filter(|task| !task.trim().is_empty());
    let seat = seat.trim();
    match (kind, task) {
        ("TASK_ASSIGN", Some(task)) => vec![
            "agent".into(),
            "ask".into(),
            "--agent".into(),
            seat.into(),
            "--task".into(),
            task.into(),
            "--project".into(),
            project.into(),
            "--actor".into(),
            actor.into(),
        ],
        ("REVIEW_REQUEST", Some(task)) => vec![
            "review".into(),
            "assign".into(),
            task.into(),
            "--reviewer".into(),
            seat.into(),
            "--project".into(),
            project.into(),
            "--actor".into(),
            actor.into(),
        ],
        ("QUESTION", _) => {
            let Some(id) = message_id.filter(|id| !id.trim().is_empty()) else {
                return inbox_words(project, actor);
            };
            vec![
                "message".into(),
                "resend".into(),
                "--id".into(),
                id.into(),
                "--project".into(),
                project.into(),
                "--actor".into(),
                actor.into(),
            ]
        }
        _ => inbox_words(project, actor),
    }
}

fn inbox_words(project: &str, actor: &str) -> Vec<String> {
    vec![
        "inbox".into(),
        "--project".into(),
        project.into(),
        "--actor".into(),
        actor.into(),
    ]
}

/// The bilingual sentence that carries the command in refusals and notices.
pub fn resume_sentence(words: &[String]) -> String {
    let command = wefton_foundation::next_command::command(words);
    format!(
        "to set the failed turn going again on its kept work, run `{command}` / 若要接續失敗的回合，請執行 `{command}`"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(words: &[String]) -> String {
        wefton_foundation::next_command::command(words)
    }

    #[test]
    fn worker_resumes_by_asking_again() {
        let words = resume_words(
            "TASK_ASSIGN",
            "w1",
            Some("task_1"),
            "p",
            "human:a",
            Some("m1"),
        );
        assert_eq!(
            joined(&words),
            "wefton agent ask --agent w1 --task task_1 --project p --actor human:a",
        );
    }

    #[test]
    fn reviewer_resumes_by_assigning_again() {
        let words = resume_words(
            "REVIEW_REQUEST",
            "r1",
            Some("task_1"),
            "p",
            "human:a",
            Some("m1"),
        );
        assert_eq!(
            joined(&words),
            "wefton review assign task_1 --reviewer r1 --project p --actor human:a"
        );
    }

    #[test]
    fn question_resends_the_same_message_by_id() {
        for task in [Some("task_1"), None] {
            let words = resume_words("QUESTION", "w1", task, "p", "human:a", Some("m9"));
            assert_eq!(
                joined(&words),
                "wefton message resend --id m9 --project p --actor human:a",
                "{task:?}"
            );
        }
    }

    #[test]
    fn unknown_kind_points_at_the_inbox() {
        let words = resume_words("INFO", "w1", Some("task_1"), "p", "human:a", Some("m1"));
        assert_eq!(joined(&words), "wefton inbox --project p --actor human:a");
        let words = resume_words("QUESTION", "w1", None, "p", "human:a", None);
        assert_eq!(joined(&words), "wefton inbox --project p --actor human:a");
    }
}

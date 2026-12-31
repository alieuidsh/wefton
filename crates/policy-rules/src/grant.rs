use crate::rbac::AgentRole;

const GRANT_HEADING: &str = "Session permission (set by wefton when this session was opened):";
const READ_ONLY_LINE: &str =
    "This session is READ-ONLY: do not create, edit or delete files; answer from reading only.";
const REVIEWER_READ_LINE: &str = "Work only in your disposable review copy at /work (writable) and the private temp folder (/review-tmp, /scratch, /tmp); the worker worktree and /ref mounts stay read-only. You may install dependencies and run tests and probes in your copy (network follows the project sandbox policy); the container keeps the reviewer limits. Record one CHECK <name>: exit <code> line per command you ran; a PASS with no CHECK line is recorded as a read-only review. If a file, log or context is missing, send one QUESTION: <what you need> line to the leader instead of guessing. Name each requested check you could not run and say why; do not claim that check passed (do not FAIL solely for that).";
const INSTALL_SCOPE_LINE: &str = "You may install the packages your work needs inside this sandbox; network access follows the project sandbox policy, and mounted source folders stay read-only.";

fn report_style(final_line: &str, tail: &str) -> String {
    format!(
        "Reply to the leader in English, whatever language the brief uses. Be terse: no greeting, no restating the brief, no narration of steps. Give only the result, the evidence (commands with exit codes, file:line), what you did not verify, and the required final line ({final_line}).{tail} Do not narrate between tool calls or announce what you are about to do; work silently and write only the final reply."
    )
}

fn worker_report_style() -> String {
    report_style("TASK_REPORT", "")
}

fn reviewer_report_style() -> String {
    report_style(
        "VERDICT",
        " List findings one per line with file:line, then the fix suggestion.",
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantInput {
    pub write: bool,
    pub worktree: Option<String>,
    pub role: Option<crate::rbac::AgentRole>,
}

pub fn grant_text(input: &crate::grant::GrantInput) -> String {
    if matches!(input.role, Some(AgentRole::Reviewer)) {
        return [GRANT_HEADING, REVIEWER_READ_LINE, &reviewer_report_style()].join("\n");
    }
    let worker = matches!(input.role, Some(AgentRole::Worker | AgentRole::Researcher));
    let worktree = input
        .worktree
        .as_deref()
        .filter(|w| !w.is_empty() && !w.chars().any(|c| c <= '\u{1f}'));
    if let (true, true, Some(worktree)) = (input.write, worker, worktree) {
        let write_line = format!(
            "You may create and edit files inside your worktree {worktree}. Reference mounts are read-only."
        );
        return [
            GRANT_HEADING,
            &write_line,
            INSTALL_SCOPE_LINE,
            &worker_report_style(),
        ]
        .join("\n");
    }
    if worker {
        return [GRANT_HEADING, READ_ONLY_LINE, &worker_report_style()].join("\n");
    }
    [GRANT_HEADING, READ_ONLY_LINE].join("\n")
}

pub fn session_instruction_text(shared_text: Option<&str>, identity: &str, grant: &str) -> String {
    let own = format!("{identity}\n{grant}\n");
    match shared_text {
        None => own,
        Some(shared) => format!("{shared}\n\n---\n\n{own}"),
    }
}

pub fn report_style_line(role: crate::rbac::AgentRole) -> Option<String> {
    match role {
        AgentRole::Worker | AgentRole::Researcher => Some(worker_report_style()),
        AgentRole::Reviewer => Some(reviewer_report_style()),
        AgentRole::Leader | AgentRole::Dispatcher | AgentRole::Integrator => None,
    }
}

mod cursor;
mod poll;
pub(crate) mod runs;
pub(crate) mod scan;

#[derive(Clone)]
pub struct EventWaiter {
    pub(crate) _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    pub(crate) _query: crate::msg_query::MessageQuery,
    pub(crate) _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    git: Option<std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>>,
}

pub fn event_waiter(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _query: crate::msg_query::MessageQuery,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::wait_events::EventWaiter {
    EventWaiter {
        _state,
        _agents,
        _query,
        _clock,
        git: None,
    }
}

impl EventWaiter {
    pub(crate) fn with_git(
        mut self,
        git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ) -> Self {
        self.git = Some(git);
        self
    }

    // gitrepo-reviewed: project_main
    fn project_main(&self, project: &str) -> Option<String> {
        use wefton_feature_ports::task_wait::{main_tip, project_repository};
        let store = self._state.store();
        let row = store.get("projects", project).ok()??;
        let repo = project_repository(store, project)?;
        let git = self.git.as_ref()?;
        let verified = wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields);
        let whose = wefton_foundation::git_repo::GitRepo::project_record_or_legacy(verified, &repo);
        // The project's own main branch, by the one function that knows it.
        wefton_feature_ports::main_ref::resolve_project_row_main(&row, |full_ref| {
            let args = ["rev-parse", "--verify", "--quiet", full_ref].map(str::to_owned);
            let reply = git.run_git_with_timeout(
                &repo,
                &args,
                &Default::default(),
                std::time::Duration::from_secs(2),
                &whose,
            );
            Ok(reply
                .ok()
                .filter(|reply| reply.exit_code == 0)
                .and_then(|reply| main_tip(&reply.stdout)))
        })
        .ok()
        .map(|main| main.oid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitKind {
    Message,
    Run,
    Any,
}

pub fn default_wait_poll_ms() -> u64 {
    1500
}

pub fn default_wait_timeout_s() -> u64 {
    600
}

pub fn max_wait_timeout_s() -> u64 {
    3600
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitCursor {
    pub message_seq: Option<u64>,
    pub audit_seq: Option<u64>,
    pub run_ended_ms: Option<u64>,
}

pub fn parse_wait_cursor(
    raw: Option<&str>,
) -> Result<crate::wait_events::WaitCursor, wefton_foundation::core_error::WeftonError> {
    cursor::parse_wait_cursor(raw)
}

pub fn format_wait_cursor(cursor: &crate::wait_events::WaitCursor) -> String {
    cursor::format_wait_cursor(cursor)
}

pub fn cursor_open_hash(raw: Option<&str>) -> Option<String> {
    cursor::cursor_open_hash(raw)
}

pub fn with_open_hash(cursor: &str, hash: &str) -> String {
    cursor::with_open_hash(cursor, hash)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitEventKind {
    Message,
    UsageAlert,
    TaskReported,
    TaskBlocked,
    TaskFailed,
    Escalation,
    RunDone,
    RunFailed,
}

fn status_command(kind: &str, project: &str, actor: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&[kind, "status"])
        .flag("project", project)
        .flag("actor", actor)
        .to_string()
}

#[cfg(test)]
mod quoted_status_tests {
    #[test]
    fn status_commands_quote_untrusted_flags() {
        for kind in ["runner", "usage"] {
            let actual = super::status_command(kind, "-p; touch x", "agent:$(touch x)");
            assert_eq!(
                actual,
                format!("wefton {kind} status --project='-p; touch x' --actor 'agent:$(touch x)'")
            );
        }
    }
}

/// Next step for a refused worker report, in English and zh-TW, keyed by the
/// stable reason code carried on the refusal audit record. Unknown reasons
/// fall back to the generic resend line so every refusal stays actionable.
pub fn report_refused_next_step(task_id: &str, reason: &str) -> (String, String) {
    let owned = |en: &str, zh: &str| (en.to_string(), zh.to_string());
    let task = if task_id == "-" || task_id.is_empty() {
        "<task>"
    } else {
        task_id
    };
    if matches!(reason, "worker_reply_blocker" | "worker_reply_question") {
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
            .raw("<worker>")
            .raw("\"<answer>\"")
            .flag_or_placeholder("task", task, "<task>")
            .flag_raw("actor", "<actor>");
        let zh = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
            .raw("<工作者>")
            .raw("\"<答覆>\"")
            .flag_or_placeholder("task", task, "<task>")
            .flag_raw("actor", "<actor>");
        return (
            format!("Answer the worker's question with `{command}`; the work goes on by itself"),
            format!("用 `{zh}` 回答工作者的問題；工作會自己繼續"),
        );
    }
    if reason == "report_same_commit" {
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
            .raw("<worker>")
            .raw("\"<text>\"")
            .flag_or_placeholder("task", task, "<task>");
        let zh = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
            .raw("<工作者>")
            .raw("\"<文字>\"")
            .flag_or_placeholder("task", task, "<task>");
        return (
            format!(
                "The worker reported the commit the review failed; tell it what to change with `{command}`"
            ),
            format!("工作者回報了審查未通過的同一個提交；請用 `{zh}` 說明要改什麼"),
        );
    }
    if matches!(
        reason,
        "join_foreign_merge" | "join_wrong_parent" | "join_octopus"
    ) {
        use wefton_feature_ports::messages::WORKER_REPORT_TIP_FIELD;
        let report =
            format!("TASK_REPORT {task}: COMPLETE{WORKER_REPORT_TIP_FIELD} <one sentence>");
        return (
            format!(
                "Tell the worker to redo the merge (`git fetch origin`, reset to the passed commit, `git merge` main, resolve by hand) and report it with `{report}`"
            ),
            format!(
                "請工作者重做合併（`git fetch origin`、回到通過的提交、`git merge` 主分支、手工解決）並以 `{report}` 回報"
            ),
        );
    }
    let (en, zh) = match reason {
        "worktree_unconfirmed"
        | "worktree_branch_mismatch"
        | "worktree_dirty"
        | "worktree_status_limit"
        | "report_owner_unconfirmed" => (
            "Confirm the assigned worktree and commit, then ask the worker to resend the report",
            "確認指派的工作區與提交後，請工作者重送報告",
        ),
        "report_changes_hidden" => (
            "The commit changes files that are hidden from agents (`wefton inbox` names them). Ask the worker to take them out (git reset <start commit> -- <path>, then commit) and to report the new commit; make a change that is wanted in the project yourself",
            "提交變更了對代理隱藏的檔案（`wefton inbox` 會列出）。請工作者移除（git reset <起點提交> -- <路徑> 後再提交）並回報新的提交；確實需要的變更請自行在專案中修改",
        ),
        "report_tip_mismatch" if cfg!(windows) => (
            "Ask the worker to resend with tip=<exact worktree commit>",
            "請工作者以 tip=<正確提交> 重送報告",
        ),
        "worker_complete_tip_missing" if cfg!(windows) => (
            "Ask the worker to resend COMPLETE with tip=<commit, 12+ hex>",
            "請工作者補上 tip=<提交，至少 12 位十六進位> 重送 COMPLETE 報告",
        ),
        "report_tip_mismatch" | "worker_complete_tip_missing" => (
            "Ask the worker to resend COMPLETE after committing on its assigned branch",
            "請工作者在指派的分支提交成果後重送 COMPLETE 報告",
        ),
        "worker_report_task_mismatch" | "worker_report_malformed" => {
            return (
                format!(
                    "Ask the worker to resend with TASK_REPORT {task}: <STATUS> on its own line"
                ),
                format!("請工作者重送，並把 TASK_REPORT {task}: <狀態> 單獨寫一行"),
            );
        }
        "worker_report_status_unsupported" => (
            "Ask the worker to resend with status COMPLETE or PARTIAL",
            "請工作者以 COMPLETE 或 PARTIAL 狀態重送",
        ),
        "worker_report_missing" => (
            "Ask the worker to send a TASK_REPORT for this task",
            "請工作者為此任務送出 TASK_REPORT",
        ),
        "leader_words_waiting" => (
            "The worker was asked again with the leader's waiting words; its next report finishes the task",
            "已帶著等待中的領導者指示重新詢問工作者；它的下一次回報會完成任務",
        ),
        "runtime_topic_declined" => (
            "Use another vendor with the task text unchanged",
            "請使用其他廠商並保持任務文字不變",
        ),
        "invalid_research_report" => (
            "Fix the report target and ask for the report again",
            "請修正報告對象後重新要求報告",
        ),
        _ => ("Ask the worker to resend the report", "請工作者重送報告"),
    };
    owned(en, zh)
}

/// One leader-visible line for a refused report: the task, the stable reason
/// code and the bilingual next step. Shared by `wait` and `runner status`
/// so both surfaces name the same reason and the same next step.
pub fn refused_report_text(task_id: &str, reason: &str) -> String {
    let (en, zh) = report_refused_next_step(task_id, reason);
    if task_id == "-" || task_id.is_empty() {
        format!("report refused ({reason}): {en} / {zh}")
    } else {
        let status = match reason {
            "worker_report_missing" => "no report line / 找不到報告行",
            "runtime_topic_declined" => "runtime declined the topic / 執行環境拒絕此主題",
            _ => "report refused / 拒絕報告",
        };
        let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
            .arg(task_id)
            .flag_raw("actor", "<actor>");
        format!("task {task_id} {status} ({reason}) at `{show}`. {en} / {zh}")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaitEvent {
    pub seq: String,
    pub kind: crate::wait_events::WaitEventKind,
    pub agent: String,
    pub text: String,
    pub at: Option<std::time::SystemTime>,
    pub record: wefton_foundation::core_error::JsonValue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaitResult {
    pub timeout: bool,
    pub events: Vec<crate::wait_events::WaitEvent>,
    pub cursor: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitRequest {
    pub project_id: String,
    pub actor_ref: String,
    pub agent: Option<String>,
    pub for_kinds: crate::wait_events::WaitKind,
    pub since: Option<String>,
    pub timeout_ms: u64,
    pub poll_ms: u64,
}

pub fn wait_for_events(
    waiter: &crate::wait_events::EventWaiter,
    request: &crate::wait_events::WaitRequest,
) -> Result<crate::wait_events::WaitResult, wefton_foundation::core_error::WeftonError> {
    poll::wait_for_events(waiter, request)
}

pub fn wait_lines(result: &crate::wait_events::WaitResult) -> Vec<String> {
    poll::wait_lines(result)
}

/// A delivered notice retains the event envelope used by machine readers.
/// Its text is the same marked and command-bound text as the human view.
pub fn notice_json(
    notice: wefton_state_ports::leader_inbox::Notice,
    text: &str,
) -> wefton_foundation::core_error::JsonValue {
    let mut event = scan::leader_notice(notice);
    event.text = text.into();
    poll::event_json(&event)
}

pub fn wait_json(
    result: &crate::wait_events::WaitResult,
) -> wefton_foundation::core_error::JsonValue {
    poll::wait_json(result)
}

pub fn dispatch_event_reader<'a>(
    state: &'a dyn wefton_state_ports::store::StatePorts,
    clock: &'a dyn wefton_execution_ports::clock::ClockPort,
) -> impl wefton_feature_ports::stall_zero::DispatchEventsPort + 'a {
    poll::DispatchEventReader {
        state,
        clock,
        projects: None,
    }
}

pub fn dispatch_event_reader_with_owner<'a>(
    state: &'a dyn wefton_state_ports::store::StatePorts,
    clock: &'a dyn wefton_execution_ports::clock::ClockPort,
    projects: &'a dyn wefton_feature_ports::projects::ProjectService,
) -> impl wefton_feature_ports::stall_zero::DispatchEventsPort + 'a {
    poll::DispatchEventReader {
        state,
        clock,
        projects: Some(projects),
    }
}

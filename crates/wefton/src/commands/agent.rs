use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
#[path = "agent_list.rs"]
mod agent_list;

#[cfg(target_os = "linux")]
#[path = "agent_linux.rs"]
mod agent_linux;
#[path = "agent_windows.rs"]
pub(crate) mod agent_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(agent_linux::agent as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    GroupEntry {
        group: "agent",
        linux,
        windows: Some(agent_windows::agent_route),
        windows_state: WindowsState::Native,
    }
}

/// The `agent_has_open_tasks` refusal with the exact command that hands
/// each held task over: `task hand-over` for a worker task, `review
/// assign` for a review — each with the real free seat the refusal
/// names, so it runs as printed. Without a free seat the line uses
/// words instead of a command, never a placeholder; a review can also
/// simply finish first. Other errors pass through unchanged. Shared by
/// the Linux and Windows retire handlers, so both name the same steps.
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn retire_open_tasks_commands(
    error: wefton_foundation::core_error::WeftonError,
    project: Option<&str>,
    actor: &str,
    data_dir: &std::path::Path,
    data_source: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::JsonValue;
    if !matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "agent_has_open_tasks")
    {
        return error;
    }
    let project = error
        .details
        .get("projectId")
        .and_then(|value| match value {
            JsonValue::String(project) if !project.is_empty() => Some(project.as_str()),
            _ => None,
        })
        .or(project)
        .unwrap_or("");
    if project.is_empty() {
        return error;
    }
    let Some(JsonValue::Array(tasks)) = error.details.get("tasks") else {
        return error;
    };
    if tasks.is_empty() {
        return error;
    }
    let mut lines = vec![error.message.clone()];
    for entry in tasks {
        let JsonValue::Object(fields) = entry else {
            continue;
        };
        let (Some(JsonValue::String(task)), Some(JsonValue::String(role))) =
            (fields.get("task"), fields.get("role"))
        else {
            continue;
        };
        // The refusal names a real free seat when one is free; the
        // command runs as printed. Otherwise words, never a command
        // with a placeholder.
        let target = match fields.get("target") {
            Some(JsonValue::String(target)) if !target.trim().is_empty() => Some(target.as_str()),
            _ => None,
        };
        if role == "reviewer" {
            let part = match (fields.get("part"), fields.get("area")) {
                (Some(JsonValue::String(part)), Some(JsonValue::String(area))) => {
                    Some((part, area))
                }
                _ => None,
            };
            match target {
                Some(seat) => {
                    let mut words = crate::next_commands::assign_round_words(
                        task,
                        project,
                        actor,
                        Some(seat),
                        data_dir,
                        data_source,
                    );
                    if let Some((part, area)) = part {
                        words.extend([
                            "--part".into(),
                            part.clone(),
                            "--area".into(),
                            area.clone(),
                        ]);
                    }
                    if fields.get("overrideDiversity") == Some(&JsonValue::Bool(true)) {
                        words.push("--override-diversity".into());
                    }
                    lines.push(format!(
                        "{task} ({role}): `{}` (or wait for the review to finish, then retire again / 或等待審查完成後再退役)",
                        wefton_foundation::next_command::command(&words)
                    ));
                }
                None => {
                    let scope = part.map_or_else(String::new, |(part, area)| {
                        format!(" part {part} area {area}")
                    });
                    lines.push(format!(
                        "{task} ({role}{scope}): no other reviewer is free; wait for the review to finish, then retire again / 沒有其他空閒的審查者；請等待審查完成後再退役"
                    ));
                }
            }
        } else {
            match target {
                Some(seat) => {
                    let words = crate::next_commands::handover_words(
                        task,
                        seat,
                        project,
                        actor,
                        data_dir,
                        data_source,
                    );
                    lines.push(format!(
                        "{task} ({role}): `{}`",
                        wefton_foundation::next_command::command(&words)
                    ));
                }
                None => lines.push(format!(
                    "{task} ({role}): no other idle worker is free; free or spawn one, then hand the task over to it / 沒有其他空閒的工人；請先釋出或新增一位工人，再將任務移交給它"
                )),
            }
        }
    }
    if matches!(error.details.get("truncated"), Some(JsonValue::Bool(true))) {
        lines.push(
            "and more; hand those over the same way / 還有更多；請以同樣方式移交".to_string(),
        );
    }
    let mut error = error;
    error.message = lines.join("\n");
    error
}

/// The agent reference shared by `agent retire`, `agent set-model` and `agent
/// resume`: `--agent <id-or-name>` or one positional id. A flag and a
/// positional that agree name the same agent; two different refs are refused.
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn agent_reference(
    flags: &crate::n01_commands::review_support::Flags,
    missing: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use crate::win_check::{win_failure as failure, win_usage as usage};
    use wefton_foundation::core_error::ErrorCode;
    match (flags.value("agent"), flags.words.as_slice()) {
        (Some(flag), [positional]) if flag == positional => Ok(flag.to_owned()),
        (Some(_), [_]) => Err(failure(
            ErrorCode::InvalidInput,
            "agent ref conflict: --agent differs from positional argument; pass one agent ref / agent 參照衝突：--agent 與位置參數不同；請只傳一個 agent 參照",
            "agent_ref_conflict",
        )),
        (Some(flag), []) => Ok(flag.to_owned()),
        (None, [positional]) => Ok(positional.clone()),
        _ => Err(usage(&format!(
            "{missing} (--agent <id-or-name> or one positional id)"
        ))),
    }
}

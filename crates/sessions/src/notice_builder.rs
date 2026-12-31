use std::collections::BTreeMap;

use wefton_foundation::core_error::JsonValue;
use wefton_foundation::redact::{RedactionDestination, redact_for_sink, scrub_secrets};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeLanguage {
    En,
    ZhTw,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TerminalNoticeInput {
    pub attempts: u64,
    pub changed_files: Vec<std::path::PathBuf>,
    pub report_path: Option<std::path::PathBuf>,
    pub failure_details: wefton_foundation::core_error::JsonValue,
    pub inspect_guidance: String,
    /// The seat's work folder, when the turn had one to leave work in.
    pub worktree: Option<String>,
    /// The one command that sets the turn going again on its kept work.
    pub resume: Option<String>,
    /// Ignored file names a hand-over cannot carry, at most 20.
    pub ignored_names: Vec<String>,
    /// How many ignored files there are in all.
    pub ignored_total: usize,
}

const NOTICE_BODY_MAX_BYTES: usize = 8192;

const CHANGED_PATH_DISPLAY_LIMIT: usize = 10;

// The notice carries its path lists twice and must fit in one settled reply,
// so each list is bounded; `count` stays the true total.
const CHANGED_PATH_KEEP_LIMIT: usize = 100;
const CHANGED_PATH_KEEP_BYTES: usize = 8 * 1024;

const TRUNCATION_MARKER: &str = "[truncated: ";

pub fn collect_report_path(changed_files: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    changed_files
        .iter()
        .find(|path| path_is_report(path))
        .cloned()
}

pub fn build_terminal_notice(
    request_id: &str,
    input: &crate::notice_builder::TerminalNoticeInput,
    language: crate::notice_builder::NoticeLanguage,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> wefton_foundation::redact::RedactedEvent {
    let report_path = input
        .report_path
        .clone()
        .or_else(|| collect_report_path(&input.changed_files));

    let path_strings: Vec<String> = input
        .changed_files
        .iter()
        .map(|path| path_to_notice_string(path.as_path(), held, CHANGED_PATH_KEEP_BYTES + 1))
        .collect();
    let count = path_strings.len();
    let display_paths: Vec<String> = input
        .changed_files
        .iter()
        .take(CHANGED_PATH_DISPLAY_LIMIT)
        .map(|path| path_to_notice_string(path.as_path(), held, 512))
        .collect();

    let report_text = report_path
        .as_ref()
        .map(|path| path_to_notice_string(path.as_path(), held, 512));
    let report_full = report_path
        .as_ref()
        .map(|path| path_to_notice_string(path.as_path(), held, CHANGED_PATH_KEEP_BYTES + 1))
        .filter(|path| path.len() <= CHANGED_PATH_KEEP_BYTES);
    let inspect_en = sanitize_notice_text(&input.inspect_guidance, held);
    let inspect_zh = sanitize_notice_text(&inspect_guidance_zh_tw(&input.inspect_guidance), held);

    let mut action_en = action_guidance_en(
        request_id,
        input.attempts,
        count,
        report_text.as_deref(),
        &inspect_en,
    );
    let mut action_zh = action_guidance_zh_tw(
        request_id,
        input.attempts,
        count,
        report_text.as_deref(),
        &inspect_zh,
    );
    if report_text
        .as_ref()
        .is_some_and(|shown| report_full.as_ref() != Some(shown))
    {
        if report_full.is_some() {
            action_en.push_str(" The full report path is in the message JSON report_path field.");
            action_zh.push_str(" 完整報告路徑請見訊息 JSON 的 report_path 欄位。");
        } else {
            action_en
                .push_str(" The report path exceeds the notice limit; inspect the run for it.");
            action_zh.push_str(" 報告路徑超過通知上限；請檢視執行紀錄。");
        }
    }

    // A failed turn's notice names what is there: the folder its work
    // lies in and the one command that goes on with it.
    let mut worktree_text: Option<String> = None;
    if let Some(folder) = input.worktree.as_deref().filter(|w| !w.trim().is_empty()) {
        let folder: String = folder.chars().take(512).collect();
        let folder = sanitize_notice_text(&folder, held);
        action_en.push_str(&format!(" Work folder: {folder}."));
        action_zh.push_str(&format!(" 工作資料夾：{folder}。"));
        worktree_text = Some(folder);
    }
    if input.ignored_total > 0 {
        let mut shown: Vec<String> = input
            .ignored_names
            .iter()
            .take(20)
            .map(|name| sanitize_notice_text(&name.chars().take(120).collect::<String>(), held))
            .collect();
        if input.ignored_total > shown.len() {
            shown.push(format!("+{} more", input.ignored_total - shown.len()));
        }
        let names = shown.join(", ");
        match worktree_text.as_deref() {
            Some(folder) => {
                action_en.push_str(&format!(" Ignored files stay in {folder}: {names}."));
                action_zh.push_str(&format!(" 忽略檔案留在 {folder}：{names}。"));
            }
            None => {
                action_en.push_str(&format!(" Ignored files: {names}."));
                action_zh.push_str(&format!(" 忽略檔案：{names}。"));
            }
        }
    }
    let mut resume_text: Option<String> = None;
    if let Some(resume) = input.resume.as_deref().filter(|r| !r.trim().is_empty()) {
        let resume: String = resume.chars().take(1024).collect();
        let resume = sanitize_notice_text(&resume, held);
        action_en.push_str(&format!(" To go on: `{resume}`."));
        action_zh.push_str(&format!(" 接續：`{resume}`。"));
        resume_text = Some(resume);
    }

    if let JsonValue::Object(details) = &input.failure_details {
        if matches!(details.get("reason"), Some(JsonValue::String(reason)) if reason == "review_resuming")
        {
            action_en = format!(
                "The review is scheduled to resume once in the same conversation, but admission may refuse it. If it does not resume, inspect the review. {inspect_en}"
            );
            action_zh = format!(
                "審查排定在同一工作階段自動接續一次，但准入程序可能拒絕；若未接續，請檢查審查。{inspect_zh}"
            );
        }
        let mut diagnostics = String::new();
        if let Some(JsonValue::String(exit)) = details.get("runtimeExit") {
            diagnostics.push_str(exit);
            diagnostics.push('\n');
        }
        if let Some(JsonValue::Array(commits)) = details.get("commits") {
            let ids: Vec<_> = commits
                .iter()
                .take(20)
                .filter_map(|id| match id {
                    JsonValue::String(id)
                        if id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                    {
                        Some(id.as_str())
                    }
                    _ => None,
                })
                .collect();
            if !ids.is_empty() {
                let more = if details.get("moreCommits") == Some(&JsonValue::Bool(true)) {
                    ", …"
                } else {
                    ""
                };
                diagnostics.push_str(&format!(
                    "Commits since this turn began: {}{more}\n",
                    ids.join(", ")
                ));
            }
        }
        if let (Some(JsonValue::String(tool)), Some(JsonValue::Number(ms))) =
            (details.get("lastTool"), details.get("lastToolMs"))
            && let Some(ms) = ms.as_u64()
        {
            diagnostics.push_str(&format!("Last tool ({ms} ms) / 最後執行的工具：{tool}\n"));
        }
        if let Some(JsonValue::String(stderr)) = details.get("stderrTail") {
            let tail = if stderr.is_empty() {
                "No stderr was recorded."
            } else {
                stderr.as_str()
            };
            diagnostics.push_str(&format!("App-server stderr / 執行環境錯誤輸出：\n{tail}\n"));
        }
        action_en.insert_str(0, &diagnostics);
    }

    if let JsonValue::Object(details) = &input.failure_details
        && let Some(JsonValue::Array(names)) = details.get("runningProcesses")
    {
        let names: Vec<_> = names
            .iter()
            .filter_map(|name| match name {
                JsonValue::String(name) => Some(sanitize_notice_text(name, held)),
                _ => None,
            })
            .collect();
        if !names.is_empty() {
            let names = names.join(", ");
            action_en =
                format!("Processes still running when the turn ended: {names}. {action_en}");
            action_zh = format!("回合結束時仍在執行的程序：{names}。{action_zh}")
        }
    }

    // Refusals are told on every end of a turn: the terminal
    // notice renders them from the result's (or the error's) fields.
    // The leader text is already bilingual, so it stands once.
    if let JsonValue::Object(details) = &input.failure_details
        && let Some(JsonValue::String(refusals)) = details.get("refusals")
        && !refusals.is_empty()
    {
        action_en = format!("{refusals} {action_en}");
    }
    if let JsonValue::Object(details) = &input.failure_details
        && details.contains_key("limitResource")
        && let Some(JsonValue::String(detail)) = details.get("detail")
    {
        let action = match language {
            NoticeLanguage::En => &mut action_en,
            NoticeLanguage::ZhTw => &mut action_zh,
        };
        *action = format!("{detail} {action}");
    }
    if let JsonValue::Object(details) = &input.failure_details
        && matches!(details.get("reason"), Some(JsonValue::String(reason)) if reason == "QUOTA_WAIT")
    {
        let runtime = quota_detail(details.get("runtime"));
        let model = quota_detail(details.get("model"));
        let resets_in = quota_detail(details.get("quotaResetsInMs"));
        let resets_at = quota_detail(details.get("quotaResetsAt"));
        let prefix = format!(
            " runtime {} model {}",
            runtime.as_deref().unwrap_or("unknown"),
            model.as_deref().unwrap_or("unknown")
        );
        let reset_en = resets_in
            .as_ref()
            .map(|v| format!(", resets in {v} ms"))
            .unwrap_or_default();
        let reset_zh = resets_in
            .as_ref()
            .map(|v| format!("，將於 {v} 毫秒後重置"))
            .unwrap_or_default();
        let at_en = resets_at
            .as_ref()
            .map(|v| format!(" (about {v})"))
            .unwrap_or_default();
        let at_zh = resets_at
            .as_ref()
            .map(|v| format!("（約 {v}）"))
            .unwrap_or_default();
        // The quota hint names an installed command, checked against
        // the command table: `wefton message retry <id> --actor human:<name>`.
        let retry = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "retry"])
            .arg(request_id)
            .flag_raw("actor", "human:<name>");
        action_en.push_str(&format!(
                "{prefix} quota used up{reset_en}{at_en}, not retried; the message stays retryable with: {retry}."
            ));
        action_zh.push_str(&format!(
                " 執行環境 {} 模型 {} 配額已用盡{reset_zh}{at_zh}；未重試；此訊息仍可使用 {retry} 重試。",
                runtime.as_deref().unwrap_or("unknown"), model.as_deref().unwrap_or("unknown")
            ));
    }

    if let JsonValue::Object(details) = &input.failure_details
        && matches!(details.get("reason"), Some(JsonValue::String(reason)) if reason == "model_not_found")
        && let Some(JsonValue::String(detail)) = details.get("detail")
        && !detail.is_empty()
    {
        let detail = sanitize_notice_text(detail, held);
        action_en = format!("CLI refusal: {detail}. {action_en}");
        action_zh = format!("CLI 回覆：{detail}。{action_zh}");
    }

    let mut failure_details = scrub_json_value(&input.failure_details, held);
    if let JsonValue::Object(map) = &mut failure_details {
        map.insert(
            "changedFiles".to_string(),
            changed_files_json(count, &path_strings, &display_paths),
        );
        if let Some(report) = &report_full {
            map.insert(
                "reportPaths".to_string(),
                JsonValue::Array(vec![JsonValue::String(report.clone())]),
            );
        }
    }

    let head = match language {
        NoticeLanguage::En => format!("{action_en} {action_zh}"),
        NoticeLanguage::ZhTw => format!("{action_zh} {action_en}"),
    };
    let codex_quota_wait = !head.contains(wefton_usage_rules::present::CODEX_RESET_NOTICE)
        && matches!(&input.failure_details, JsonValue::Object(details)
        if matches!(details.get("reason"), Some(JsonValue::String(reason)) if reason == "QUOTA_WAIT")
            && matches!(details.get("runtime"), Some(JsonValue::String(runtime)) if runtime == "openai.codex"));
    let extra = if codex_quota_wait {
        wefton_usage_rules::present::CODEX_RESET_NOTICE.len() + 1
    } else {
        0
    };
    let mut body = bounded_notice_body(&head, held, NOTICE_BODY_MAX_BYTES.saturating_sub(extra));
    if codex_quota_wait {
        body.push('\n');
        body.push_str(wefton_usage_rules::present::CODEX_RESET_NOTICE);
    }

    let mut payload = BTreeMap::from([
        (
            "request_id".to_string(),
            JsonValue::String(request_id.to_string()),
        ),
        (
            "attempts".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                input.attempts,
            )),
        ),
        (
            "changed_files".to_string(),
            changed_files_json(count, &path_strings, &display_paths),
        ),
        ("failure_details".to_string(), failure_details),
        (
            "inspect_guidance".to_string(),
            JsonValue::Object(BTreeMap::from([
                ("en".to_string(), JsonValue::String(inspect_en)),
                ("zh_tw".to_string(), JsonValue::String(inspect_zh)),
            ])),
        ),
        (
            "action_guidance".to_string(),
            JsonValue::Object(BTreeMap::from([
                ("en".to_string(), JsonValue::String(action_en.clone())),
                ("zh_tw".to_string(), JsonValue::String(action_zh.clone())),
            ])),
        ),
        (
            "text".to_string(),
            JsonValue::Object(BTreeMap::from([
                ("en".to_string(), JsonValue::String(action_en.clone())),
                ("zh_tw".to_string(), JsonValue::String(action_zh.clone())),
            ])),
        ),
        ("body".to_string(), JsonValue::String(body)),
    ]);
    if let Some(report) = report_full {
        payload.insert("report_path".to_string(), JsonValue::String(report));
    }
    if let Some(folder) = worktree_text {
        payload.insert("worktree".to_string(), JsonValue::String(folder));
    }
    if input.ignored_total > 0 {
        payload.insert(
            "ignoredNames".to_string(),
            JsonValue::Array(
                input
                    .ignored_names
                    .iter()
                    .take(20)
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        payload.insert(
            "ignoredTotal".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                input.ignored_total as u64,
            )),
        );
    }
    if let Some(resume) = resume_text {
        payload.insert("resumeCommand".to_string(), JsonValue::String(resume));
    }

    redact_for_sink(RedactionDestination::Ui, &JsonValue::Object(payload), held)
}

fn path_is_report(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with("-report.txt"))
}

fn path_to_notice_string(
    path: &std::path::Path,
    held: &wefton_foundation::redact::HeldValueRegistry,
    max_chars: usize,
) -> String {
    wefton_contracts::outside_text::OutsideText::new(path.to_string_lossy().into_owned())
        .plain_for_person(
            held,
            wefton_contracts::outside_text::PersonStyle::OneLine,
            max_chars,
        )
}

fn bounded_paths(paths: &[String]) -> Vec<JsonValue> {
    let mut bytes = 0;
    paths
        .iter()
        .take(CHANGED_PATH_KEEP_LIMIT)
        .take_while(|path| {
            bytes += path.len();
            bytes <= CHANGED_PATH_KEEP_BYTES
        })
        .cloned()
        .map(JsonValue::String)
        .collect()
}

fn changed_files_json(count: usize, paths: &[String], display_paths: &[String]) -> JsonValue {
    let kept = bounded_paths(paths);
    let omitted = kept.len() < paths.len();
    let mut record = BTreeMap::from([
        (
            "count".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                count as u64,
            )),
        ),
        ("paths".to_string(), JsonValue::Array(kept)),
        (
            "display_paths".to_string(),
            JsonValue::Array(bounded_paths(display_paths)),
        ),
    ]);
    if omitted {
        record.insert("omitted".to_string(), JsonValue::Bool(true));
    }
    JsonValue::Object(record)
}

fn action_guidance_en(
    request_id: &str,
    attempts: u64,
    changed_count: usize,
    report: Option<&str>,
    inspect: &str,
) -> String {
    let reports = report
        .map(|path| format!("; reports: {path}"))
        .unwrap_or_default();
    format!(
        "Worker request {request_id} failed after {attempts} attempt(s) with {changed_count} changed file(s){reports}. {inspect}"
    )
}

fn action_guidance_zh_tw(
    request_id: &str,
    attempts: u64,
    changed_count: usize,
    report: Option<&str>,
    inspect: &str,
) -> String {
    let reports = report
        .map(|path| format!("；報告：{path}"))
        .unwrap_or_default();
    format!(
        "工作者要求 {request_id} 已失敗（{attempts} 次嘗試，{changed_count} 個變更檔案{reports}）。{inspect}"
    )
}

fn inspect_guidance_zh_tw(en: &str) -> String {
    en.replace("Inspect the run with:", "檢視執行：")
}

fn sanitize_notice_text(text: &str, held: &wefton_foundation::redact::HeldValueRegistry) -> String {
    scrub_secrets(&strip_terminal_controls(text), held)
}

/// The kept-work sentence for notices built outside the builder (a turn
/// the limit ended): folder and resume command, sanitized, both
/// languages. Empty when neither is known.
pub fn kept_work_sentence(
    worktree: Option<&str>,
    resume: Option<&str>,
    held: &wefton_foundation::redact::HeldValueRegistry,
    ignored_names: &[String],
    ignored_total: usize,
) -> String {
    let mut out = String::new();
    let mut folder_text: Option<String> = None;
    if let Some(folder) = worktree.filter(|w| !w.trim().is_empty()) {
        let folder: String = folder.chars().take(512).collect();
        let folder = sanitize_notice_text(&folder, held);
        out.push_str(&format!(" Work folder: {folder}. / 工作資料夾：{folder}。"));
        folder_text = Some(folder);
    }
    if ignored_total > 0 {
        let mut shown: Vec<String> = ignored_names
            .iter()
            .take(20)
            .map(|name| sanitize_notice_text(&name.chars().take(120).collect::<String>(), held))
            .collect();
        if ignored_total > shown.len() {
            shown.push(format!("+{} more", ignored_total - shown.len()));
        }
        let names = shown.join(", ");
        match folder_text.as_deref() {
            Some(folder) => {
                out.push_str(&format!(
                    " Ignored files stay in {folder}: {names}. / 忽略檔案留在 {folder}：{names}。"
                ));
            }
            None => {
                out.push_str(&format!(" Ignored files: {names}. / 忽略檔案：{names}。"));
            }
        }
    }
    if let Some(resume) = resume.filter(|r| !r.trim().is_empty()) {
        let resume: String = resume.chars().take(1024).collect();
        let resume = sanitize_notice_text(&resume, held);
        out.push_str(&format!(" To go on: `{resume}`. / 接續：`{resume}`。"));
    }
    out
}

fn strip_terminal_controls(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{001b}' {
            i += 1;
            if i < chars.len() && chars[i] == ']' {
                i += 1;
                while i < chars.len() && chars[i] != '\u{0007}' && chars[i] != '\u{001b}' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '\u{0007}' {
                    i += 1;
                } else if i + 1 < chars.len() && chars[i] == '\u{001b}' && chars[i + 1] == '\\' {
                    i += 2;
                }
                continue;
            }
            if i < chars.len() && chars[i] == '[' {
                i += 1;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch.is_ascii_alphabetic() || ch == '@' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            continue;
        }
        let ch = chars[i];
        if ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t' {
            i += 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn scrub_json_value(
    value: &JsonValue,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> JsonValue {
    match value {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => value.clone(),
        JsonValue::String(text) => JsonValue::String(sanitize_notice_text(text, held)),
        JsonValue::Array(items) => JsonValue::Array(
            items
                .iter()
                .map(|item| scrub_json_value(item, held))
                .collect(),
        ),
        JsonValue::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), scrub_json_value(item, held)))
                .collect(),
        ),
    }
}

pub fn canonical_notice_bytes(value: &JsonValue) -> String {
    let mut out = String::new();
    push_canonical(value, &mut out);
    out
}

fn push_canonical(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n)) => {
            out.push_str(&n.to_string());
        }
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n)) => {
            out.push_str(&n.to_string());
        }
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Float(n)) => {
            if n.is_finite() {
                out.push_str(&format!("{n:?}"));
            } else {
                out.push_str("null");
            }
        }
        JsonValue::String(text) => push_escaped(text, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                push_canonical(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(fields) => {
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                push_escaped(key, out);
                out.push(':');
                push_canonical(item, out);
            }
            out.push('}');
        }
    }
}

fn push_escaped(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

fn quota_detail(value: Option<&JsonValue>) -> Option<String> {
    use wefton_foundation::core_error::JsonNumber;
    match value? {
        JsonValue::String(value) => Some(value.clone()),
        JsonValue::Number(JsonNumber::Signed(value)) => Some(value.to_string()),
        JsonValue::Number(JsonNumber::Unsigned(value)) => Some(value.to_string()),
        JsonValue::Number(JsonNumber::Float(value)) => Some(value.to_string()),
        _ => None,
    }
}

fn bounded_notice_body(
    head: &str,
    held: &wefton_foundation::redact::HeldValueRegistry,
    limit: usize,
) -> String {
    let head = sanitize_notice_text(head, held);
    if head.len() <= limit {
        return head;
    }
    let marker = format!("{TRUNCATION_MARKER}{} bytes]", head.len());
    let room = limit.saturating_sub(marker.len());
    format!("{}{marker}", &head[..head.floor_char_boundary(room)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::redact::redacted_event_value;

    fn input() -> TerminalNoticeInput {
        TerminalNoticeInput {
            attempts: 1,
            changed_files: vec![std::path::PathBuf::from("work.txt")],
            report_path: None,
            failure_details: JsonValue::Object(BTreeMap::from([(
                "commits".to_string(),
                JsonValue::Array(vec![JsonValue::String("a".repeat(40))]),
            )])),
            inspect_guidance: "Inspect the run with: wefton runner status --project p --json"
                .to_string(),
            worktree: Some("/data/seats/w1".to_string()),
            resume: Some(
                "wefton agent ask --agent w1 --task task_1 --project p --actor agent:lead"
                    .to_string(),
            ),
            ignored_names: vec!["cache/".to_string()],
            ignored_total: 1,
        }
    }

    #[test]
    fn failed_turn_notice_names_folder_and_resume_command() {
        let held = wefton_foundation::redact::held_value_registry();
        let event = build_terminal_notice("msg_1", &input(), NoticeLanguage::En, &held);
        let JsonValue::Object(payload) = redacted_event_value(&event).clone() else {
            panic!("notice payload is an object");
        };
        let body = match payload.get("body") {
            Some(JsonValue::String(body)) => body.clone(),
            other => panic!("notice body is text: {other:?}"),
        };
        assert!(body.contains("Work folder: /data/seats/w1."), "{body}");
        assert!(
            body.contains("To go on: `wefton agent ask --agent w1 --task task_1"),
            "{body}"
        );
        assert!(body.contains("工作資料夾：/data/seats/w1。"), "{body}");
        assert!(
            body.contains(&"a".repeat(40)),
            "commits since the turn began stay named: {body}"
        );
    }

    #[test]
    fn notice_without_folder_says_nothing_of_it() {
        let held = wefton_foundation::redact::held_value_registry();
        let mut without = input();
        without.worktree = None;
        without.resume = None;
        let event = build_terminal_notice("msg_1", &without, NoticeLanguage::En, &held);
        let JsonValue::Object(payload) = redacted_event_value(&event).clone() else {
            panic!("notice payload is an object");
        };
        let body = match payload.get("body") {
            Some(JsonValue::String(body)) => body.clone(),
            other => panic!("notice body is text: {other:?}"),
        };
        assert!(!body.contains("Work folder"), "{body}");
        assert!(!body.contains("To go on"), "{body}");
        assert!(!payload.contains_key("worktree"));
        assert!(!payload.contains_key("resumeCommand"));
    }

    #[test]
    fn failed_turn_notice_names_ignored_files_with_the_folder() {
        let held = wefton_foundation::redact::held_value_registry();
        let event = build_terminal_notice("msg_1", &input(), NoticeLanguage::En, &held);
        let JsonValue::Object(payload) = redacted_event_value(&event).clone() else {
            panic!("notice payload is an object");
        };
        let body = match payload.get("body") {
            Some(JsonValue::String(body)) => body.clone(),
            other => panic!("notice body is text: {other:?}"),
        };
        assert!(
            body.contains("Ignored files stay in /data/seats/w1: cache/."),
            "{body}"
        );
        assert!(
            body.contains("忽略檔案留在 /data/seats/w1：cache/。"),
            "{body}"
        );
        assert_eq!(
            payload.get("ignoredTotal"),
            Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(1)
            )),
            "{payload:?}"
        );
    }
}

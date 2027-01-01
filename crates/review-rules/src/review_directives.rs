#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectiveKind {
    Verdict,
    TaskReport,
    Review,
    Question,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewDirective {
    Verdict {
        index: String,
        verdict: crate::review_directives::Verdict,
        task_id: Option<String>,
        summary: String,
    },
    TaskReport {
        index: String,
        task_id: Option<String>,
        summary: String,
    },
    Review {
        index: String,
        task_id: Option<String>,
    },
    Question {
        index: String,
        question: String,
    },
    Malformed {
        index: String,
        kind: crate::review_directives::DirectiveKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictLine {
    pub verdict: crate::review_directives::Verdict,
    pub task_id: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLine {
    pub name: String,
    pub exit_code: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewRequestArgsInput {
    pub project_id: String,
    pub task: wefton_foundation::core_error::JsonValue,
    pub assigner: wefton_foundation::core_error::JsonValue,
    pub reviewer: wefton_foundation::core_error::JsonValue,
    pub assignee: Option<wefton_foundation::core_error::JsonValue>,
    pub author_alias: Option<String>,
    pub reviewer_mounts: Vec<wefton_foundation::core_error::JsonValue>,
    pub key: String,
    pub changed_files: Option<wefton_foundation::core_error::JsonValue>,
    pub artifact: Option<wefton_foundation::core_error::JsonValue>,
}

pub fn parse_verdict_line(line: &str) -> Option<crate::review_directives::VerdictLine> {
    let normalized = normalize_directive_line(line);
    let s = js_trim_start(&normalized);
    if !starts_word(s, "VERDICT") {
        return None;
    }
    let (verdict, task_id, text) = verdict_shape(s)?;
    Some(VerdictLine {
        verdict,
        task_id,
        text: text.unwrap_or_default(),
    })
}

pub fn directive_lines_of(text: &str) -> Vec<String> {
    let hidden = fence_hidden(text);
    let mut in_reason = false;
    let mut out = Vec::new();
    for (line, hidden) in split_lines(text).into_iter().zip(hidden) {
        if hidden {
            out.push(String::new());
            continue;
        }
        let normalized = normalize_directive_line(line);
        let starts = starts_keyword(js_trim_start(&normalized)).is_some();
        if in_reason && starts && line.starts_with([' ', '\t']) {
            out.push(format!("> {line}"));
            continue;
        }
        if starts {
            let lead = js_trim_start(&normalized);
            in_reason = starts_word(lead, "VERDICT") || starts_word(lead, "TASK_REPORT");
        }
        out.push(normalized);
    }
    out
}

const FAIL_RECORD_CLASSES: [&str; 12] = [
    "test-weak",
    "edge-case",
    "doc-mismatch",
    "process",
    "spec-gap",
    "brief-gap",
    "scope/authz",
    "budget",
    "reviewer-error",
    "stale-base",
    "map",
    "other",
];
const REVIEWER_SIDES: [&str; 8] = [
    "worker_model",
    "brief",
    "harness",
    "environment",
    "vendor_policy",
    "both",
    "none",
    "unknown",
];

pub fn review_directives_of(text: &str) -> Vec<crate::review_directives::ReviewDirective> {
    let lines = directive_lines_of(text);
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let index = format!("r{}", out.len());
        let s = js_trim_start(&lines[i]);
        let malformed = |kind| ReviewDirective::Malformed {
            index: index.clone(),
            kind,
        };
        if starts_word(s, "VERDICT") {
            if let Some((verdict, task_id, first)) = verdict_shape(s) {
                let (summary, end) = continuation(&lines, i, first.as_deref().unwrap_or(""));
                out.push(ReviewDirective::Verdict {
                    index,
                    verdict,
                    task_id,
                    summary,
                });
                i = end;
                continue;
            }
            out.push(malformed(DirectiveKind::Verdict));
        } else if starts_word(s, "TASK_REPORT") {
            if let Some((task_id, first)) =
                id_and_text(&s["TASK_REPORT".len()..]).and_then(checked_id)
            {
                let (summary, end) = continuation(&lines, i, first.as_deref().unwrap_or(""));
                out.push(ReviewDirective::TaskReport {
                    index,
                    task_id,
                    summary,
                });
                i = end;
                continue;
            }
            out.push(malformed(DirectiveKind::TaskReport));
        } else if starts_word(s, "REVIEW") {
            let rest = js_trim(&s["REVIEW".len()..]);
            let shaped = !has_line_break(rest) && (rest.is_empty() || is_task_id(rest));
            out.push(match shaped {
                true => ReviewDirective::Review {
                    index,
                    task_id: (!rest.is_empty()).then(|| rest.to_string()),
                },
                false => malformed(DirectiveKind::Review),
            });
        } else if starts_word(s, "QUESTION") {
            let body = question_body(s);
            let (question, end) = continuation(&lines, i, body.unwrap_or(""));
            if body.is_some() && !question.is_empty() {
                out.push(ReviewDirective::Question { index, question });
                i = end;
                continue;
            }
            out.push(malformed(DirectiveKind::Question));
        }
        i += 1;
    }
    out
}

pub fn review_question_of(text: &str) -> Option<String> {
    review_directives_of(text)
        .into_iter()
        .find_map(|directive| match directive {
            ReviewDirective::Question { question, .. } => Some(question),
            _ => None,
        })
}

fn report_revision(value: Option<&JsonValue>) -> Option<u64> {
    match value? {
        JsonValue::Number(JsonNumber::Unsigned(value)) => Some(*value),
        JsonValue::Number(JsonNumber::Signed(value)) => u64::try_from(*value).ok(),
        _ => None,
    }
}

fn runner_checks(task: &JsonValue, revision: &JsonValue) -> Option<JsonValue> {
    let evidence = field(task, "runnerEvidence")?;
    let recorded = report_revision(field(evidence, "reportRevision"))?;
    if report_revision(Some(revision)) != Some(recorded) {
        return None;
    }
    let JsonValue::Array(checks) = field(task, "checks")? else {
        return None;
    };
    let fields = ["name", "argv", "exitCode", "logSha256", "sourceHash"];
    Some(JsonValue::Array(
        checks
            .iter()
            .filter_map(|check| {
                let JsonValue::String(_) = field(check, "name")? else {
                    return None;
                };
                Some(JsonValue::Object(
                    fields
                        .into_iter()
                        .map(|key| {
                            (
                                key.into(),
                                field(check, key).cloned().unwrap_or(JsonValue::Null),
                            )
                        })
                        .collect(),
                ))
            })
            .collect(),
    ))
}

/// Render review notes with the sealed alias wherever the known author
/// identity occurs. Replace full paths and refs before the short seat name.
pub fn blind_author_text(text: &str, agent: &JsonValue, id: &str, alias: &str) -> String {
    let mut text = text.to_owned();
    for identity in [field(agent, "worktree"), field(agent, "branch")]
        .into_iter()
        .flatten()
        .filter_map(|value| match value {
            JsonValue::String(value) if !value.is_empty() => Some(value.as_str()),
            _ => None,
        })
    {
        text = text.replace(identity, alias);
        if identity.contains('\\') {
            text = text.replace(&identity.replace('\\', "/"), alias);
        }
    }
    if !id.is_empty() {
        text = text.replace(id, alias);
    }
    if let Some(JsonValue::String(name)) = field(agent, "name")
        && !name.is_empty()
    {
        let is_name_char = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '-';
        let sites: Vec<_> = text
            .match_indices(name)
            .filter_map(|(start, _)| {
                let end = start + name.len();
                if text[..start].chars().next_back().is_some_and(is_name_char)
                    || text[end..].chars().next().is_some_and(is_name_char)
                {
                    return None;
                }
                Some(start..end)
            })
            .collect();
        for site in sites.into_iter().rev() {
            text.replace_range(site, alias);
        }
    }
    text
}

pub fn review_request_args(
    input: &crate::review_directives::ReviewRequestArgsInput,
) -> wefton_contracts::proto_envelope::EnvelopeInput {
    let task = &input.task;
    let id = js_text(field(task, "id"));
    let worktree = input
        .assignee
        .as_ref()
        .and_then(|agent| present(field(agent, "worktree")))
        .cloned();
    let raw_criteria: Vec<String> = match field(task, "acceptanceCriteria") {
        Some(JsonValue::Array(items)) => items.iter().map(|item| js_text(Some(item))).collect(),
        _ => Vec::new(),
    };
    let criteria: Vec<String> = raw_criteria
        .iter()
        .map(|item| format!("- {item}"))
        .collect();
    let focus = present(field(task, "reviewFocus"))
        .map_or("Check the acceptance criteria.".to_string(), |v| {
            js_text(Some(v))
        });
    let mut summary = present(field(task, "summary")).map_or(String::new(), |v| js_text(Some(v)));
    if let (Some(alias), Some(author)) = (input.author_alias.as_deref(), input.assignee.as_ref()) {
        let id = js_text(field(author, "id").or_else(|| field(task, "assignee")));
        summary = blind_author_text(&summary, author, &id, alias);
    }
    let revision = present(field(task, "reportRevision"))
        .cloned()
        .unwrap_or(JsonValue::Number(JsonNumber::Unsigned(1)));
    let checks = runner_checks(task, &revision);
    let runner_report = checks.as_ref().map_or_else(String::new, |checks| {
        format!(
            "Runner-observed checks for report revision {} (JSON):\n{}\nYou may rerun these checks in the disposable review copy.\n",
            js_text(Some(&revision)),
            json_stringify(checks)
        )
    });
    let mounts: Vec<String> = input
        .reviewer_mounts
        .iter()
        .map(|mount| {
            let root =
                present(field(mount, "root")).map_or("/ref".to_string(), |v| js_text(Some(v)));
            format!("{root}/{}", js_text(field(mount, "alias")))
        })
        .collect();
    let mounts = if mounts.is_empty() {
        "the listed references".to_string()
    } else {
        mounts.join(", ")
    };
    let mut notes = Vec::new();
    let skipped = field(task, "reviewCopy").and_then(|copy| field(copy, "skippedSymlinks"));
    if let Some(JsonValue::Array(skipped)) =
        skipped.filter(|v| !matches!(v, JsonValue::Array(a) if a.is_empty()))
    {
        let listed: Vec<String> = skipped.iter().map(json_stringify).collect();
        notes.push(format!(
            "Skipped symlinks (outside the copied tree or unresolved): {}",
            listed.join(", ")
        ));
    }
    if let Some(unavailable) = field(task, "reviewCopyUnavailable").filter(|v| js_truthy(v)) {
        let reason = js_text(Some(unavailable));
        let fallback = if input.author_alias.is_some() {
            "Report checks you could not run."
        } else {
            "Use the worker tree read-only; report checks you could not run."
        };
        notes.push(format!("Disposable copy unavailable: {reason} {fallback}"));
    }
    let brief = match task {
        JsonValue::Object(fields) => wefton_contracts::dispatch_directives::task_brief(fields),
        _ => None,
    }
    .map_or_else(|| js_text(field(task, "description")), str::to_owned);
    let criteria_block = if raw_criteria.is_empty() || brief_carries_criteria(&brief, &raw_criteria)
    {
        String::new()
    } else {
        format!("Acceptance criteria:\n{}\n", criteria.join("\n"))
    };
    let mut text = format!(
        "Review task {id}: {brief}\n{criteria_block}Review focus:\n{focus}\nWorker report:\n{summary}\n{runner_report}Workspace: use the disposable copy named in your context pack. References: {mounts}\n{}\nCheck the premise of the brief first: verify only its stated facts about how things stand today against the code (its motive lines and goal are the order and its reason, not facts), and treat new code that nobody calls as a finding. Check availability with wefton review verdict --probe. A later complete command in this turn can replace the reason and findings for the same verdict. Say the verdict with the command wefton review verdict pass|fail --reason \"<reason>\" (a fail with --findings <file>); without a shell, begin the reply with VERDICT PASS: <reason> or VERDICT FAIL: <reason>\nImmediately after the FAIL verdict, include one line FAILREC class=<c> side=<s> evidence=<ref> for the earliest failure that was not recovered; with the command it is the first line of the findings. Classes: {}. Sides: {}. Evidence: audit event id or file:line followed by a space and a quote of at most 200 bytes.",
        notes.join("\n"),
        FAIL_RECORD_CLASSES.join(", "),
        REVIEWER_SIDES.join(", "),
    );
    let changed = input
        .changed_files
        .as_ref()
        .filter(|v| !matches!(v, JsonValue::Null));
    if let Some(changed) = changed {
        text = format!("{text} {}", changed_files_text(changed));
    }
    let mut body = BTreeMap::new();
    body.insert("text".to_string(), JsonValue::String(text));
    body.insert(
        "kind".to_string(),
        JsonValue::String("review_request".to_string()),
    );
    if let Some(task_id) = field(task, "id") {
        body.insert("taskId".to_string(), task_id.clone());
    }
    body.insert("reportRevision".to_string(), revision);
    body.insert("reportSummary".to_string(), JsonValue::String(summary));
    if let Some(checks) = checks {
        body.insert("runnerChecks".to_string(), checks);
    }
    if let Some(alias) = input.author_alias.as_deref() {
        // Blind review: the reviewer sees the author alias, never the author
        // identity. The sealed alias-to-author map stays in the ledger.
        body.insert(
            "assigneeAgentId".to_string(),
            JsonValue::String(alias.to_string()),
        );
        body.insert(
            "authorAlias".to_string(),
            JsonValue::String(alias.to_string()),
        );
    } else if let Some(assignee) = field(task, "assignee") {
        body.insert("assigneeAgentId".to_string(), assignee.clone());
    }
    // Blind review: the worker's own worktree path may identify the author,
    // so it stays out of the reviewer-facing body when the alias is enabled.
    let worktree = if input.author_alias.is_some() {
        JsonValue::Null
    } else {
        worktree.unwrap_or(JsonValue::Null)
    };
    body.insert("worktree".to_string(), worktree);
    let artifact = input.artifact.clone().unwrap_or(JsonValue::Null);
    if matches!(artifact, JsonValue::Null) {
        body.insert("artifact_unknown".to_string(), JsonValue::Bool(true));
    }
    body.insert("artifact".to_string(), artifact);
    if let Some(changed) = changed.filter(|v| js_truthy(v)) {
        body.insert("changedFiles".to_string(), changed.clone());
    }
    body.insert(
        "hops".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    let identity = |record: &JsonValue| {
        present(field(record, "id")).map_or(String::new(), |v| js_text(Some(v)))
    };
    wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: input.project_id.clone(),
        from: identity(&input.assigner),
        to: identity(&input.reviewer),
        message_type: wefton_contracts::proto_vocab::MessageType::Question,
        body,
        idempotency_key: input.key.clone(),
        task_id: present(field(task, "id")).map(|_| id.clone()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    }
}

pub fn review_checks_of(text: &str) -> Vec<crate::review_directives::CheckLine> {
    directive_lines_of(text)
        .iter()
        .filter_map(|line| check_line(line, false))
        .collect()
}

/// When classifying a repair, a reviewer may have included the output
/// after the exit status. This does not replace the host's checks or
/// relax the exact CHECK syntax used to prove a finding.
pub fn review_record_checks(text: &str) -> Vec<CheckLine> {
    let lines = directive_lines_of(text);
    let repair = lines.iter().any(|line| {
        js_trim_start(line)
            .strip_prefix("REPAIR:")
            .is_some_and(|detail| {
                let detail = js_trim(detail);
                !detail.is_empty() && !detail.eq_ignore_ascii_case("none")
            })
    });
    lines
        .iter()
        .filter_map(|line| check_line(line, repair))
        .collect()
}

pub fn has_verdict_line(text: &str) -> bool {
    review_directives_of(text)
        .iter()
        .any(|directive| matches!(directive, ReviewDirective::Verdict { .. }))
}

pub fn verdict_correction_text(task_id: &str) -> String {
    format!(
        "Your reply for task {task_id} has no verdict. Run wefton review verdict pass|fail --reason \"<reason>\", or reply with one line VERDICT PASS: <reason> or VERDICT FAIL: <reason> (keep the colon; no task id is needed), then your findings. If you are waiting for an answer to your QUESTION, say so and do not add a verdict.",
    )
}

pub fn needs_verdict_correction(reply: &str) -> bool {
    !has_verdict_line(reply) && review_question_of(reply).is_none()
}

pub fn review_request_key(
    task_id: &str,
    reviewer_id: &str,
    report_revision: u64,
    rework_round: u32,
    artifact_head: &str,
    artifact_diff_sha256: &str,
) -> String {
    let parts = format!(
        "{task_id}|{reviewer_id}|{report_revision}|{rework_round}|{artifact_head}|{artifact_diff_sha256}"
    );
    format!("review-request:{}", interim_digest(&parts))
}

/// The rework request key. The key carries the id of the verdict that caused
/// this request — the failed review's id, or, for a request that comes from
/// a failed check, its report revision, check name, and check run id — and
/// nothing else. The same verdict recorded or sent twice gives the same key
/// and one request; a new verdict always gives a new key, whatever the round
/// counters say.
pub fn rework_request_key(task_id: &str, cause_id: &str) -> String {
    format!(
        "review-rework:{}",
        interim_digest(&format!("{task_id}|{cause_id}"))
    )
}

/// The rework limit notice key. Like the request key it is keyed with the id
/// of the verdict that caused it, but digested: the raw `task:author:cause`
/// form is 129 chars with full-length ids, one past the 128-char message id
/// rule, so every limit send with it is refused as an invalid envelope.
pub fn rework_limit_key(task_id: &str, author_id: &str, cause_id: &str) -> String {
    format!(
        "rework-limit:{}",
        interim_digest(&format!("{task_id}|{author_id}|{cause_id}"))
    )
}

pub fn focus_char_cap() -> usize {
    FOCUS_CHAR_CAP
}

use crate::orch_evidence::{
    drop_marker_before_colon, is_colon, is_marker, js_trim, js_trim_start, split_lines,
    starts_word, strip_bullet, take_chars,
};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::name_bounds::is_js_space;

const FOCUS_CHAR_CAP: usize = 8000;
// Only a guard against a runaway reply; what is past it stays in the reply itself.
const MAX_REASON_CHARS: usize = 200_000;
const MAX_REASON_LINES: usize = 4_000;
const CUT_MARKER: &str = "[…cut; the whole text is in the reply]";
const KEYWORDS: [&str; 12] = [
    "VERDICT",
    "TASK_REPORT",
    "REVIEW",
    "SEND",
    "DISPATCH",
    "RETURN",
    "SEATS_NEEDED",
    "GPU_GRANT",
    "GPU_REVOKE",
    "GPU_REQUEST",
    "GPU_JOB",
    "GPU_EXTEND",
];
const REASON_STOP: [&str; 8] = [
    "VERDICT",
    "TASK_REPORT",
    "REVIEW",
    "SEND",
    "QUESTION",
    "DISPATCH",
    "RETURN",
    "SEATS_NEEDED",
];
fn brief_carries_criteria(brief: &str, raw_criteria: &[String]) -> bool {
    raw_criteria
        .iter()
        .all(|criterion| !criterion.trim().is_empty() && brief.contains(criterion.trim()))
}

type Shape = (Option<String>, Option<String>);

fn starts_keyword(s: &str) -> Option<&'static str> {
    KEYWORDS
        .iter()
        .copied()
        .find(|keyword| starts_word(s, keyword))
}

fn has_line_break(s: &str) -> bool {
    s.contains(['\r', '\u{2028}', '\u{2029}'])
}

fn is_task_id(s: &str) -> bool {
    s.strip_prefix("task_").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn fence_hidden(text: &str) -> Vec<bool> {
    let mut opening: Option<(char, usize)> = None;
    let mut hidden = Vec::new();
    for line in split_lines(text) {
        let s = js_trim_start(line);
        let fence = s
            .chars()
            .next()
            .filter(|c| *c == '`' || *c == '~')
            .and_then(|c| {
                let rest = s.trim_start_matches(c);
                let n = s.len() - rest.len();
                (n >= 3 && !has_line_break(rest)).then_some((c, n, rest))
            });
        if let Some((open_char, open_len)) = opening {
            if fence.is_some_and(|(c, n, rest)| {
                c == open_char && n >= open_len && js_trim(rest).is_empty()
            }) {
                opening = None;
            }
            hidden.push(true);
            continue;
        }
        match fence {
            Some((c, n, rest)) if !(c == '`' && rest.contains('`')) => {
                opening = Some((c, n));
                hidden.push(true);
            }
            _ => hidden.push(false),
        }
    }
    hidden
}

fn normalize_directive_line(raw: &str) -> String {
    let trimmed = js_trim_start(raw);
    if trimmed.starts_with('>') {
        return raw.to_string();
    }
    let s = strip_bullet(trimmed);
    if s.starts_with('>') {
        return raw.to_string();
    }
    let body = s.trim_start_matches(is_marker);
    let Some(keyword) = starts_keyword(body) else {
        return raw.to_string();
    };
    let s = if body.len() < s.len() {
        let t = body.trim_end_matches(|c| is_js_space(c) || is_marker(c));
        let after = &t[keyword.len()..];
        let t = match after.starts_with(is_marker) {
            true => format!("{keyword}{}", after.trim_start_matches(is_marker)),
            false => t.to_string(),
        };
        drop_marker_before_colon(&t)
    } else {
        body.to_string()
    };
    if s == trimmed { raw.to_string() } else { s }
}

fn id_and_text(rest: &str) -> Option<(&str, Option<String>)> {
    let r = js_trim_start(rest);
    let run = r.find(is_js_space).unwrap_or(r.len());
    let ends = r[..run].char_indices().map(|(at, _)| at).chain([run]);
    for end in ends {
        let tail = js_trim_start(&r[end..]);
        if tail.is_empty() {
            return Some((&r[..end], None));
        }
        if let Some(text) = tail
            .strip_prefix(is_colon)
            .map(js_trim)
            .filter(|text| !has_line_break(text))
        {
            return Some((&r[..end], Some(text.to_string())));
        }
    }
    None
}

fn checked_id((token, text): (&str, Option<String>)) -> Option<Shape> {
    match token {
        "" => Some((None, text)),
        id if is_task_id(id) => Some((Some(id.to_string()), text)),
        _ => None,
    }
}

fn verdict_shape(s: &str) -> Option<(Verdict, Option<String>, Option<String>)> {
    let rest = s.get("VERDICT".len()..)?;
    let after = js_trim_start(rest);
    if after.len() == rest.len() {
        return None;
    }
    let verdict = match after.get(..4)?.to_ascii_uppercase().as_str() {
        "PASS" => Verdict::Pass,
        "FAIL" => Verdict::Fail,
        _ => return None,
    };
    if after[4..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let (task_id, text) = id_and_text(&after[4..]).and_then(checked_id)?;
    Some((verdict, task_id, text))
}

fn question_body(s: &str) -> Option<&str> {
    let rest = &s["QUESTION".len()..];
    let after = js_trim_start(rest);
    let body = match after.strip_prefix(is_colon) {
        Some(tail) => tail,
        None if after.len() < rest.len() => after,
        None => return None,
    };
    Some(js_trim(body)).filter(|body| !has_line_break(body))
}

fn continuation(lines: &[String], start: usize, first: &str) -> (String, usize) {
    let mut end = start + 1;
    while end < lines.len()
        && !REASON_STOP
            .iter()
            .any(|keyword| starts_word(js_trim_start(&lines[end]), keyword))
    {
        end += 1;
    }
    let mut all = vec![first];
    all.extend(lines[start + 1..end].iter().map(String::as_str));
    let joined = all.join("\n");
    let reason = js_trim(&joined);
    let parts: Vec<&str> = reason.split('\n').collect();
    if reason.chars().count() <= MAX_REASON_CHARS && parts.len() <= MAX_REASON_LINES {
        return (reason.to_string(), end);
    }
    let mut cut = match parts.len() > MAX_REASON_LINES {
        true => parts[..MAX_REASON_LINES - 1].join("\n"),
        false => reason.to_string(),
    };
    let room = MAX_REASON_CHARS - CUT_MARKER.chars().count();
    if cut.chars().count() > room {
        cut = take_chars(&cut, room);
    }
    (format!("{cut}{CUT_MARKER}"), end)
}

fn check_line(line: &str, allow_output: bool) -> Option<CheckLine> {
    let s = js_trim_start(line);
    if !s.get(..5)?.eq_ignore_ascii_case("CHECK") {
        return None;
    }
    let after = js_trim_start(&s[5..]);
    if after.len() == s.len() - 5 {
        return None;
    }
    let run = after.find(is_js_space).unwrap_or(after.len());
    let ends: Vec<usize> = after[..run]
        .char_indices()
        .map(|(at, c)| at + c.len_utf8())
        .collect();
    for end in ends.into_iter().rev() {
        if let Some(code) = check_tail(&after[end..], allow_output) {
            let exit_code = code.parse().ok()?;
            return Some(CheckLine {
                name: after[..end].to_string(),
                exit_code,
            });
        }
    }
    None
}

fn check_tail(s: &str, allow_output: bool) -> Option<&str> {
    let s = js_trim_start(js_trim_start(s).strip_prefix(':')?);
    if !s.get(..4)?.eq_ignore_ascii_case("exit") {
        return None;
    }
    let tail = js_trim(&s[4..]);
    let number = if allow_output {
        tail.split(is_js_space).next()?
    } else {
        tail
    };
    let digits = number.strip_prefix('-').unwrap_or(number);
    let spaced = js_trim_start(&s[4..]).len() < s.len() - 4;
    (spaced && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(number)
}

fn interim_digest(text: &str) -> String {
    const OFFSETS: [u64; 3] = [
        0xcbf2_9ce4_8422_2325,
        0x6c62_272e_07bb_0142,
        0x9e37_79b9_7f4a_7c15,
    ];
    let pass = |offset: u64| {
        text.bytes().fold(offset, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    OFFSETS
        .iter()
        .map(|offset| format!("{:016x}", pass(*offset)))
        .collect()
}

fn field<'a>(record: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match record {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

fn present(value: Option<&JsonValue>) -> Option<&JsonValue> {
    value.filter(|v| !matches!(v, JsonValue::Null))
}

fn js_truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(b) => *b,
        JsonValue::Number(JsonNumber::Signed(n)) => *n != 0,
        JsonValue::Number(JsonNumber::Unsigned(n)) => *n != 0,
        JsonValue::Number(JsonNumber::Float(f)) => *f != 0.0 && !f.is_nan(),
        JsonValue::String(s) => !s.is_empty(),
        JsonValue::Array(_) | JsonValue::Object(_) => true,
    }
}

fn js_text(value: Option<&JsonValue>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(JsonValue::Null) => "null".to_string(),
        Some(JsonValue::Bool(b)) => b.to_string(),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => n.to_string(),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => n.to_string(),
        Some(JsonValue::Number(JsonNumber::Float(f))) => f.to_string(),
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Array(items)) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| present(Some(item)).map_or(String::new(), |v| js_text(Some(v))))
                .collect();
            parts.join(",")
        }
        Some(JsonValue::Object(_)) => "[object Object]".to_string(),
    }
}

fn json_stringify(value: &JsonValue) -> String {
    match value {
        JsonValue::String(s) => {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{8}' => out.push_str("\\b"),
                    '\u{c}' => out.push_str("\\f"),
                    c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        JsonValue::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(json_stringify)
                .collect::<Vec<_>>()
                .join(",")
        ),
        JsonValue::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}:{}",
                        json_stringify(&JsonValue::String(k.clone())),
                        json_stringify(v)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => js_text(Some(other)),
    }
}

fn changed_files_text(changed: &JsonValue) -> String {
    let paths: &[JsonValue] = match field(changed, "paths") {
        Some(JsonValue::Array(paths)) => paths,
        _ => &[],
    };
    if paths.is_empty() {
        return "No changed-file evidence was recorded; actual changes are unconfirmed. Read the files listed in the task and judge from their contents; fail only when content does not meet the acceptance criteria.".to_string();
    }
    let listed: Vec<String> = paths.iter().map(|path| js_text(Some(path))).collect();
    format!(
        "Wefton recorded for this assignee since task creation (session.files_changed): {} ({} total). Use this list to check the change scope. Git metadata may be available under /repo-git; if git is unavailable, inspect the files directly and do not fail a review solely for that reason.",
        listed.join(", "),
        js_text(field(changed, "count")),
    )
}

#[cfg(test)]
mod pm1_texts_tests {
    use super::*;

    #[test]
    fn request_uses_task_id_in_verdict_format() {
        use wefton_foundation::core_error::JsonValue;
        let input = ReviewRequestArgsInput {
            project_id: String::new(),
            task: JsonValue::Object(
                [(
                    "id".into(),
                    JsonValue::String("task_0123456789abcdef0123456789abcdef".into()),
                )]
                .into_iter()
                .collect(),
            ),
            assigner: JsonValue::Null,
            reviewer: JsonValue::Null,
            assignee: None,
            author_alias: None,
            reviewer_mounts: Vec::new(),
            key: String::new(),
            changed_files: None,
            artifact: None,
        };
        let envelope = review_request_args(&input);
        let Some(JsonValue::String(text)) = envelope.body.get("text") else {
            panic!("missing text")
        };
        assert!(text.contains("VERDICT PASS: <reason>"));
        assert!(text.contains("VERDICT FAIL: <reason>"));
        assert!(!text.contains("PASS|FAIL"));
    }

    #[test]
    fn advertised_directives_and_correction() {
        assert!(
            matches!(&review_directives_of("TASK_REPORT task_0123456789abcdef0123456789abcdef: done")[..], [ReviewDirective::TaskReport { task_id: Some(id), .. }] if id == "task_0123456789abcdef0123456789abcdef")
        );
        assert!(
            matches!(&review_directives_of("VERDICT PASS task_0123456789abcdef0123456789abcdef: ok")[..], [ReviewDirective::Verdict { task_id: Some(id), verdict: Verdict::Pass, .. }] if id == "task_0123456789abcdef0123456789abcdef")
        );
        let fail =
            parse_verdict_line("VERDICT FAIL task_0123456789abcdef0123456789abcdef: bad").unwrap();
        assert_eq!(
            fail.task_id.as_deref(),
            Some("task_0123456789abcdef0123456789abcdef")
        );
        assert_eq!(fail.verdict, Verdict::Fail);
        let correction = verdict_correction_text("task_0123456789abcdef0123456789abcdef");
        assert!(correction.contains("VERDICT PASS: <reason>"));
        assert!(correction.contains("for task task_0123456789abcdef0123456789abcdef"));
        let short = parse_verdict_line("VERDICT PASS: ok").unwrap();
        assert_eq!((short.verdict, short.task_id), (Verdict::Pass, None));
        assert!(needs_verdict_correction("findings only"));
        assert!(!needs_verdict_correction(
            "VERDICT FAIL task_0123456789abcdef0123456789abcdef: broken"
        ));
        assert!(!needs_verdict_correction("QUESTION: where is the log?"));
        assert!(needs_verdict_correction(
            "```\nVERDICT FAIL task_0123456789abcdef0123456789abcdef: broken\n```"
        ));
    }
}

#[cfg(test)]
mod real_verdict_tests {
    use super::*;

    #[test]
    fn repair_check_output_is_not_a_finding_or_a_read_only_review() {
        let reply = "REPAIR: value.txt 1 file 2 lines\nCHECK smoke: exit 0 cobalt";
        assert_eq!(review_record_checks(reply)[0].exit_code, 0);
        assert!(review_checks_of(reply).is_empty());
        for line in [
            "CHECK smoke: exit 0x",
            "CHECK smoke: exit 0 cobalt",
            "REPAIR: none\nCHECK smoke: exit 1 error",
            "REPAIR: a\nCHECK smoke: exit 0x extra",
            "REPAIR: a\n```\nCHECK smoke: exit 0 cobalt\n```",
        ] {
            assert!(review_record_checks(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_verdict_is_read_in_bold_in_a_list_and_after_a_sentence() {
        for reply in [
            "VERDICT PASS: the checks pass\nCHECK acceptance: exit 0\nDONE: COMPLETE.",
            "**VERDICT PASS:** the checks pass",
            "- VERDICT PASS: the checks pass",
            "I ran the checks on the copy.\n\nVERDICT PASS: the checks pass\ntip=930feb4a90fd",
        ] {
            assert!(
                matches!(
                    &review_directives_of(reply)[..],
                    [ReviewDirective::Verdict { .. }, ..]
                ),
                "{reply}"
            );
        }
    }
}

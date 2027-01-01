//! Reads a worker's final reply and says whether it is a report the host may register.

use super::flow::{directive_report_payload, partial_status, report_line, report_tip};

/// Strip presentation marks only at the edges of a report word or line.
/// Block quotes and fences are handled before this reader is called.
pub(super) fn typography(value: &str) -> &str {
    value
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '`' | '*' | '_' | '"' | '\'' | '“' | '”' | '‘' | '’' | '.'
                )
        })
        .trim()
}

pub(super) fn report_word(value: &str) -> &str {
    typography(typography(value).trim_end_matches([';', ':']))
}

pub(super) fn tip_claim(value: &str) -> Option<&str> {
    let value = typography(value);
    value
        .get(..4)
        .filter(|head| head.eq_ignore_ascii_case("tip="))?;
    Some(value[4..].trim_end_matches([',', ';', ':']))
}

pub(super) fn report_line_text(line: &str) -> &str {
    let mut line = line.trim();
    if let Some(rest) = line.strip_prefix(['-', '+', '•'])
        && rest.starts_with(char::is_whitespace)
    {
        line = rest.trim_start();
    }
    typography(line)
}

fn after_complete(value: &str) -> Option<&str> {
    let value = value.trim_start();
    let end = value.find(char::is_whitespace).unwrap_or(value.len());
    let head = report_word(&value[..end]);
    (head.eq_ignore_ascii_case("COMPLETE") || head.eq_ignore_ascii_case("DONE"))
        .then(|| value[end..].trim_start())
}

/// What the classifier needs to know about the store to tolerate a mistyped
/// task id. Every caller computes it from the store; the classifier never
/// touches the store itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportScope {
    /// True when the written label (trimmed) is the id of another task in
    /// ANY project of this data folder, or when the global index cannot be
    /// asked. A typo is refused then.
    pub label_is_other_task: bool,
    /// How many open (ASSIGNED or IN_PROGRESS) tasks the seat holds now
    /// in this project.
    pub seat_open_tasks: usize,
}

impl ReportScope {
    /// A scope that never tolerates a mistyped label: only the exact task id
    /// (or a named row label) is accepted. The label is not known to be
    /// another task, so the row-label fallback still applies; a mistyped
    /// label is refused because the seat holds no open task here.
    pub fn strict() -> Self {
        Self {
            label_is_other_task: false,
            seat_open_tasks: 0,
        }
    }
}

/// The label written in the report line, when the line has the
/// `TASK_REPORT <label>:` shape.
pub(crate) fn line_label(line: &str) -> Option<&str> {
    line.strip_prefix("TASK_REPORT ")
        .and_then(|rest| rest.split_once(':'))
        .map(|(label, _)| label)
}

/// The payload after the first colon of a report line, whatever the label is.
fn line_payload(line: &str) -> Option<&str> {
    line.split_once(':').map(|(_, after)| after.trim())
}

/// Whether the label has the form of a task id as the program makes them:
/// the `task_` prefix and a length of 37, one less (a missing character) or
/// one more (a doubled character). No whitespace is allowed: a trailing tab
/// or blank never counts as a typo.
pub(crate) fn is_typo_form(label: &str) -> bool {
    label.starts_with("task_")
        && (36..=38).contains(&label.len())
        && !label.bytes().any(|b| b.is_ascii_whitespace())
}

fn is_single_substitution(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        if x != y {
            diff += 1;
            if diff > 1 {
                return false;
            }
        }
    }
    diff == 1
}

fn is_single_deletion(label: &[u8], bound: &[u8]) -> bool {
    if label.len() + 1 != bound.len() {
        return false;
    }
    let mut at = 0;
    while at < label.len() && label[at] == bound[at] {
        at += 1;
    }
    label[at..] == bound[at + 1..]
}

fn is_single_doubling(label: &[u8], bound: &[u8]) -> bool {
    if label.len() != bound.len() + 1 {
        return false;
    }
    for at in 0..bound.len() {
        if label[..at] != bound[..at] {
            continue;
        }
        if label[at] != bound[at] || label[at + 1] != bound[at] {
            continue;
        }
        if label[at + 2..] == bound[at + 1..] {
            return true;
        }
    }
    false
}

fn is_single_swap(label: &[u8], bound: &[u8]) -> bool {
    if label.len() != bound.len() {
        return false;
    }
    let mut at = 0;
    while at < label.len() && label[at] == bound[at] {
        at += 1;
    }
    if at + 1 >= label.len() {
        return false;
    }
    label[at] == bound[at + 1] && label[at + 1] == bound[at] && label[at + 2..] == bound[at + 2..]
}

/// Whether the label is the bound id with exactly one typo: one character
/// changed, missing, doubled, or two neighbours swapped.
pub(crate) fn is_single_typo(label: &str, bound: &str) -> bool {
    let a = label.as_bytes();
    let b = bound.as_bytes();
    if a == b {
        return false;
    }
    is_single_substitution(a, b)
        || is_single_swap(a, b)
        || is_single_deletion(a, b)
        || is_single_doubling(a, b)
}

/// A mistyped label is tolerated only when it has the form of a task id,
/// is one typo away from the bound id, names no other task in ANY project
/// and the seat holds exactly one open task (the bound one). Asked only at
/// the very end, when the exact id, a blank column and a row label all fail.
pub(crate) fn typo_accepted(label: &str, task_id: &str, scope: ReportScope) -> bool {
    if label.is_empty() || label == task_id {
        return false;
    }
    if scope.label_is_other_task || scope.seat_open_tasks != 1 {
        return false;
    }
    if !is_typo_form(label) {
        return false;
    }
    is_single_typo(label, task_id)
}

/// The COMPLETE payload of a reply bound to `task_id`, tolerating a mistyped
/// label under `scope`. The returned slice borrows the reply.
fn tolerant_complete_payload<'a>(
    reply: &'a str,
    task_id: &str,
    scope: ReportScope,
) -> Option<&'a str> {
    if let Some(payload) = directive_report_payload(reply, task_id) {
        return Some(payload);
    }
    let line = report_line(reply)?;
    let label = line_label(line)?;
    if !typo_accepted(label, task_id, scope) {
        return None;
    }
    line_payload(line)
}

/// What a worker reply means for the task it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerReply {
    /// No report directive and no blocker line: ordinary talk, nothing to register.
    NotReport,
    /// A partial report; `reply` is the text to register (task id form).
    /// `written_label` is the label as written when it differs from the
    /// bound task id; `None` for the exact id.
    Partial {
        status: &'static str,
        reply: String,
        written_label: Option<String>,
    },
    /// A COMPLETE report naming a full commit; `reply` is the text to register.
    /// `written_label` is the label as written when it differs from the
    /// bound task id; `None` for the exact id.
    Complete {
        reply: String,
        tip: String,
        written_label: Option<String>,
    },
    /// A reply that tried to report but cannot be registered, with a stable reason code.
    Refused(&'static str),
}

fn complete_head(payload: &str) -> bool {
    payload.split_whitespace().next().is_some_and(|head| {
        let head = report_word(head);
        head.eq_ignore_ascii_case("COMPLETE") || head.eq_ignore_ascii_case("DONE")
    })
}

/// The full commit named by a COMPLETE report line bound to this task id.
/// A mistyped label is accepted under `scope`; the returned tip is the same.
pub fn complete_report_tip(reply: &str, task_id: &str, scope: ReportScope) -> Option<String> {
    let payload = tolerant_complete_payload(reply, task_id, scope)?;
    complete_head(payload)
        .then(|| report_tip(payload))
        .flatten()
}

/// A line is a report attempt when it starts with the directive word (any letter
/// case) at a word boundary: bare, with `:`, a tab or spaces. The well-formed
/// grammar is exactly `TASK_REPORT <task> : <STATUS> ...` with one space and upper
/// case; every other attempt is refused with a reason. A sentence that merely
/// mentions the word does not start with it and stays chat.
pub(super) fn directive_token(line: &str) -> bool {
    const WORD: &str = "TASK_REPORT";
    line.get(..WORD.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(WORD))
        && !line[WORD.len()..]
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn label_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

/// A row label (as written in the brief) counts when the task description names it as a whole word.
fn names_row(description: &str, label: &str) -> bool {
    if label.is_empty() || label.len() > 128 || !label.bytes().all(label_char) {
        return false;
    }
    let bytes = description.as_bytes();
    description.match_indices(label).any(|(at, _)| {
        let end = at + label.len();
        (at == 0 || !label_char(bytes[at - 1])) && (end == bytes.len() || !label_char(bytes[end]))
    })
}

/// A tab in the first four columns reaches the first Markdown tab stop.
pub(super) fn indented_code(line: &str) -> bool {
    line.starts_with("    ") || line.trim_start_matches(' ').starts_with('\t')
}

fn field_start(line: &str) -> &str {
    let mut line = line.trim_start_matches(['#', '-', '+', '*', '•', ' ', '\t']);
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = line[digits..].strip_prefix(['.', ')'])
    {
        line = rest.trim_start();
    }
    line
}

/// A field separator can be a colon or a spaced dash. Keep hyphens
/// inside ordinary words and paths, and stop at the first separator.
pub fn report_field(line: &str) -> Option<(&str, &str)> {
    let line = field_start(line);
    let separator = line
        .match_indices([':', '：', '-', '–', '—'])
        .find(|(at, mark)| {
            matches!(*mark, ":" | "：")
                || (line[..*at].ends_with(char::is_whitespace)
                    && (*at + mark.len() == line.len()
                        || line[*at + mark.len()..].starts_with(char::is_whitespace)))
        });
    if let Some((at, mark)) = separator {
        return Some((typography(&line[..at]), &line[at + mark.len()..]));
    }
    // A section heading can stand alone above its list of items.
    let head = typography(line);
    ["NOT DONE", "BLOCKERS", "BLOCKER"]
        .iter()
        .any(|name| head.eq_ignore_ascii_case(name))
        .then_some((head, ""))
}

pub(super) fn blocker_first(reply: &str) -> bool {
    reply
        .lines()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| {
            !indented_code(line)
                && !line.trim_start().starts_with('>')
                && report_field(line).is_some_and(|(head, _)| head.eq_ignore_ascii_case("BLOCKER"))
        })
}

/// Whether the report line leaves its task column blank (`TASK_REPORT:` or
/// `TASK_REPORT :`): the turn's own task fills it, so the worker does not
/// have to name what the program already knows.
pub(super) fn blank_column(line: &str) -> bool {
    if let Some(rest) = line.strip_prefix("TASK_REPORT ") {
        return rest
            .split_once(':')
            .is_some_and(|(label, _)| label.trim().is_empty());
    }
    line.strip_prefix("TASK_REPORT:").is_some()
}

/// Binds a blank task column to `task_id`. None when the column names
/// something (handled by the label path) or the line has no column at all.
/// Only the id is put in; every other character of the reply stays, so the
/// classifier still sees checks and a tip named on a later line.
pub(super) fn bind_blank_column(reply: &str, line: &str, task_id: &str) -> Option<String> {
    if !blank_column(line) {
        return None;
    }
    let start = line.as_ptr() as usize - reply.as_ptr() as usize;
    let at = line.find(':')?;
    let padding = &line["TASK_REPORT".len()..at];
    let separator = if padding.is_empty() { " " } else { padding };
    Some(format!(
        "{}TASK_REPORT{separator}{task_id}{}{}",
        &reply[..start],
        &line[at..],
        &reply[start + line.len()..]
    ))
}

/// The payload of a blank-column report line. None for named columns.
pub(super) fn blank_column_payload(line: &str) -> Option<&str> {
    if !blank_column(line) {
        return None;
    }
    line.find(':').map(|at| line[at + 1..].trim())
}

/// How a reply without a report line asks: an explicit `QUESTION:` or
/// `BLOCKER:` line, or a last line that merely ends in `?`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyQuestion {
    /// An explicit question or blocker line: the leader must answer (T3).
    Explicit,
    /// A trailing `?` with no report line: asked once before the leader
    /// is interrupted.
    BareQuestion,
}

/// A question the leader must answer: the first `QUESTION:` or `BLOCKER:`
/// line outside code fences and quotes. Only replies without a report line
/// are tested, so a report that quotes a question still registers.
pub fn question_or_blocker_line(reply: &str) -> Option<String> {
    reply_question_kind(reply).map(|(_, line)| line)
}

/// A reply without a report line, classified as an explicit question or a
/// bare trailing `?`, with the line itself. None when it asks nothing.
pub fn reply_question_kind(reply: &str) -> Option<(ReplyQuestion, String)> {
    let scan = wefton_contracts::directive_lines::fence_scan_of(reply);
    for (idx, line) in reply.split('\n').enumerate() {
        let trimmed = line.strip_suffix('\r').unwrap_or(line).trim();
        if scan.hidden[idx] || indented_code(line) || trimmed.is_empty() || trimmed.starts_with('>')
        {
            continue;
        }
        if report_field(trimmed).is_some_and(|(head, _)| {
            head.eq_ignore_ascii_case("QUESTION") || head.eq_ignore_ascii_case("BLOCKER")
        }) {
            return Some((ReplyQuestion::Explicit, trimmed.to_string()));
        }
    }
    let lines: Vec<&str> = reply.split('\n').collect();
    lines
        .into_iter()
        .enumerate()
        .rev()
        .find(|(_, line)| !line.strip_suffix('\r').unwrap_or(line).trim().is_empty())
        .and_then(|(idx, line)| {
            let trimmed = line.trim();
            (!scan.hidden[idx]
                && !indented_code(line)
                && trimmed.ends_with('?')
                && !trimmed.starts_with('>'))
            .then(|| (ReplyQuestion::BareQuestion, trimmed.to_string()))
        })
}

/// Replaces the task column of the report line with the task id.
pub(crate) fn requalify(reply: &str, line: &str, label: &str, task_id: &str) -> String {
    let start = line.as_ptr() as usize - reply.as_ptr() as usize;
    let head = "TASK_REPORT ".len();
    format!(
        "{}TASK_REPORT {task_id}{}",
        &reply[..start],
        &reply[start + head + label.len()..]
    )
}

/// An admitted report directive: the reply normalized to the bound task id,
/// plus the label as it was written. The label travels as a typed value to
/// the audit; it is never appended to the reply text and never parsed back
/// out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedDirective {
    pub reply: String,
    /// The label as written when it differs from the bound task id: an
    /// accepted row label. `None` for the exact id.
    pub written_label: Option<String>,
}

/// Classifies a worker reply bound to `task_id`. The task column of the
/// `TASK_REPORT` line is accepted as the task id, a blank column (handled by
/// [`admitted_line`]), or a row label the task description names as a whole
/// word — and only when those fail is the typo rule asked: see [`typo_accepted`].
/// The admitted directive: the reply normalized to the bound task id (the
/// exact id unchanged, an accepted mistype or row label requalified) with
/// the label as written carried beside it. `None` when the directive is not
/// admittable.
fn admitted_directive(
    reply: &str,
    line: &str,
    label: &str,
    task_id: &str,
    description: Option<&str>,
    scope: ReportScope,
) -> Option<AdmittedDirective> {
    // An accepted mistyped label is replaced by the bound task's id before
    // anything else reads the reply, exactly like a row label: downstream
    // sees the exact task-id form, so PARTIAL, BLOCKED and COMPLETE are
    // recognised the same as with the right id. The original label travels
    // as a typed value to the audit, never through the reply text.
    if label.trim_start_matches([' ', '\t']) == task_id {
        Some(AdmittedDirective {
            reply: reply.to_string(),
            written_label: None,
        })
    } else if description.is_some_and(|text| names_row(text, label))
        || typo_accepted(label, task_id, scope)
    {
        Some(AdmittedDirective {
            reply: requalify(reply, line, label, task_id),
            written_label: Some(label.to_string()),
        })
    } else {
        None
    }
}

/// The report line admitted for the bound task: a blank task column means it,
/// a written one goes through [`admitted_directive`].
fn admitted_line(
    reply: &str,
    line: &str,
    task_id: &str,
    description: Option<&str>,
    scope: ReportScope,
) -> Option<AdmittedDirective> {
    if let Some(bound) = bind_blank_column(reply, line, task_id) {
        return Some(AdmittedDirective {
            reply: bound,
            written_label: None,
        });
    }
    admitted_directive(reply, line, line_label(line)?, task_id, description, scope)
}

/// Old workers listed the parts on separate lines. Keep them as prose in
/// one ordinary blocked report, never as directives or child task records.
pub(super) fn scope_report(reply: &str, task_id: &str) -> Option<String> {
    if !reply.contains("SPLIT:") {
        return None;
    }
    let scan = wefton_contracts::directive_lines::fence_scan_of(reply);
    let mut parts = String::new();
    for (line, hidden) in reply.lines().zip(scan.hidden) {
        if hidden || indented_code(line) {
            continue;
        }
        let Some(part) = line.trim().strip_prefix("SPLIT:").map(str::trim) else {
            continue;
        };
        let (title, detail) = part.split_once("::").unwrap_or((part, ""));
        if title.trim().is_empty() {
            continue;
        }
        if !parts.is_empty() {
            parts.push_str(", ");
        }
        parts.push_str(title.trim());
        if !detail.trim().is_empty() {
            parts.push_str(" — ");
            parts.push_str(detail.trim());
        }
    }
    (!parts.is_empty()).then(|| format!(
        "TASK_REPORT {task_id}: PARTIAL BLOCKED Too big. Proposed parts — {parts}. Should I do all of them or only the first?"
    ))
}

pub fn classify_worker_reply(
    reply: &str,
    task_id: &str,
    description: Option<&str>,
    scope: ReportScope,
) -> WorkerReply {
    // A written task label must still bind to this seat before we act.
    let legacy = scope_report(reply, task_id);
    let question = if legacy.is_none() && report_line(reply).is_none() {
        question_or_blocker_line(reply)
            .filter(|line| wefton_feature_ports::task_wait::too_big(line))
            .map(|line| format!("TASK_REPORT {task_id}: PARTIAL BLOCKED {line}"))
    } else {
        legacy
    };
    if let Some(normalized) = question {
        let written_label = match report_line(reply) {
            Some(line) => match admitted_line(reply, line, task_id, description, scope) {
                Some(admitted) => admitted.written_label,
                None => return WorkerReply::Refused("worker_report_task_mismatch"),
            },
            None => None,
        };
        return WorkerReply::Partial {
            status: "PARTIAL BLOCKED",
            reply: normalized,
            written_label,
        };
    }
    if let Some(status) = super::partial_report_reply_status(reply, task_id, scope) {
        // The status was read from the admitted line; the stored reply is
        // normalized all the same, so a mistyped PARTIAL leaves the task
        // open exactly like the exact-id form.
        let normalized = report_line(reply)
            .and_then(|line| admitted_line(reply, line, task_id, description, scope));
        return match normalized {
            Some(admitted) => WorkerReply::Partial {
                status,
                reply: admitted.reply,
                written_label: admitted.written_label,
            },
            None => WorkerReply::Refused("worker_report_task_mismatch"),
        };
    }
    let line = report_line(reply);
    if blocker_first(reply) {
        return WorkerReply::Refused("worker_reply_blocker");
    }
    // A line in a fence or a quote is an example, not a report.
    // An explicit question without a report line is a blocker, not chat: the
    // worker asked instead of reporting, so the leader must answer (T3). A
    // bare trailing `?` is asked once first; the leader hears it only when
    // the worker asks again without reporting.
    let Some(line) = line else {
        return match reply_question_kind(reply).map(|(kind, _)| kind) {
            Some(ReplyQuestion::Explicit) => WorkerReply::Refused("worker_reply_blocker"),
            Some(ReplyQuestion::BareQuestion) => WorkerReply::Refused("worker_reply_question"),
            None => WorkerReply::NotReport,
        };
    };
    // `TASK_REPORT:` with nothing behind it says neither task nor status.
    if blank_column_payload(line) == Some("") {
        return WorkerReply::Refused("worker_report_malformed");
    }
    if !blank_column(line) && line_label(line).is_none() {
        return WorkerReply::Refused("worker_report_malformed");
    }
    let Some(admitted) = admitted_line(reply, line, task_id, description, scope) else {
        return WorkerReply::Refused("worker_report_task_mismatch");
    };
    let AdmittedDirective {
        reply: mut normalized,
        written_label,
    } = admitted;
    // The directive is normalized, so the exact task-id prefix is required.
    let payload: &str = match directive_report_payload(&normalized, task_id) {
        Some(payload) => payload,
        None => return WorkerReply::Refused("worker_report_malformed"),
    };
    if let Some(status) = partial_status(payload) {
        return WorkerReply::Partial {
            status,
            reply: normalized,
            written_label,
        };
    }
    if !complete_head(payload) {
        return WorkerReply::Refused("worker_report_status_unsupported");
    }
    let tip = match report_tip(payload) {
        Some(tip) => tip,
        // Models put the commit on a later line; the report line is completed
        // with it, so everything after reads one form.
        None => match report_line(&normalized).and_then(|line| {
            let tip = later_tip(&normalized, line)?;
            Some((tip, after_line(&normalized, line)))
        }) {
            Some((tip, at)) => {
                normalized.insert_str(at, &format!(" tip={tip}"));
                tip
            }
            None => return WorkerReply::Refused("worker_complete_tip_missing"),
        },
    };
    // Canonicalize only the admitted directive, leaving prose and checks intact.
    let done_at: Option<usize> = directive_report_payload(&normalized, task_id)
        .filter(|payload| payload.starts_with("DONE"))
        .map(|payload| payload.as_ptr() as usize - normalized.as_ptr() as usize);
    if let Some(at) = done_at {
        normalized.replace_range(at..at + "DONE".len(), "COMPLETE");
    }
    WorkerReply::Complete {
        reply: normalized,
        tip,
        written_label,
    }
}

/// Where `line`, a slice of `reply`, ends.
fn after_line(reply: &str, line: &str) -> usize {
    line.as_ptr() as usize - reply.as_ptr() as usize + line.trim_end().len()
}

/// The one commit named as `tip=` on the lines after the report line, outside
/// code fences. Two different names are no name.
fn later_tip(reply: &str, line: &str) -> Option<String> {
    let mut fenced = false;
    let mut found: Option<String> = None;
    for rest in reply[after_line(reply, line)..].lines().skip(1) {
        if indented_code(rest) {
            continue;
        }
        let text = rest.trim_start();
        if text.starts_with("```") || text.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || text.starts_with('>') {
            continue;
        }
        for word in text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')')) {
            let Some(claim) = tip_claim(word) else {
                continue;
            };
            if !(super::flow::TIP_MIN..=40).contains(&claim.len())
                || !claim.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return None;
            }
            let claim = claim.to_ascii_lowercase();
            if found.as_ref().is_some_and(|held| *held != claim) {
                return None;
            }
            found = Some(claim);
        }
    }
    found
}

/// A COMPLETE reply that names no commit, completed with the one wefton read
/// from the seat's folder; the record says so.
pub fn with_read_tip(reply: &str, tip: &str) -> Option<String> {
    let line = report_line(reply)?;
    let mut out = reply.to_owned();
    out.insert_str(after_line(reply, line), &format!(" tip={tip}"));
    out.push_str("\ntip read by wefton, not named in the report / 提交由 wefton 讀取，回覆未寫明");
    Some(out)
}

/// Whether the reply explicitly opts into an answer-only (no-commit) delivery:
/// outside code fences and quotes, it has `Nothing to commit` on a line of its
/// own, has non-empty text besides that line and the report's own frame, and
/// has no structured field saying it is a question, a blocker, partial or
/// unfinished work.
pub fn claims_nothing_to_commit(reply: &str) -> bool {
    let scan = wefton_contracts::directive_lines::fence_scan_of(reply);
    let nothing = |value: &str| {
        let value = value.trim_matches(|c: char| !c.is_alphanumeric());
        matches!(
            value.to_ascii_lowercase().as_str(),
            "" | "none" | "nothing" | "n/a" | "na" | "nil" | "無"
        )
    };
    let (mut agreed, mut answered, mut open_field, mut none_seen) = (false, false, false, false);
    for (idx, line) in reply.split('\n').enumerate() {
        let trimmed = line.strip_suffix('\r').unwrap_or(line).trim();
        if scan.hidden[idx] || trimmed.is_empty() || trimmed.starts_with('>') {
            continue;
        }
        if indented_code(line) {
            // Indentation can also mark an item of an unfinished-work
            // field. Never hide that item and accept the report as done.
            if open_field && !nothing(trimmed) {
                return false;
            }
            continue;
        }
        // A heading, a list mark or bold type does not change what a field says.
        let unbold = trimmed.replace("**", "");
        let plain = field_start(&unbold);
        let field_pair =
            report_field(&unbold).map(|(head, value)| (head.to_ascii_uppercase(), value));
        let head = field_pair.as_ref().map(|(head, _)| head.as_str());
        if matches!(head, Some("QUESTION" | "BLOCKER" | "PARTIAL"))
            || typography(plain).eq_ignore_ascii_case("PARTIAL")
            || plain.starts_with("PARTIAL ")
        {
            return false;
        }
        let report = report_line_text(trimmed)
            .strip_prefix("TASK_REPORT")
            .filter(|rest| rest.starts_with([' ', ':']));
        let field = report.is_some()
            || trimmed.starts_with("CHECK ")
            || matches!(
                head,
                Some("DONE" | "NOT DONE" | "BLOCKERS" | "ASSUMPTIONS" | "RISKS" | "PROPOSALS")
            );
        // Lines under an empty NOT DONE: or BLOCKERS: are its items.
        if open_field && !field {
            if nothing(trimmed) {
                none_seen = true;
                continue;
            }
            let marked = trimmed.starts_with(['-', '*', '•'])
                || trimmed.starts_with(|c: char| c.is_ascii_digit());
            if marked || !none_seen {
                return false;
            }
        }
        open_field = false;
        if matches!(head, Some("NOT DONE" | "BLOCKERS"))
            && let Some((_, value)) = &field_pair
        {
            if !nothing(value) {
                return false;
            }
            open_field = !value.chars().any(char::is_alphanumeric);
            none_seen = false;
            continue;
        }
        if report_line_text(trimmed).eq_ignore_ascii_case("Nothing to commit") {
            agreed = true;
            continue;
        }
        if trimmed.starts_with("CHECK ") {
            continue;
        }
        let body = if let Some(rest) = report {
            let Some((_, after_colon)) = rest.split_once(':') else {
                continue;
            };
            let after_colon = after_colon.trim();
            after_complete(after_colon).unwrap_or(after_colon)
        } else if let Some(field_head) = head
            && matches!(
                field_head,
                "DONE" | "NOT DONE" | "BLOCKERS" | "ASSUMPTIONS" | "RISKS" | "PROPOSALS"
            )
            && let Some((_, val)) = &field_pair
        {
            let val = val.trim();
            if field_head == "DONE" {
                after_complete(val).unwrap_or(val)
            } else {
                val
            }
        } else {
            trimmed
        };
        let cleaned = body.trim_matches(|c: char| !c.is_alphanumeric()).trim();
        // `tip=` words belong to the report's frame and are no answer.
        let frame = body
            .split_whitespace()
            .all(|word| tip_claim(word).is_some());
        if !frame && !nothing(cleaned) {
            answered = true;
        }
    }
    agreed && answered
}

/// Scrub before truncation so a secret at the boundary cannot be split.
/// Keep the end of a long reply where the directive normally appears.
pub fn bounded_worker_reply(
    reply: &str,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> String {
    const REPLY_LIMIT: usize = 16 * 1024;
    let clean = wefton_foundation::redact::scrub_secrets(reply, held);
    if clean.len() <= REPLY_LIMIT {
        clean
    } else {
        let start = clean.ceil_char_boundary(clean.len() - REPLY_LIMIT + "…".len());
        format!("…{}", &clean[start..])
    }
}

#[cfg(test)]
mod real_reply_tests {
    use super::*;

    const TASK: &str = "task_0123456789abcdef0123456789abcdef";
    const TIP: &str = "930feb4a90fdf102ec06a8fd23a2477cd01035eb";

    fn tip_of(reply: &str) -> Option<String> {
        match classify_worker_reply(
            &reply.replace("<id>", TASK).replace("<tip>", TIP),
            TASK,
            None,
            ReportScope::strict(),
        ) {
            WorkerReply::Complete { tip, .. } => Some(tip),
            _ => None,
        }
    }

    #[test]
    fn a_tip_on_any_later_line_completes_the_report() {
        // Forms seen from real models, made neutral.
        for reply in [
            "DONE COMPLETE: added the function.\nNOT DONE: none.\n\nTASK_REPORT <id>: COMPLETE Added it.\n  CHECK unittest: exit 0\ntip=<tip>\nChanged: two files. Tree clean.",
            "Running the check.\n\nTASK_REPORT <id>: COMPLETE Implemented it.\n  CHECK unittest: exit 0\n\nDONE: COMPLETE Added it; tip=<tip>.\nNOT DONE: none",
            "TASK_REPORT <id>: COMPLETE Added it.\n- **tip=<tip>**",
            "TASK_REPORT <id>: COMPLETE Added it.\nCommit (`tip=<tip>`).",
            "TASK_REPORT <id>: COMPLETE tip=<tip> Implemented it.",
        ] {
            assert_eq!(tip_of(reply).as_deref(), Some(TIP), "{reply}");
        }
    }

    #[test]
    fn no_commit_or_two_commits_are_not_read_as_one() {
        for reply in [
            "TASK_REPORT <id>: COMPLETE Added it.",
            "TASK_REPORT <id>: COMPLETE Added it.\n```\ntip=<tip>\n```",
            "TASK_REPORT <id>: COMPLETE Added it.\ntip=<tip>\ntip=1111111111111111111111111111111111111111",
        ] {
            assert_eq!(tip_of(reply), None, "{reply}");
        }
    }

    #[test]
    fn blank_column_keeps_everything_after_the_report_line() {
        let reply = format!("TASK_REPORT: COMPLETE fixed tip={TIP}\nChecks: failed");
        match classify_worker_reply(&reply, TASK, None, ReportScope::strict()) {
            WorkerReply::Complete {
                reply,
                tip,
                written_label: None,
            } => {
                assert_eq!(tip, TIP);
                assert!(
                    reply.contains("\nChecks: failed"),
                    "checks after the line stay: {reply:?}"
                );
                assert!(
                    reply.starts_with(&format!("TASK_REPORT {TASK}:")),
                    "only the id is put in: {reply:?}"
                );
            }
            other => panic!("blank column still completes: {other:?}"),
        }
        // A tip on the next line is found, and the prose around it stays.
        let reply = format!("TASK_REPORT: COMPLETE fixed\ntip={TIP}\nChecks: failed");
        match classify_worker_reply(&reply, TASK, None, ReportScope::strict()) {
            WorkerReply::Complete {
                reply,
                tip,
                written_label: None,
            } => {
                assert_eq!(tip, TIP);
                assert!(reply.contains("\nChecks: failed"), "{reply:?}");
            }
            other => panic!("later tip still completes: {other:?}"),
        }
    }

    #[test]
    fn blank_column_preserves_padding_for_partial_and_blocked_replays() {
        for status in ["PARTIAL", "PARTIAL BLOCKED", "PARTIAL STOPPED"] {
            let reply = format!("Before\nTASK_REPORT \t : {status} details\nAfter");
            let expected = format!("Before\nTASK_REPORT \t {TASK}: {status} details\nAfter");
            let first = classify_worker_reply(&reply, TASK, None, ReportScope::strict());
            let WorkerReply::Partial {
                reply: normalized, ..
            } = first
            else {
                panic!("{first:?}")
            };
            assert_eq!(normalized, expected);
            assert!(
                matches!(classify_worker_reply(&normalized, TASK, None, ReportScope::strict()), WorkerReply::Partial { status: found, .. } if found == status)
            );
        }
    }

    #[test]
    fn the_last_report_line_counts_in_the_short_form_too() {
        let reply = format!(
            "TASK_REPORT {TASK}: COMPLETE tip={TIP}\nOne test is red after all.\nTASK_REPORT: PARTIAL one test is red\nTASK_REPORT stands above."
        );
        assert!(
            matches!(
                classify_worker_reply(&reply, TASK, None, ReportScope::strict()),
                WorkerReply::Partial {
                    status: "PARTIAL",
                    ..
                }
            ),
            "{reply}"
        );
    }

    #[test]
    fn a_read_tip_is_recorded_as_read() {
        let reply = format!("TASK_REPORT {TASK}: COMPLETE Added it.\n  CHECK unittest: exit 0");
        let read = with_read_tip(&reply, TIP).unwrap();
        assert_eq!(
            complete_report_tip(&read, TASK, ReportScope::strict()).as_deref(),
            Some(TIP)
        );
        assert!(
            read.contains("tip read by wefton, not named in the report"),
            "{read}"
        );
    }

    #[test]
    fn a_question_without_a_report_is_a_blocker_not_chat() {
        // T3: a worker that asks instead of reporting blocks the task; the
        // question must reach the leader, never the re-ask loop.
        for reply in [
            "QUESTION: which numbers should report.sh print, and in what order?",
            "Still setting up.\nQUESTION: which numbers should report.sh print?",
            "Checked the branch.\nBLOCKER: the brief leaves the numbers undecided.",
        ] {
            assert_eq!(
                classify_worker_reply(reply, TASK, None, ReportScope::strict()),
                WorkerReply::Refused("worker_reply_blocker"),
                "{reply}"
            );
        }
    }

    #[test]
    fn a_bare_question_mark_is_asked_once_not_sent_to_the_leader() {
        // A trailing `?` without a report line is its own reason: the worker
        // is asked once for a report, and only a repeated ask reaches the
        // leader. Explicit BLOCKER:/QUESTION: lines stay blockers (see above).
        for reply in [
            "Finished the work.\nShall I also update the docs?",
            "Checked the branch.\nIs this done?",
        ] {
            assert_eq!(
                classify_worker_reply(reply, TASK, None, ReportScope::strict()),
                WorkerReply::Refused("worker_reply_question"),
                "{reply}"
            );
        }
    }

    #[test]
    fn a_mistyped_id_is_refused_the_host_knows_the_task() {
        // The worker is asked for `TASK_REPORT: COMPLETE ...` with no id;
        // a written id that is not the task id (or a row label) is refused.
        let mut wrong = TASK.to_string();
        wrong.replace_range(5..6, "x");
        for label in [wrong.as_str(), "task_99999999999999999999999999999999"] {
            let reply = format!("TASK_REPORT {label}: COMPLETE tip={TIP} Implemented it.");
            assert_eq!(
                classify_worker_reply(&reply, TASK, None, ReportScope::strict()),
                WorkerReply::Refused("worker_report_task_mismatch"),
                "{reply}"
            );
        }
    }

    #[test]
    fn a_fenced_or_quoted_question_is_an_example_not_a_blocker() {
        for reply in [
            "Still working.\n```\nQUESTION: example from the docs\n```\n",
            "Still working.\n> BLOCKER: quoted from the brief\n",
        ] {
            assert_eq!(
                classify_worker_reply(reply, TASK, None, ReportScope::strict()),
                WorkerReply::NotReport,
                "{reply}"
            );
        }
    }

    #[test]
    fn a_report_that_quotes_a_question_still_registers() {
        let reply = format!(
            "QUESTION: is this done?\nTASK_REPORT {TASK}: COMPLETE tip={TIP} Implemented it."
        );
        assert!(
            matches!(
                classify_worker_reply(&reply, TASK, None, ReportScope::strict()),
                WorkerReply::Complete { .. }
            ),
            "{reply}"
        );
    }

    #[test]
    fn every_report_refusal_has_a_next_step_for_someone() {
        let generic = crate::wait_events::report_refused_next_step(TASK, "no_such_reason");
        for reason in [
            "worker_report_missing",
            "worker_report_malformed",
            "worker_report_task_mismatch",
            "worker_report_status_unsupported",
            "worker_complete_tip_missing",
            "worker_reply_blocker",
            "worker_reply_question",
            "report_same_commit",
            "report_tip_mismatch",
            "report_changes_hidden",
            "report_owner_unconfirmed",
            "worktree_unconfirmed",
            "worktree_branch_mismatch",
            "worktree_dirty",
            "worktree_status_limit",
            "runtime_topic_declined",
            "invalid_research_report",
        ] {
            let step = crate::wait_events::report_refused_next_step(TASK, reason);
            assert_ne!(step, generic, "{reason}");
            let text = crate::wait_events::refused_report_text(TASK, reason);
            assert!(
                text.contains(&step.0) && text.contains(&step.1),
                "{reason}: {text}"
            );
        }
    }

    #[test]
    fn a340_unclosed_code_fence_question_is_not_a_blocker() {
        for reply in [
            "Still working.\n```\nis this a question?",
            "Still working.\n~~~\nis this a question?",
        ] {
            assert_eq!(
                classify_worker_reply(reply, TASK, None, ReportScope::strict()),
                WorkerReply::NotReport,
                "A340: unclosed fence '?' must not park task: {reply:?}"
            );
        }
        assert_eq!(
            classify_worker_reply(
                "Example:\n```\nnot a question?\n```\nReal question?",
                TASK,
                None,
                ReportScope::strict(),
            ),
            WorkerReply::Refused("worker_reply_question")
        );
    }

    #[test]
    fn indented_examples_do_not_supply_an_answer_or_worker_directive() {
        for indent in ["    ", "\t", "  \t"] {
            assert!(!claims_nothing_to_commit(&format!(
                "Width is 7.\n\n{indent}Nothing to commit\nTASK_REPORT: COMPLETE"
            )));
            assert!(!claims_nothing_to_commit(&format!(
                "Nothing to commit\n\n{indent}sample answer\nTASK_REPORT: COMPLETE"
            )));
            assert!(!claims_nothing_to_commit(&format!(
                "Width is 7.\nNOT DONE:\n{indent}missing check\nNothing to commit\nTASK_REPORT: COMPLETE"
            )));
            assert_eq!(
                tip_of(&format!("TASK_REPORT: COMPLETE fixed\n\n{indent}tip=<tip>")),
                None
            );
            for example in [
                "QUESTION: which file?",
                "BLOCKER: missing file",
                "Which file?",
                "SPLIT: sample",
                "TASK_REPORT: PARTIAL",
            ] {
                assert_eq!(
                    classify_worker_reply(
                        &format!("{indent}{example}"),
                        TASK,
                        None,
                        ReportScope::strict()
                    ),
                    WorkerReply::NotReport,
                    "{indent:?} {example}"
                );
            }
        }
        assert!(claims_nothing_to_commit(
            "Width is 7.\n   Nothing to commit\nTASK_REPORT: COMPLETE"
        ));
    }

    #[test]
    fn claims_nothing_to_commit_requires_agreed_line_answer_and_clean_fields() {
        for yes in [
            "The default width is 7.\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\nTASK_REPORT task_1: COMPLETE The default width is 7.",
            "Nothing to commit\nTASK_REPORT: COMPLETE The width is 7.",
            "DONE: COMPLETE The default width is 7.\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "預設寬度是 7。\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\nNothing to commit\nNOT DONE:\n- none\n\nBLOCKERS:\nnone\nTASK_REPORT task_1: COMPLETE",
            "NOT DONE:\n- none\nThe width is 7.\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\nNothing to commit\n**NOT DONE:** nothing\nTASK_REPORT: COMPLETE",
            "The width is 7.\nNothing to commit\nNOT DONE: none.\nBLOCKERS: 無\nTASK_REPORT task_1: COMPLETE",
            "Partial results show the width is 7.\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\n`Nothing to commit`\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\n`Nothing to commit`\n`TASK_REPORT task_1: COMPLETE`",
            "The width is 7.\n- **NOTHING TO COMMIT.**\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\n‘nothing to commit’\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\nNothing to commit\nBlockers: none\nTASK_REPORT task_1: COMPLETE",
            "The width is 7.\nNothing to commit\n1. not done：無\nTASK_REPORT task_1: COMPLETE",
        ] {
            assert!(claims_nothing_to_commit(yes), "expected true: {yes:?}");
        }
        // Without the exact standalone line, prose and legacy phrases never close.
        for no in [
            "The default width is 7.\nTASK_REPORT task_1: COMPLETE",
            "The answer is 42. Nothing to commit.\nTASK_REPORT task_1: COMPLETE",
            "No file changes needed.\nTASK_REPORT task_1: COMPLETE",
            "TASK_REPORT task_1: COMPLETE tip=none",
            "無需提交，僅回答問題。\nTASK_REPORT task_1: COMPLETE",
            "沒有檔案變更，答案是 A。\nTASK_REPORT task_1: COMPLETE",
            "I updated src/main.rs.\nTASK_REPORT task_1: COMPLETE",
            "```text\nNothing to commit\n```\nThe default width is 7.\nTASK_REPORT task_1: COMPLETE",
            "> Nothing to commit\nThe default width is 7.\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\nTASK_REPORT task_1: COMPLETE",
            "`Nothing to commit`\nTASK_REPORT task_1: **complete**",
            "`Nothing to commit`\n`TASK_REPORT task_1: COMPLETE`",
            "Nothing to commit\nTASK_REPORT: COMPLETE",
            "Nothing to commit\nTASK_REPORT task_1: COMPLETE tip=none",
            "Nothing to commit\nNOT DONE: none\nBLOCKERS: none\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\n```text\nhello\n```\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\n> quoted\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\nCHECK unit: exit 0\nTASK_REPORT task_1: COMPLETE",
            "TASK_REPORT task_1: COMPLETE tip=0123456789abcdef0123456789abcdef01234567",
        ] {
            assert!(!claims_nothing_to_commit(no), "expected false: {no:?}");
        }
        // All cases found across reviews r1-r3 must stay open.
        for open in [
            "I looked.\nNOT DONE: the file was not found\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n- the file was not found\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n- none\n- the file was not found\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nBLOCKERS: no access\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nBLOCKER: no access\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nQUESTION: which file\nTASK_REPORT task_1: COMPLETE",
            "Which file do you mean?\nTASK_REPORT task_1: COMPLETE",
            "Which file do you mean?\nCHECK unit: exit 0\nTASK_REPORT task_1: COMPLETE",
            "Which file do you mean?\nASSUMPTIONS: none\nTASK_REPORT task_1: COMPLETE",
            "要改哪一個檔案？\nTASK_REPORT task_1: COMPLETE",
            "Which file do you mean?\nTASK_REPORT task_1: COMPLETE gave up",
            "Which file do you mean?\nTASK_REPORT: COMPLETE",
            "TASK_REPORT: COMPLETE",
            "I looked.\nNOT DONE:\n1. the file was not found\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n  the file was not found\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n**NOT DONE:** the file was not found\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n- BLOCKER: no access\nTASK_REPORT task_1: COMPLETE",
            "I could not find the file.\nTASK_REPORT task_1: COMPLETE",
            "Not done: the file was not found.\nTASK_REPORT task_1: COMPLETE",
            "NOT DONE - the file was not found.\nTASK_REPORT task_1: COMPLETE",
            // Structured fields still veto even when the agreed line is present.
            "I looked.\nQUESTION: which file\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n### QUESTION: which file\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nBLOCKER: no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n- BLOCKER: no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nPARTIAL\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nPARTIAL: still checking\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n- PARTIAL: still checking\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE: the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n- the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n- none\n- the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n1. the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE:\n  the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n**NOT DONE:** the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nBLOCKERS: no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nBLOCKERS:\n• no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "The answer is 7.\nNOT DONE:\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            // Case-insensitive, full-width colon, and numbered structured fields also veto.
            "I looked.\nBlockers: no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nNOT DONE : the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nBLOCKER：no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n1. BLOCKER: no access\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\n2) question：which file\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nnot done：\n- the file was not found\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "I looked.\nPartial: still checking\nNothing to commit\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\nAssumptions: none\nTASK_REPORT task_1: COMPLETE",
            "Nothing to commit\n1. BLOCKERS：none\nTASK_REPORT task_1: COMPLETE",
        ] {
            assert!(!claims_nothing_to_commit(open), "expected false: {open:?}");
        }
    }

    #[test]
    fn report_typography_keeps_meaning_without_accepting_examples() {
        for marker in [
            "`Nothing to commit`",
            "- **nothing to commit.**",
            "‘NOTHING TO COMMIT’",
        ] {
            let reply = format!("The width is 7.\n{marker}\nTASK_REPORT {TASK}: COMPLETE");
            assert!(claims_nothing_to_commit(&reply), "{reply}");
            let quoted =
                format!("The width is 7.\n```\n{marker}\n```\nTASK_REPORT {TASK}: COMPLETE");
            assert!(!claims_nothing_to_commit(&quoted), "{quoted}");
        }
        for field in [
            "- **question:** which file?",
            "`BLOCKER:` no access",
            "*not done:* still open",
            "NOT DONE - still open: see tests",
            "### Not done\n- docs",
            "NOT DONE -\n- tests",
            "**Blockers** — missing files",
            "Question – which file?",
            "1. partial - still checking",
        ] {
            let reply = format!(
                "The width is 7.\n{field}\n`Nothing to commit`\nTASK_REPORT {TASK}: COMPLETE"
            );
            assert!(!claims_nothing_to_commit(&reply), "{reply}");
        }
        assert!(claims_nothing_to_commit(&format!(
            "The default is 7.\nNOT DONE - none\nNothing to commit\nTASK_REPORT {TASK}: COMPLETE"
        )));
        let reply = format!("TASK_REPORT {TASK}: **complete** `TIP={TIP}`.");
        assert!(
            matches!(classify_worker_reply(&reply, TASK, None, ReportScope::strict()), WorkerReply::Complete { tip, .. } if tip == TIP)
        );
        let framed = format!("- `TASK_REPORT {TASK}: COMPLETE tip={TIP}`");
        assert!(
            matches!(classify_worker_reply(&framed, TASK, None, ReportScope::strict()), WorkerReply::Complete { tip, .. } if tip == TIP)
        );
        let fenced = format!("```text\nTASK_REPORT {TASK}: COMPLETE tip={TIP}\n```");
        assert!(matches!(
            classify_worker_reply(&fenced, TASK, None, ReportScope::strict()),
            WorkerReply::NotReport
        ));
        let partial = format!("TASK_REPORT {TASK}: `partial` still working");
        assert!(matches!(
            classify_worker_reply(&partial, TASK, None, ReportScope::strict()),
            WorkerReply::Partial { .. }
        ));
        assert!(matches!(
            classify_worker_reply(
                "- **question:** which file?",
                TASK,
                None,
                ReportScope::strict()
            ),
            WorkerReply::Refused("worker_reply_blocker")
        ));
        assert!(!claims_nothing_to_commit(&format!(
            "Nothing to commit in prose.\nTASK_REPORT {TASK}: COMPLETE"
        )));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceKey {
    Check,
    Repro,
    RootCause,
    Baseline,
    Result,
    Method,
    Refs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckEvidence {
    pub name: Option<String>,
    pub exit: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub checks: Vec<crate::orch_evidence::CheckEvidence>,
    pub repro: Option<String>,
    pub root_cause: Option<String>,
    pub baseline: Option<String>,
    pub result: Option<String>,
    pub method: Option<String>,
    pub refs: Vec<String>,
}

pub fn evidence_of(report: &str) -> crate::orch_evidence::Evidence {
    let mut out = Evidence {
        checks: Vec::new(),
        repro: None,
        root_cause: None,
        baseline: None,
        result: None,
        method: None,
        refs: Vec::new(),
    };
    let lines = split_lines(report);
    let start = lines.iter().position(|line| is_task_report_line(line));
    let mut fenced = false;
    for (i, line) in lines.iter().enumerate().skip(start.unwrap_or(0)) {
        if js_trim_start(line).starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if start.is_some() && js_trim(line).is_empty() {
            break;
        }
        let cleaned = clean_line(line);
        if let (true, Some(cleaned)) = (start == Some(i), &cleaned) {
            for segment in split_segments(strip_star_task_report(cleaned)) {
                if let Some(found) = key_line(segment) {
                    add_evidence(&mut out, found);
                }
            }
            continue;
        }
        match cleaned.as_deref().and_then(key_line) {
            Some(found) => add_evidence(&mut out, found),
            None if start.is_some() && !line.starts_with(is_js_space) => break,
            None => {}
        }
    }
    out
}

pub fn evidence_lines(evidence: &crate::orch_evidence::Evidence) -> Vec<String> {
    let mut lines = Vec::new();
    for check in evidence.checks.iter().take(MAX_EMITTED_CHECKS) {
        let name = check
            .name
            .as_deref()
            .map(|name| js_trim(name).to_lowercase())
            .unwrap_or_default();
        let valid = (1..=MAX_CHECK_NAME_CHARS).contains(&name.chars().count())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if let (true, Some(exit)) = (valid, check.exit) {
            lines.push(format!("CHECK {name}: exit {exit}"));
        }
    }
    let fields = [
        ("REPRO", &evidence.repro),
        ("ROOT_CAUSE", &evidence.root_cause),
        ("BASELINE", &evidence.baseline),
        ("RESULT", &evidence.result),
        ("METHOD", &evidence.method),
    ];
    for (key, value) in fields {
        let value = one_line(value.as_deref().unwrap_or(""));
        if !value.is_empty() {
            lines.push(format!("{key}: {value}"));
        }
    }
    let refs: Vec<String> = evidence
        .refs
        .iter()
        .map(|item| one_line(item))
        .filter(|item| !item.is_empty())
        .take(MAX_EMITTED_REFS)
        .collect();
    if !refs.is_empty() {
        lines.push(format!("REFS: {}", refs.join(", ")));
    }
    lines
}

pub fn max_evidence_chars() -> usize {
    MAX_VALUE_CHARS
}

const MAX_VALUE_CHARS: usize = 2000;
const MAX_EMITTED_CHECKS: usize = 20;
const MAX_CHECK_NAME_CHARS: usize = 40;
const MAX_EMITTED_VALUE_CHARS: usize = 300;
const MAX_EMITTED_REFS: usize = 50;
const KEYS: [&str; 7] = [
    "CHECK",
    "REPRO",
    "ROOT_CAUSE",
    "BASELINE",
    "RESULT",
    "METHOD",
    "REFS",
];

use wefton_foundation::name_bounds::is_js_space;

pub(crate) fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub(crate) fn is_marker(c: char) -> bool {
    matches!(c, '*' | '_' | '`')
}

pub(crate) fn is_colon(c: char) -> bool {
    c == ':' || c == '：'
}

pub(crate) fn js_trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_space)
}

pub(crate) fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

pub(crate) fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub(crate) fn boundary(s: &str, at: usize) -> bool {
    let before = s[..at].chars().next_back().is_some_and(is_word);
    before != s[at..].chars().next().is_some_and(is_word)
}

pub(crate) fn starts_word(s: &str, word: &str) -> bool {
    s.starts_with(word) && boundary(s, word.len())
}

pub(crate) fn strip_bullet(s: &str) -> &str {
    let digits = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let mark = if s.starts_with(['-', '+', '*']) {
        1
    } else if digits > 0 && s[digits..].starts_with(['.', ')']) {
        digits + 1
    } else {
        return s;
    };
    let rest = js_trim_start(&s[mark..]);
    if rest.len() < s.len() - mark { rest } else { s }
}

fn is_task_report_line(line: &str) -> bool {
    let s = js_trim_start(line);
    [strip_bullet(s), s]
        .iter()
        .any(|candidate| starts_word(candidate.trim_start_matches(is_marker), "TASK_REPORT"))
}

fn strip_star_task_report(cleaned: &str) -> &str {
    let rest = cleaned.trim_start_matches('*');
    if rest.len() < cleaned.len() && starts_word(rest, "TASK_REPORT") {
        js_trim_start(&rest["TASK_REPORT".len()..])
    } else {
        cleaned
    }
}

pub(crate) fn drop_marker_before_colon(s: &str) -> String {
    let mut chars = s.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if !is_marker(c) {
            continue;
        }
        let mut end = start + c.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !is_marker(next) {
                break;
            }
            end = at + next.len_utf8();
            chars.next();
        }
        if js_trim_start(&s[end..]).starts_with(is_colon) {
            return format!("{}{}", &s[..start], &s[end..]);
        }
    }
    s.to_string()
}

fn clean_line(line: &str) -> Option<String> {
    let s = js_trim_start(line);
    if s.starts_with('>') {
        return None;
    }
    let s = strip_bullet(s).trim_start_matches(is_marker);
    let upper = |t: &str| t.len() - t.trim_start_matches(|c: char| c.is_ascii_uppercase()).len();
    let mut ident = upper(s);
    while ident > 0 && s[ident..].starts_with('_') && upper(&s[ident + 1..]) > 0 {
        ident += 1 + upper(&s[ident + 1..]);
    }
    let after = s[ident..].trim_start_matches(is_marker);
    let markers = after.len() < s.len() - ident;
    let s = if ident > 0 && markers && after.starts_with(|c: char| is_js_space(c) || is_colon(c)) {
        format!("{}{}", &s[..ident], after)
    } else {
        s.to_string()
    };
    Some(drop_marker_before_colon(&s))
}

fn key_line(s: &str) -> Option<(&'static str, &str, &str)> {
    let key = KEYS.iter().find(|key| starts_word(s, key))?;
    let rest = &s[key.len()..];
    let colon = rest.find(is_colon)?;
    let value = js_trim(&rest[colon + rest[colon..].chars().next()?.len_utf8()..]);
    if value.contains(['\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    Some((key, js_trim(&rest[..colon]), value))
}

fn split_segments(text: &str) -> Vec<&str> {
    let key_follows = |s: &str| {
        KEYS.iter()
            .any(|key| starts_word(s, key) && js_trim_start(&s[key.len()..]).starts_with(is_colon))
    };
    let mut parts = Vec::new();
    let (mut from, mut at) = (0, 0);
    while at < text.len() {
        let rest = &text[at..];
        let spaces = rest.len() - js_trim_start(rest).len();
        let after = &rest[spaces..];
        let cut = if let Some(tail) = after.strip_prefix(';') {
            Some(spaces + 1 + tail.len() - js_trim_start(tail).len())
        } else {
            (spaces > 0 && key_follows(after)).then_some(spaces)
        };
        if let Some(len) = cut {
            parts.push(&text[from..at]);
            at += len;
            from = at;
        } else {
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    parts.push(&text[from..]);
    parts
}

fn add_evidence(out: &mut Evidence, (key, label, raw): (&str, &str, &str)) {
    let value = take_chars(raw, MAX_VALUE_CHARS);
    let slot = match (key, label.is_empty()) {
        ("CHECK", _) => {
            let name = (!label.is_empty()).then(|| label.to_string());
            out.checks.push(CheckEvidence {
                name,
                exit: exit_of(&value),
                text: value,
            });
            return;
        }
        (_, false) => return,
        ("REFS", true) => {
            let refs =
                value.split(|c: char| matches!(c, ',' | '，' | ';' | '；') || is_js_space(c));
            out.refs
                .extend(refs.filter(|item| !item.is_empty()).map(str::to_string));
            return;
        }
        ("REPRO", true) => &mut out.repro,
        ("ROOT_CAUSE", true) => &mut out.root_cause,
        ("BASELINE", true) => &mut out.baseline,
        ("RESULT", true) => &mut out.result,
        _ => &mut out.method,
    };
    let joined = match slot.take() {
        Some(before) => format!("{before}\n{value}"),
        None => value,
    };
    *slot = Some(take_chars(&joined, MAX_VALUE_CHARS));
}

fn exit_of(value: &str) -> Option<i64> {
    let lower = value.to_ascii_lowercase();
    for (at, _) in lower.match_indices("exit") {
        if !boundary(&lower, at) {
            continue;
        }
        let rest = &lower[at + 4..];
        let with_code = js_trim_start(rest)
            .strip_prefix("code")
            .and_then(exit_number);
        if let Some(found) = with_code.or_else(|| exit_number(rest)) {
            return found.parse().ok();
        }
    }
    let starts = |words: &[&str]| {
        words
            .iter()
            .any(|word| lower.starts_with(word) && boundary(&lower, word.len()))
    };
    if starts(&["passed", "pass", "ok", "green", "通過", "通过"]) {
        Some(0)
    } else if starts(&["failed", "fail", "red", "失敗", "失败"]) {
        Some(1)
    } else {
        None
    }
}

fn exit_number(s: &str) -> Option<&str> {
    let s = js_trim_start(s);
    let s = js_trim_start(s.strip_prefix([':', '=']).unwrap_or(s));
    let digits = s.strip_prefix('-').unwrap_or(s);
    let n = digits.len()
        - digits
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    (n > 0).then(|| &s[..s.len() - digits.len() + n])
}

fn one_line(value: &str) -> String {
    let words: Vec<&str> = value
        .split(is_js_space)
        .filter(|word| !word.is_empty())
        .collect();
    take_chars(&words.join(" "), MAX_EMITTED_VALUE_CHARS)
}

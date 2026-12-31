//! Finds the English texts in the product sources that a person can meet,
//! for the text table test. Standard library only.

use std::path::{Path, PathBuf};

/// What the sources hold.
pub struct Sources {
    /// Literals in an error, refusal or print position.
    pub texts: Vec<Found>,
    /// Every other literal too, as a template: a table entry must be one of these.
    pub literals: std::collections::BTreeSet<String>,
}

/// One string literal in an error, refusal or print position.
pub struct Found {
    /// Path relative to the workspace root, with forward slashes.
    pub file: String,
    pub line: usize,
    /// The literal with format placeholders written as `{name}`.
    pub template: String,
    /// A reason token found in the same call, when there is one.
    pub reason: Option<String>,
}

struct Frame {
    open: char,
    name: String,
    before: String,
    start: usize,
}

const ERROR_WORDS: &[&str] = &[
    "err",
    "refus",
    "fail",
    "invalid",
    "usage",
    "denied",
    "deny",
    "conflict",
    "not_found",
    "missing",
    "unsupported",
    "unavailable",
    "reject",
    "held",
    "bad_",
    "corrupt",
    "integrity",
    "forbid",
    "unsafe",
    "blocked",
    "stale",
    "notice",
    "warn",
    "hint",
    "die",
    "bail",
];
const WRAPPERS: &[&str] = &[
    "",
    "format",
    "to_string",
    "to_owned",
    "into",
    "from",
    "String",
    "Some",
    "concat",
    "Cow",
    "Owned",
    "Borrowed",
    "Box",
    "new",
    "JsonValue",
    "text",
    "Json",
    "format_args",
];
const NOT_TEXT_CALLS: &[&str] = &[
    "pick",
    "pick_lang",
    "debug_assert",
    "assert",
    "assert_eq",
    "assert_ne",
    "expect",
    "panic",
    "unreachable",
    "trace",
    "debug",
    "info",
    "expect_err",
    "matches",
    "contains",
    "starts_with",
    "strip_prefix",
    "ends_with",
    "find",
    "split",
    "replace",
    "prefix",
];
const PRINT_CALLS: &[&str] = &["eprintln", "eprint", "println", "print", "writeln", "write"];
const EXTRA_CALLS: &[&str] = &[
    "Err",
    "ok_or",
    "ok_or_else",
    "map_err",
    "Runtime",
    "Usage",
    "Service",
];
const TEXT_NAMES: &[&str] = &[
    "message", "msg", "m", "detail", "hint", "why", "guidance", "remedy",
];

const CONST_WORDS: &[&str] = &[
    "NOTICE",
    "WARNING",
    "HINT",
    "MESSAGE",
    "ERROR",
    "USAGE",
    "REFUS",
    "GUIDANCE",
    "REASON_EN",
    "REFUSED",
];

fn ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn tail(code: &str, n: usize) -> &str {
    let mut start = code.len().saturating_sub(n);
    while !code.is_char_boundary(start) {
        start += 1;
    }
    &code[start..]
}

/// The last identifier of `text`, and what stands before it.
fn last_word(text: &str) -> (&str, &str) {
    let text = text.trim_end();
    let head = text.trim_end_matches(ident);
    (head, &text[head.len()..])
}

/// `message:` / `hint:` field, or `let message = `, directly before a value.
fn names_a_text(before: &str) -> bool {
    let mut text = before.trim_end();
    for wrapper in ["format!", "String::from"] {
        text = text.strip_suffix(wrapper).unwrap_or(text).trim_end();
    }
    text = text.strip_suffix('&').unwrap_or(text).trim_end();
    if let Some(head) = text.strip_suffix(':') {
        return !head.ends_with(':')
            && matches!(
                last_word(head).1,
                "message" | "hint" | "guidance" | "remedy"
            );
    }
    let Some(mut head) = text.strip_suffix('=') else {
        return false;
    };
    head = head.trim_end();
    if let Some((left, _)) = head.rsplit_once(':')
        && !left.ends_with(':')
    {
        head = left;
    }
    let (rest, name) = last_word(head);
    let (rest, word) = last_word(rest);
    if matches!(word, "const" | "static") {
        return CONST_WORDS.iter().any(|part| name.contains(part));
    }
    TEXT_NAMES.contains(&name) && (word == "let" || (word == "mut" && last_word(rest).1 == "let"))
}

fn in_text_position(frames: &[Frame], before: &str) -> bool {
    if names_a_text(before) {
        return true;
    }
    for frame in frames.iter().rev() {
        if names_a_text(&frame.before) {
            return true;
        }
        if frame.open == '{' && !frame.name.is_empty() && frame.name != "WeftonError" {
            return false;
        }
        let name = frame.name.as_str();
        if NOT_TEXT_CALLS.contains(&name) {
            return false;
        }
        if PRINT_CALLS.contains(&name) {
            return true;
        }
        if WRAPPERS.contains(&name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        return EXTRA_CALLS.contains(&name) || ERROR_WORDS.iter().any(|word| lower.contains(word));
    }
    false
}

fn reads_as_text(value: &str) -> bool {
    if value
        .chars()
        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        || !value.trim().contains(' ')
    {
        return false;
    }
    let first = value.trim_start().split(' ').next().unwrap_or_default();
    if [
        "SELECT", "INSERT", "UPDATE", "DELETE", "PRAGMA", "CREATE", "BEGIN", "ALTER", "DROP",
    ]
    .contains(&first)
    {
        return false;
    }
    value
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| word.len() >= 2)
        .count()
        >= 2
}

/// A sentence returned from a function or a match arm.
fn returned_sentence(before: &str, value: &str) -> bool {
    let mut text = before.trim_end();
    for wrapper in ["Some(", "Err("] {
        text = text.strip_suffix(wrapper).unwrap_or(text).trim_end();
    }
    (text.ends_with("=>") || last_word(text).1 == "return")
        && value
            .split(|c: char| !c.is_ascii_alphabetic())
            .filter(|word| word.len() >= 3)
            .count()
            >= 3
}

/// `{}`, `{:?}` and `{name:spec}` become `{p1}` and `{name}`.
pub fn template(literal: &str) -> String {
    let chars: Vec<char> = literal.chars().collect();
    let mut out = String::new();
    let (mut i, mut positional) = (0, 0);
    let formats = literal.contains('{');
    while i < chars.len() {
        let c = chars[i];
        if formats && (c == '{' || c == '}') && chars.get(i + 1) == Some(&c) {
            out.push(c);
            i += 2;
            continue;
        }
        if c == '{'
            && let Some(len) = chars[i + 1..].iter().position(|c| *c == '}')
        {
            let inside: String = chars[i + 1..i + 1 + len].iter().collect();
            let name = inside.split(':').next().unwrap_or_default();
            if name.chars().all(ident) {
                if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) {
                    positional += 1;
                    out.push_str(&format!("{{p{positional}}}"));
                } else {
                    out.push_str(&format!("{{{name}}}"));
                }
                i += len + 2;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn reason_like(value: &str) -> bool {
    value.len() > 4
        && value.contains('_')
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Reads one string literal starting at `chars[i] == '"'`.
fn cooked(chars: &[char], mut i: usize) -> (String, usize) {
    let mut value = String::new();
    i += 1;
    while i < chars.len() && chars[i] != '"' {
        if chars[i] != '\\' {
            value.push(chars[i]);
            i += 1;
            continue;
        }
        match chars.get(i + 1) {
            Some('\n') | Some('\r') => {
                i += 1;
                while chars.get(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                continue;
            }
            Some('n') => value.push('\n'),
            Some('t') => value.push('\t'),
            Some('r') => value.push('\r'),
            Some('0') => value.push('\0'),
            Some('u') => {
                let end = (i..chars.len()).find(|&j| chars[j] == '}').unwrap_or(i + 2);
                let hex: String = chars[i + 3..end].iter().collect();
                value.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                i = end + 1;
                continue;
            }
            Some(other) => value.push(*other),
            None => {}
        }
        i += 2;
    }
    (value, i + 1)
}

struct Raw {
    value: String,
    line: usize,
    frames: Vec<usize>,
}

fn scan(file: &str, source: &str, out: &mut Sources) {
    let chars: Vec<char> = source.chars().collect();
    let mut code = String::new();
    let mut frames: Vec<Frame> = Vec::new();
    let mut found: Vec<Raw> = Vec::new();
    let mut reasons: Vec<Option<String>> = Vec::new();
    let (mut i, mut line, mut serial) = (0, 1, 0);
    let mut test_attribute = false;
    let mut test_depth: Option<usize> = None;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                line += usize::from(chars[i] == '\n');
                i += 1;
            }
            i += 2;
            continue;
        }
        let word_before = i > 0 && ident(chars[i - 1]) && chars[i - 1] != 'b';
        let raw_hashes = (c == 'r' && !word_before)
            .then(|| chars[i + 1..].iter().take_while(|c| **c == '#').count())
            .filter(|n| chars.get(i + 1 + n) == Some(&'"'));
        let literal = if let Some(n) = raw_hashes {
            let start = i + 2 + n;
            let mut end = start;
            while end < chars.len()
                && !(chars[end] == '"' && (1..=n).all(|k| chars.get(end + k) == Some(&'#')))
            {
                end += 1;
            }
            Some((chars[start..end].iter().collect::<String>(), end + 1 + n))
        } else if c == '"' {
            Some(cooked(&chars, i))
        } else {
            None
        };
        if let Some((value, end)) = literal {
            if reason_like(&value)
                && let Some(frame) = frames
                    .iter_mut()
                    .rev()
                    .find(|f| !WRAPPERS.contains(&f.name.as_str()) || f.open == '{')
            {
                reasons[frame.start] = Some(value.clone());
            }
            out.literals.insert(template(&value));
            if test_depth.is_none()
                && reads_as_text(&value)
                && (in_text_position(&frames, tail(&code, 80))
                    || returned_sentence(tail(&code, 80), &value))
            {
                found.push(Raw {
                    value,
                    line,
                    frames: frames.iter().rev().take(4).map(|f| f.start).collect(),
                });
            }
            line += chars[i..end.min(chars.len())]
                .iter()
                .filter(|c| **c == '\n')
                .count();
            code.push('"');
            i = end;
            continue;
        }
        if c == '\'' {
            let close = if next == Some('\\') {
                (i + 3..(i + 12).min(chars.len())).find(|&j| chars[j] == '\'')
            } else {
                (chars.get(i + 2) == Some(&'\'')).then_some(i + 2)
            };
            if let Some(close) = close {
                code.push_str("' '");
                i = close + 1;
                continue;
            }
        }
        if matches!(c, '(' | '[' | '{') {
            let before = tail(&code, 60).to_owned();
            let trimmed = before.trim_end();
            let trimmed = trimmed.strip_suffix('!').unwrap_or(trimmed);
            let name = last_word(trimmed).1.to_owned();
            if c == '{' && test_attribute && last_word(last_word(trimmed).0).1 == "mod" {
                test_depth = test_depth.or(Some(frames.len()));
                test_attribute = false;
            }
            reasons.push(None);
            frames.push(Frame {
                open: c,
                name,
                before,
                start: serial,
            });
            serial += 1;
        } else if matches!(c, ')' | ']' | '}') {
            frames.pop();
            if test_depth == Some(frames.len()) {
                test_depth = None;
            }
            if c == ']' {
                let attribute = tail(&code, 24);
                if attribute.ends_with("#[cfg(test)") || attribute.contains("#[cfg(all(test") {
                    test_attribute = true;
                }
            }
        } else if c == ';' {
            test_attribute = false;
        }
        line += usize::from(c == '\n');
        code.push(c);
        i += 1;
    }
    for raw in found {
        let reason = raw.frames.iter().find_map(|s| reasons[*s].clone());
        out.texts.push(Found {
            file: file.to_owned(),
            line: raw.line,
            template: template(&raw.value),
            reason,
        });
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn product_source(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or_default();
    !(file.starts_with("crates/testkit/")
        || file.contains("/bin/")
        || file.contains("/tests/")
        || name == "tests.rs"
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name.contains("_e2e")
        || name.contains("fake"))
}

/// Every text of every product source file under `root/crates`.
pub fn collect(root: &Path) -> std::io::Result<Sources> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root.join("crates"))? {
        let src = entry?.path().join("src");
        if src.is_dir() {
            walk(&src, &mut files)?;
        }
    }
    files.sort();
    let mut out = Sources {
        texts: Vec::new(),
        literals: Default::default(),
    };
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let file = relative.to_string_lossy().replace('\\', "/");
        if !product_source(&file) {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        if source
            .lines()
            .take(8)
            .any(|l| l.starts_with("#![cfg(test)]"))
        {
            continue;
        }
        scan(&file, &source, &mut out);
    }
    Ok(out)
}

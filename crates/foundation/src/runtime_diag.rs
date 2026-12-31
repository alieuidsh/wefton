use crate::output_sanitize::{CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text};
use crate::redact::{HeldValueRegistry, replace_registered_held};

const REDACTED: &str = "[redacted]";

pub fn diagnostic_limit() -> usize {
    2048
}

pub fn diagnostic_head_limit() -> usize {
    500
}

fn sanitize_opts() -> OutputSanitizeOptions {
    OutputSanitizeOptions {
        csi_pattern: CsiPattern::Output,
        osc_newline: OscNewline::Span,
    }
}

fn orphan_sgr(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < c.len() {
        if c[i] != '[' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        let before_m = i;
        let mut had_digits = false;
        if i < c.len() && c[i].is_ascii_digit() {
            let mut digits = 0;
            while i < c.len() && c[i].is_ascii_digit() && digits < 3 {
                digits += 1;
                i += 1;
            }
            had_digits = digits > 0;
            while had_digits && i < c.len() && c[i] == ';' {
                i += 1;
                let mut seg = 0;
                while i < c.len() && c[i].is_ascii_digit() && seg < 3 {
                    seg += 1;
                    i += 1;
                }
                if seg == 0 {
                    i = before_m;
                    had_digits = false;
                    break;
                }
            }
        }
        if i < c.len() && c[i] == 'm' && (had_digits || before_m == i) {
            i += 1;
        } else {
            i = start + 1;
            out.push('[');
        }
    }
    out
}

fn drop_controls(text: &str) -> String {
    text.chars()
        .filter(|c| *c == '\t' || *c == '\n' || (*c > '\x1f' && *c != '\x7f'))
        .collect()
}

fn trim_unfinished_csi(text: &str) -> String {
    let mut out = text.to_string();
    if let Some(pos) = out.rfind('\u{001b}') {
        let tail = &out[pos..];
        let chars: Vec<char> = tail.chars().collect();
        if chars.get(1) == Some(&'[') {
            let mut ok = true;
            for c in chars.iter().skip(2) {
                if ('0'..='?').contains(c) || (' '..='/').contains(c) {
                    continue;
                }
                ok = false;
                break;
            }
            if ok {
                out.truncate(pos);
            }
        }
    }
    out
}

pub fn strip_ansi(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let base = sanitize_output_text(text, &sanitize_opts());
    orphan_sgr(&drop_controls(&trim_unfinished_csi(&base)))
}

fn word(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
}

fn boundary(c: &[char], p: usize) -> bool {
    word(p.checked_sub(1).and_then(|q| c.get(q))) != word(c.get(p))
}

fn is_value_end(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\'' | '"')
}

fn mask_held_exact(text: &str, held: &HeldValueRegistry) -> String {
    replace_registered_held(text, held, REDACTED)
}

fn shape_token(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn b7_at(c: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(c, i) {
        return None;
    }
    let prefs = ["AIza", "xai-", "hf_", "npm_"];
    let p = prefs.iter().find(|p| {
        let p: Vec<char> = p.chars().collect();
        i + p.len() <= c.len() && c[i..i + p.len()] == p[..]
    })?;
    let mut j = i + p.len();
    while j < c.len() && shape_token(c[j]) {
        j += 1;
    }
    (j >= i + p.len() + 16).then(|| (j, REDACTED.to_string()))
}

fn has_prefix(c: &[char], i: usize, lit: &str) -> bool {
    let p: Vec<char> = lit.chars().collect();
    i + p.len() <= c.len() && c[i..i + p.len()] == p[..]
}

fn provider_key_at(c: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(c, i) {
        return None;
    }
    if let Some(m) = b7_at(c, i) {
        return Some(m);
    }
    for p in ["sk", "pk", "rk", "nvapi", "gsk", "or"] {
        if !has_prefix(c, i, p) {
            continue;
        }
        let mut j = i + p.len();
        if j >= c.len() || (c[j] != '-' && c[j] != '_') {
            continue;
        }
        j += 1;
        let s = j;
        while j < c.len() && shape_token(c[j]) {
            j += 1;
        }
        if j >= s + 12 {
            return Some((j, REDACTED.to_string()));
        }
    }
    None
}

fn secret_name_end(c: &[char], i: usize) -> Option<usize> {
    if !boundary(c, i) {
        return None;
    }
    let mut j = i;
    while j < c.len() && (c[j].is_ascii_alphanumeric() || c[j] == '_') {
        j += 1;
    }
    if j == i {
        return None;
    }
    let name: String = c[i..j].iter().collect();
    let u = name.to_ascii_uppercase();
    (u.contains("KEY")
        || u.contains("TOKEN")
        || u.contains("SECRET")
        || u.contains("PASSWORD")
        || u.contains("PASSWD"))
    .then_some(j)
}

fn auth_token_at(c: &[char], i: usize) -> Option<(usize, String)> {
    let tail: String = c[i..c.len().min(i + 12)].iter().collect();
    let lower = tail.to_ascii_lowercase();
    let (label, skip) = if lower.starts_with("bearer") {
        ("bearer", 6usize)
    } else if lower.starts_with("basic") {
        ("basic", 5usize)
    } else {
        return None;
    };
    let mut j = i + skip;
    if j >= c.len() || !c[j].is_whitespace() {
        return None;
    }
    while j < c.len() && c[j].is_whitespace() {
        j += 1;
    }
    let token_start = j;
    while j < c.len() {
        let ch = c[j];
        let ok = if label == "bearer" {
            ch.is_ascii_alphanumeric() || "._~+/=-".contains(ch)
        } else {
            ch.is_ascii_alphanumeric() || "+/=".contains(ch)
        };
        if ok {
            j += 1;
        } else {
            break;
        }
    }
    if j - token_start < 6 {
        return None;
    }
    let prefix: String = c[i..token_start].iter().collect();
    Some((j, format!("{prefix}{REDACTED}")))
}

fn url_userinfo_at(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'/') || c.get(i + 1) != Some(&'/') {
        return None;
    }
    let user = i + 2;
    let mut k = user;
    while k < c.len() && !(c[k].is_whitespace() || matches!(c[k], ':' | '@' | '/')) {
        k += 1;
    }
    if k >= c.len() || c[k] != ':' || k == user {
        return None;
    }
    let pass = k + 1;
    let mut e = pass;
    while e < c.len() && !(c[e].is_whitespace() || matches!(c[e], '@' | '/')) {
        e += 1;
    }
    if e >= c.len() || c[e] != '@' || e == pass {
        return None;
    }
    Some((e + 1, format!("//{REDACTED}@")))
}

fn redact_shapes(text: &str) -> String {
    let mut out = text.to_string();
    out = crate::redact::replace_all(&out, provider_key_at);
    out = crate::redact::replace_all(&out, auth_token_at);
    out = crate::redact::replace_all(&out, url_userinfo_at);
    out = crate::redact::replace_all(&out, regex_json_scalar);
    out = crate::redact::replace_all(&out, regex_json_quoted);
    out = crate::redact::replace_all(&out, apostrophe_secret_at);
    out = crate::redact::replace_all(&out, |c, i| {
        if matches!(c.get(i.wrapping_sub(1)), Some('"' | '\'')) {
            return None;
        }
        let end_name = secret_name_at(c, i)?;
        let mut v = end_name;
        while v < c.len() && c[v].is_whitespace() {
            v += 1;
        }
        if v >= c.len() || !matches!(c[v], '=' | ':') {
            return None;
        }
        v += 1;
        while v < c.len() && c[v].is_whitespace() {
            v += 1;
        }
        if matches!(c.get(v), Some('"' | '\'')) {
            return None;
        }
        let mut e = v;
        while e < c.len() && !is_value_end(c[e]) && c[e] != '\n' {
            e += 1;
        }
        (e > v).then(|| {
            (
                e,
                format!("{}{REDACTED}", c[i..v].iter().collect::<String>()),
            )
        })
    });
    out = crate::redact::replace_all(&out, |c, i| {
        if matches!(c.get(i.wrapping_sub(1)), Some('"' | '\'')) {
            return None;
        }
        let end_name = secret_name_at(c, i)?;
        let mut v = end_name;
        while v < c.len() && c[v].is_whitespace() {
            v += 1;
        }
        if v >= c.len() || !matches!(c[v], '=' | ':') {
            return None;
        }
        v += 1;
        while v < c.len() && c[v].is_whitespace() {
            v += 1;
        }
        let q = *c.get(v)?;
        if q != '"' && q != '\'' {
            return None;
        }
        let mut e = v + 1;
        while e < c.len() && c[e] != q {
            if c[e] == '\\' && e + 1 < c.len() {
                e += 2;
            } else {
                e += 1;
            }
        }
        if e < c.len() {
            return Some((
                e + 1,
                format!("{}{}{REDACTED}{q}", c[i..v].iter().collect::<String>(), q),
            ));
        }
        Some((
            c.len(),
            format!("{}{}{REDACTED}", c[i..v].iter().collect::<String>(), q),
        ))
    });
    out = crate::redact::replace_all(&out, |c, i| {
        if !boundary(c, i) {
            return None;
        }
        let mut j = i;
        while j < c.len() {
            let ch = c[j];
            if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
                break;
            }
            j += 1;
        }
        (j >= i + 32).then(|| (j, REDACTED.to_string()))
    });
    out
}

fn secret_name_at(c: &[char], i: usize) -> Option<usize> {
    secret_name_end(c, i)
}

fn regex_json_quoted(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'"') {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() && c[j] != '"' {
        j += 1;
    }
    if j >= c.len() {
        return None;
    }
    let key: String = c[i + 1..j].iter().collect();
    let upper = key.to_ascii_uppercase();
    if !(upper.contains("KEY")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("PASSWD"))
    {
        return None;
    }
    let mut k = j + 1;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if c.get(k) != Some(&':') {
        return None;
    }
    k += 1;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if c.get(k) != Some(&'"') {
        return None;
    }
    let mut e = k + 1;
    while e < c.len() && c[e] != '"' {
        if c[e] == '\\' && e + 1 < c.len() {
            e += 2;
        } else {
            e += 1;
        }
    }
    let closed = e < c.len();
    let end = if closed { e + 1 } else { c.len() };
    let value = if closed {
        format!("\"{key}\":\"{REDACTED}\"")
    } else {
        format!("\"{key}\":\"{REDACTED}")
    };
    Some((end, value))
}

fn apostrophe_secret_at(c: &[char], i: usize) -> Option<(usize, String)> {
    let q @ '\'' = *c.get(i)? else {
        return None;
    };
    let mut j = i + 1;
    while j < c.len() && c[j] != q {
        j += 1;
    }
    if j >= c.len() {
        return None;
    }
    let key: String = c[i + 1..j].iter().collect();
    let upper = key.to_ascii_uppercase();
    if !(upper.contains("KEY")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("PASSWD"))
    {
        return None;
    }
    let mut k = j + 1;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if c.get(k) != Some(&':') {
        return None;
    }
    k += 1;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if c.get(k) != Some(&q) {
        return None;
    }
    let mut e = k + 1;
    while e < c.len() && c[e] != q {
        e += 1;
    }
    let end = if e < c.len() { e + 1 } else { c.len() };
    Some((end, format!("{q}{key}{q}: {q}{REDACTED}{q}")))
}

fn regex_json_scalar(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'"') {
        return None;
    }
    let mut j = i + 1;
    while j < c.len() && c[j] != '"' {
        j += 1;
    }
    if j >= c.len() {
        return None;
    }
    let key: String = c[i + 1..j].iter().collect();
    let upper = key.to_ascii_uppercase();
    if !(upper.contains("KEY")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("PASSWD"))
    {
        return None;
    }
    let mut k = j + 1;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if c.get(k) != Some(&':') {
        return None;
    }
    k += 1;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    let mut e = k;
    while e < c.len() && !matches!(c[e], ' ' | '"' | '\'' | ',' | '}' | '{' | '[' | '\n' | ']') {
        e += 1;
    }
    (e > k).then(|| (e, format!("\"{key}\":\"{REDACTED}\"",)))
}

fn redact_all(text: &str, held: &HeldValueRegistry) -> String {
    redact_shapes(&mask_held_exact(text, held))
}

fn js_tail(text: &str, limit: usize) -> String {
    if limit == 0 {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_string();
    }
    let mut start = units.len() - limit;
    if units
        .get(start)
        .is_some_and(|u| (0xDC00..=0xDFFF).contains(u))
    {
        start += 1;
    }
    String::from_utf16(&units[start..]).unwrap_or_default()
}

fn js_head(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    if end > 0 && (0xD800..=0xDBFF).contains(&units[end - 1]) {
        end -= 1;
    }
    String::from_utf16(&units[..end]).unwrap_or_default()
}

pub fn bounded_diagnostic(
    text: &str,
    limit: Option<usize>,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    if text.is_empty() {
        return String::new();
    }
    let limit = limit.unwrap_or_else(diagnostic_limit);
    let stripped = strip_ansi(text);
    let mid = js_tail(&redact_all(&stripped, held), limit);
    js_tail(&redact_all(&mid, held), limit)
}

pub fn bounded_diagnostic_head(
    text: &str,
    limit: Option<usize>,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    if text.is_empty() {
        return String::new();
    }
    let limit = limit.unwrap_or_else(diagnostic_head_limit);
    let stripped = strip_ansi(text);
    let mid = js_head(&redact_all(&stripped, held), limit);
    js_head(&redact_all(&mid, held), limit)
}

pub fn api_route_model_hint(model: Option<&str>, provider: Option<&str>) -> String {
    let shown = model.filter(|m| !m.is_empty()).unwrap_or("<model>");
    let prov = provider
        .filter(|p| !p.is_empty())
        .unwrap_or("<provider-id>");
    let set = crate::next_command::PrintedCommand::wefton(&["api-route", "set"])
        .flag_or_placeholder("provider", prov, "<provider-id>")
        .flag_raw("model", "<model-id>")
        .flag_raw("actor", "human:<name>");
    format!(
        "the provider did not find model {shown}; check the provider's model list, then `{set}` (or add it with `--allow-model <model-id>`)"
    )
}

fn contains_word(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(i, m)| {
        let before = text[..i].chars().next_back();
        let after = text[i + m.len()..].chars().next();
        !word(before.as_ref()) && !word(after.as_ref())
    })
}

pub fn is_model_not_found(reason: &str, text: Option<&str>) -> bool {
    reason == "model_not_found" || text.is_some_and(|t| contains_word(t, "model_not_found"))
}

/// Recognize a diagnostic even when progress lines precede it.
pub fn error_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "error",
        "failed",
        "failure",
        "fatal",
        "denied",
        "unauthorized",
        "authentication required",
        "not found",
        "rate limit",
        "usage limit",
        "panic",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Bound a scrubbed turn diagnostic without discarding either the cause or
/// the runtime's final context. The first line can carry a structured code.
pub fn turn_reason(text: &str) -> String {
    const LIMIT: usize = 512;
    if text.chars().take(LIMIT + 1).count() <= LIMIT {
        return text.to_owned();
    }
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    let mut head: String = first.chars().take(256).collect();
    if !error_line(first)
        && let Some(error) = lines.find(|line| error_line(line))
    {
        head = first.chars().take(64).collect();
        head.push('\n');
        head.extend(error.chars().take(256));
    }
    head.push_str("\n…\n");
    let tail = text
        .chars()
        .rev()
        .take(LIMIT - head.chars().count())
        .collect::<Vec<_>>();
    head.extend(tail.into_iter().rev());
    head
}

#[cfg(test)]
mod redact_shape_tests {
    use super::redact_shapes;

    #[test]
    fn password_single_quoted_once() {
        assert_eq!(
            redact_shapes("password='example-secret'"),
            "password='[redacted]'"
        );
    }
}

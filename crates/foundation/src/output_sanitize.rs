use crate::core_error::JsonValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsiPattern {
    Output,
    Pty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OscNewline {
    Span,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputSanitizeOptions {
    pub csi_pattern: crate::output_sanitize::CsiPattern,
    pub osc_newline: crate::output_sanitize::OscNewline,
}

fn csi_param(c: char, pattern: CsiPattern) -> bool {
    match pattern {
        CsiPattern::Output => c.is_ascii_digit() || (':'..='?').contains(&c),
        CsiPattern::Pty => c.is_ascii_digit() || c == ';' || c == '?',
    }
}

fn is_csi_final(c: char) -> bool {
    ('@'..='~').contains(&c)
}

fn is_csi_intermediate(c: char) -> bool {
    (' '..='/').contains(&c)
}

fn strip_ansi_sequences(value: &str, options: &OutputSanitizeOptions) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{001b}' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '[' {
                let mut j = i + 2;
                while j < chars.len() && csi_param(chars[j], options.csi_pattern) {
                    j += 1;
                }
                while j < chars.len() && is_csi_intermediate(chars[j]) {
                    j += 1;
                }
                if j < chars.len() && is_csi_final(chars[j]) {
                    i = j + 1;
                    continue;
                }
            } else if next == ']' {
                let mut j = i + 2;
                while j < chars.len() {
                    let c = chars[j];
                    if c == '\u{0007}' {
                        i = j + 1;
                        break;
                    }
                    if c == '\u{001b}' && j + 1 < chars.len() && chars[j + 1] == '\\' {
                        i = j + 2;
                        break;
                    }
                    if matches!(options.osc_newline, OscNewline::Stop) && c == '\n' {
                        i = j;
                        break;
                    }
                    if c == '\u{001b}' {
                        i = j;
                        break;
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    i = chars.len();
                }
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn sanitize_output_text(
    value: &str,
    options: &crate::output_sanitize::OutputSanitizeOptions,
) -> String {
    let stripped = strip_ansi_sequences(value, options);
    stripped
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "")
}

pub fn sanitize_output_value(
    mut value: crate::core_error::JsonValue,
    options: &crate::output_sanitize::OutputSanitizeOptions,
) -> crate::core_error::JsonValue {
    let mut pending: Vec<&mut JsonValue> = vec![&mut value];
    while let Some(current) = pending.pop() {
        match current {
            JsonValue::Array(items) => {
                for item in items.iter_mut() {
                    match item {
                        JsonValue::String(text) => *text = sanitize_output_text(text, options),
                        JsonValue::Array(_) | JsonValue::Object(_) => pending.push(item),
                        _ => {}
                    }
                }
            }
            JsonValue::Object(map) => {
                for item in map.values_mut() {
                    match item {
                        JsonValue::String(text) => *text = sanitize_output_text(text, options),
                        JsonValue::Array(_) | JsonValue::Object(_) => pending.push(item),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    value
}

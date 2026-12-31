use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::output_sanitize::{
    CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_text,
};

const SUPPORTED_VERSIONS: [&str; 1] = ["1.0"];
const TEMPLATE_PLACEHOLDER: &str = "(your answer)";
const DEFAULT_PROMPT_MARKER: &str = ">>> ";
const BEGIN_MARKER: &str = "BEGIN_REPLY";
const END_MARKER: &str = "END_OF_REPLY";

fn invalid_input(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

pub fn parser_versions() -> Vec<String> {
    SUPPORTED_VERSIONS
        .iter()
        .map(|version| version.to_string())
        .collect()
}

pub fn template_placeholder() -> String {
    TEMPLATE_PLACEHOLDER.to_string()
}

pub fn default_prompt_marker() -> String {
    DEFAULT_PROMPT_MARKER.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyMarkers {
    pub begin: String,
    pub end: String,
}

pub fn reply_markers(
    nonce: &str,
) -> Result<crate::pty_parse::ReplyMarkers, wefton_foundation::core_error::WeftonError> {
    let allowed = nonce
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !allowed || !(8..=64).contains(&nonce.len()) {
        return Err(invalid_input(
            "nonce must be 8-64 characters of [A-Za-z0-9_-]",
        ));
    }
    Ok(crate::pty_parse::ReplyMarkers {
        begin: format!("{BEGIN_MARKER}:{nonce}"),
        end: format!("{END_MARKER}:{nonce}"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyParserOptions {
    pub version: String,
    pub prompt_marker: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyOutputParser {
    _options: crate::pty_parse::PtyParserOptions,
}

pub fn create_output_parser(
    options: &crate::pty_parse::PtyParserOptions,
) -> Result<crate::pty_parse::PtyOutputParser, wefton_foundation::core_error::WeftonError> {
    if !SUPPORTED_VERSIONS.contains(&options.version.as_str()) {
        let supported = parser_versions().into_iter().map(JsonValue::String);
        let details = BTreeMap::from([(
            "supported".to_string(),
            JsonValue::Array(supported.collect()),
        )]);
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unsupported PTY parser version".to_string(),
            details,
        });
    }
    if options.prompt_marker.trim().is_empty() {
        return Err(invalid_input("prompt_marker must be a non-empty string"));
    }
    Ok(crate::pty_parse::PtyOutputParser {
        _options: options.clone(),
    })
}

pub fn parser_version_text(parser: &crate::pty_parse::PtyOutputParser) -> &str {
    &parser._options.version
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPtyOutput {
    pub reply: Option<String>,
    pub complete: bool,
    pub cleaned: String,
}

pub fn parse_pty_output(
    parser: &crate::pty_parse::PtyOutputParser,
    raw_text: &str,
    nonce: &str,
) -> Result<crate::pty_parse::ParsedPtyOutput, wefton_foundation::core_error::WeftonError> {
    let markers = reply_markers(nonce)?;
    let pty = OutputSanitizeOptions {
        csi_pattern: CsiPattern::Pty,
        osc_newline: OscNewline::Stop,
    };
    let cleaned_text = sanitize_output_text(raw_text, &pty);
    let mut lines: Vec<&str> = cleaned_text.split('\n').collect();
    drop_trailing_prompt(&mut lines, &parser._options.prompt_marker);
    let cleaned = lines.join("\n");
    let begin = lines.iter().rposition(|line| line.trim() == markers.begin);
    let end = begin.and_then(|b| {
        (b + 1..lines.len())
            .rev()
            .find(|&i| lines[i].trim() == markers.end)
    });
    let reply = match (begin, end) {
        (Some(b), Some(e)) => lines[b + 1..e].join("\n").trim().to_string(),
        _ => String::new(),
    };
    let complete = !reply.is_empty() && reply != TEMPLATE_PLACEHOLDER;
    Ok(crate::pty_parse::ParsedPtyOutput {
        reply: complete.then_some(reply),
        complete,
        cleaned,
    })
}

fn drop_trailing_prompt(lines: &mut Vec<&str>, prompt_marker: &str) {
    pop_blank_lines(lines);
    let is_prompt = lines
        .last()
        .is_some_and(|last| last.starts_with(prompt_marker) || last.trim() == prompt_marker.trim());
    if is_prompt {
        lines.pop();
        pop_blank_lines(lines);
    }
}

fn pop_blank_lines(lines: &mut Vec<&str>) {
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
}

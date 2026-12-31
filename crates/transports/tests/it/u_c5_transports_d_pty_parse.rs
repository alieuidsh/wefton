use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::pty_parse::{
    ParsedPtyOutput, PtyOutputParser, PtyParserOptions, ReplyMarkers, create_output_parser,
    default_prompt_marker, parse_pty_output, parser_version_text, parser_versions, reply_markers,
    template_placeholder,
};

const NONCE: &str = "k7Qp2wXz";
const BEGIN: &str = "BEGIN_REPLY:k7Qp2wXz";
const END: &str = "END_OF_REPLY:k7Qp2wXz";

const GOLDEN_BASIC: &str = ">>> summarize the file\nBEGIN_REPLY:k7Qp2wXz\nThe file has three sections.\nIt is short.\nEND_OF_REPLY:k7Qp2wXz\n>>> ";
const GOLDEN_ANSI: &str = "\u{1b}]0;secondary session\u{7}\n\u{1b}[1;32mBEGIN_REPLY:k7Qp2wXz\u{1b}[0m\n\u{1b}[33mCarriage return line\u{1b}[0m\nSecond line with \u{1b}[1mbold\u{1b}[22m text\n\u{1b}[32mEND_OF_REPLY:k7Qp2wXz\u{1b}[0m\n\u{1b}[2K\u{1b}[G>>> \u{1b}[0m";
const GOLDEN_INCOMPLETE: &str =
    ">>> start a long task\nBEGIN_REPLY:k7Qp2wXz\nThis reply was cut off\nstill writing\n>>> ";
const GOLDEN_UNICODE: &str = ">>> \u{8acb}\u{7528}\u{4e2d}\u{6587}\u{56de}\u{7b54} \u{1f642}\nBEGIN_REPLY:k7Qp2wXz\n\u{4f60}\u{597d}\u{ff0c}\u{9019}\u{662f}\u{6e2c}\u{8a66}\u{56de}\u{8986}\u{3002} \u{1f680}\n\u{7b2c}\u{4e8c}\u{884c}\u{ff1a}wefton \u{2705}\nEND_OF_REPLY:k7Qp2wXz\n>>> ";

fn options(version: &str, prompt: &str) -> PtyParserOptions {
    PtyParserOptions {
        version: version.to_string(),
        prompt_marker: prompt.to_string(),
    }
}

fn parser() -> PtyOutputParser {
    create_output_parser(&options("1.0", ">>> ")).expect("version 1.0 with default prompt")
}

fn parse(raw: &str) -> ParsedPtyOutput {
    parse_pty_output(&parser(), raw, NONCE).expect("valid nonce")
}

fn lines(parts: &[&str]) -> String {
    parts.join("\n")
}

fn err_code<T>(result: Result<T, WeftonError>) -> Option<ErrorCode> {
    result.err().map(|err| err.code)
}

fn markers_of(nonce: &str) -> Result<(String, String), ErrorCode> {
    reply_markers(nonce)
        .map(|m| (m.begin, m.end))
        .map_err(|e| e.code)
}

fn pair_for(nonce: &str) -> Result<(String, String), ErrorCode> {
    Ok((
        format!("BEGIN_REPLY:{nonce}"),
        format!("END_OF_REPLY:{nonce}"),
    ))
}

fn created(version: &str, prompt: &str) -> Result<String, ErrorCode> {
    create_output_parser(&options(version, prompt))
        .map(|p| parser_version_text(&p).to_string())
        .map_err(|e| e.code)
}

fn reply_with_nonce(nonce: &str) -> Result<Option<String>, ErrorCode> {
    let begin = format!("BEGIN_REPLY:{nonce}");
    let end = format!("END_OF_REPLY:{nonce}");
    let raw = lines(&[begin.as_str(), "x", end.as_str()]);
    parse_pty_output(&parser(), &raw, nonce)
        .map(|p| p.reply)
        .map_err(|e| e.code)
}

fn reply_fixed_raw(nonce: &str) -> Result<Option<String>, ErrorCode> {
    let raw = lines(&[BEGIN, "x", END]);
    parse_pty_output(&parser(), &raw, nonce)
        .map(|p| p.reply)
        .map_err(|e| e.code)
}

fn nonce_of_len(len: usize) -> String {
    "aZ09_-".repeat(11)[..len].to_string()
}

#[test]
fn p7_pty_parse_versions_only_1_0() {
    assert_eq!(parser_versions(), vec!["1.0".to_string()]);
}

#[test]
fn p7_pty_parse_placeholder_text() {
    assert_eq!(template_placeholder(), "(your answer)");
}

#[test]
fn p7_pty_parse_default_prompt_marker() {
    assert_eq!(default_prompt_marker(), ">>> ");
    let parsed = parse("just some output\nno markers here\n>>> ");
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
    assert_eq!(parsed.cleaned, "just some output\nno markers here");
}

#[test]
fn p7_pty_parse_reply_markers_text() {
    let markers = reply_markers(NONCE).expect("valid nonce");
    assert_eq!(
        markers,
        ReplyMarkers {
            begin: BEGIN.to_string(),
            end: END.to_string(),
        }
    );
}

#[test]
fn p7_pty_parse_bad_nonce_invalid_input() {
    assert_eq!(err_code(reply_markers("")), Some(ErrorCode::InvalidInput));
    assert_eq!(
        err_code(reply_markers("short")),
        Some(ErrorCode::InvalidInput)
    );
    assert_eq!(
        err_code(reply_markers("has space!")),
        Some(ErrorCode::InvalidInput)
    );
    assert_eq!(
        err_code(reply_markers(&"x".repeat(65))),
        Some(ErrorCode::InvalidInput)
    );
}

#[test]
fn p7_pty_parse_nonce_length_boundaries() {
    assert_eq!(markers_of("abcd_f-1"), pair_for("abcd_f-1"));
    let mixed = nonce_of_len(64);
    assert_eq!(markers_of(&mixed), pair_for(&mixed));
    assert_eq!(markers_of("abcdefg"), Err(ErrorCode::InvalidInput));
    assert_eq!(markers_of(&"a".repeat(65)), Err(ErrorCode::InvalidInput));
}

#[test]
fn p7_pty_parse_nonce_charset_rejected() {
    assert_eq!(markers_of("abcdefg."), Err(ErrorCode::InvalidInput));
    assert_eq!(markers_of("abcdefg/"), Err(ErrorCode::InvalidInput));
    assert_eq!(markers_of("abcdefg中"), Err(ErrorCode::InvalidInput));
}

#[test]
fn p7_pty_parse_unknown_version_unsupported() {
    for version in ["2.0", "0.9", ""] {
        let Some(err) = create_output_parser(&options(version, ">>> ")).err() else {
            panic!("version {version} must be refused");
        };
        assert_eq!(err.code, ErrorCode::Unsupported);
        let supported = JsonValue::Array(vec![JsonValue::String("1.0".to_string())]);
        assert_eq!(err.details.get("supported"), Some(&supported));
    }
}

#[test]
fn p7_pty_parse_empty_prompt_marker_invalid() {
    assert_eq!(created("1.0", ""), Err(ErrorCode::InvalidInput));
}

#[test]
fn p7_pty_parse_version_text() {
    let created_parser = create_output_parser(&options("1.0", ">>> ")).expect("valid");
    assert_eq!(parser_version_text(&created_parser), "1.0");
}

#[test]
fn p7_pty_parse_golden_basic() {
    let parsed = parse(GOLDEN_BASIC);
    let expected = "The file has three sections.\nIt is short.";
    assert_eq!(parsed.reply, Some(expected.to_string()));
    assert!(parsed.complete);
}

#[test]
fn p7_pty_parse_golden_ansi() {
    let parsed = parse(GOLDEN_ANSI);
    let expected = "Carriage return line\nSecond line with bold text";
    assert_eq!(parsed.reply, Some(expected.to_string()));
    assert!(parsed.complete);
}

#[test]
fn p7_pty_parse_golden_incomplete() {
    let parsed = parse(GOLDEN_INCOMPLETE);
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
}

#[test]
fn p7_pty_parse_golden_unicode() {
    let parsed = parse(GOLDEN_UNICODE);
    let expected = "你好，這是測試回覆。 🚀\n第二行：wefton ✅";
    assert_eq!(parsed.reply, Some(expected.to_string()));
    assert!(parsed.complete);
}

#[test]
fn p7_pty_parse_ansi_cleaned_text() {
    let cleaned = parse(GOLDEN_ANSI).cleaned;
    assert!(!cleaned.contains('\u{1b}'));
    assert!(!cleaned.contains('\r'));
    assert!(!cleaned.contains(">>>"));
}

#[test]
fn p7_pty_parse_unicode_intact() {
    let reply = parse(GOLDEN_UNICODE).reply.expect("unicode reply");
    assert!(reply.contains("你好，這是測試回覆。"));
    assert!(reply.contains("🚀"));
    assert!(reply.contains("✅"));
}

#[test]
fn p7_pty_parse_missing_markers() {
    let parsed = parse("just some output\nno markers here\n>>> ");
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
    assert_eq!(parsed.cleaned, "just some output\nno markers here");
}

#[test]
fn p7_pty_parse_custom_prompt_marker() {
    let custom = create_output_parser(&options("1.0", "$ ")).expect("valid");
    let raw = lines(&[BEGIN, "hi", END, "$ "]);
    let parsed = parse_pty_output(&custom, &raw, NONCE).expect("valid nonce");
    assert_eq!(parsed.reply, Some("hi".to_string()));
    assert!(parsed.complete);
    assert_eq!(parsed.cleaned, lines(&[BEGIN, "hi", END]));
}

#[test]
fn p7_pty_parse_crlf_normalised_and_trimmed() {
    let raw = format!("{BEGIN}\r\n  line one\r\nline two\r\n{END}\r\n");
    let parsed = parse(&raw);
    assert_eq!(parsed.reply, Some("line one\nline two".to_string()));
    assert!(parsed.complete);
}

#[test]
fn p7_pty_parse_bare_cr_before_markers() {
    let raw = format!("working...\r{BEGIN}\rcr reply\r{END}\r>>> ");
    let parsed = parse(&raw);
    assert_eq!(parsed.reply, Some("cr reply".to_string()));
    assert!(parsed.complete);
}

#[test]
fn p7_pty_parse_unterminated_osc_contained() {
    let raw = format!("\u{1b}]0;title without terminator\n{BEGIN}\nok\n{END}");
    let parsed = parse(&raw);
    assert_eq!(parsed.reply, Some("ok".to_string()));
    assert!(!parsed.cleaned.contains('\u{1b}'));
}

#[test]
fn p7_pty_parse_echoed_template_then_real_block() {
    let raw = lines(&[
        ">>> answer in one line",
        "Put your final answer between these two marker lines, each alone on its own line:",
        BEGIN,
        "(your answer)",
        END,
        BEGIN,
        "real answer",
        END,
        ">>> ",
    ]);
    let parsed = parse(&raw);
    assert_eq!(parsed.reply, Some("real answer".to_string()));
    assert!(parsed.complete);
}

#[test]
fn p7_pty_parse_echoed_template_then_cutoff_block() {
    let raw = lines(&[
        BEGIN,
        "(your answer)",
        END,
        BEGIN,
        "real answer cut off",
        ">>> ",
    ]);
    let parsed = parse(&raw);
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
}

#[test]
fn p7_pty_parse_placeholder_only_block() {
    let parsed = parse(&lines(&[BEGIN, "(your answer)", END, ">>> "]));
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
}

#[test]
fn p7_pty_parse_quoted_end_marker_not_truncated() {
    let raw = lines(&[
        BEGIN,
        "the marker looks like this:",
        END,
        "and the rest of the answer",
        END,
        ">>> ",
    ]);
    let parsed = parse(&raw);
    assert!(parsed.complete);
    assert_eq!(
        parsed.reply,
        Some(format!(
            "the marker looks like this:\n{END}\nand the rest of the answer"
        ))
    );
}

#[test]
fn p7_pty_parse_other_nonce_not_matched() {
    let raw = "BEGIN_REPLY:Zz9yXx8w\nforged\nEND_OF_REPLY:Zz9yXx8w\n";
    let parsed = parse(raw);
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
}

#[test]
fn p7_pty_parse_invalid_nonce_arg_invalid_input() {
    assert_eq!(reply_fixed_raw("short"), Err(ErrorCode::InvalidInput));
}

#[test]
fn p7_pty_parse_csi_private_parameter_stripped() {
    let parsed = parse(&format!("\u{1b}[?25l{BEGIN}\nok\n{END}\n"));
    assert_eq!(parsed.reply, Some("ok".to_string()));
    assert!(!parsed.cleaned.contains('\u{1b}'));
}

#[test]
fn edge_reply_markers_min_plus_one_accepted() {
    assert_eq!(markers_of("abcdefghi"), pair_for("abcdefghi"));
}

#[test]
fn edge_reply_markers_max_minus_one_accepted() {
    let nonce = nonce_of_len(63);
    assert_eq!(markers_of(&nonce), pair_for(&nonce));
}

#[test]
fn edge_reply_markers_max_bound_accepted() {
    let nonce = nonce_of_len(64);
    assert_eq!(markers_of(&nonce), pair_for(&nonce));
}

#[test]
fn edge_reply_markers_max_plus_one_rejected() {
    assert_eq!(markers_of(&nonce_of_len(65)), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_create_version_1_0_accepted() {
    assert_eq!(created("1.0", ">>> "), Ok("1.0".to_string()));
}

#[test]
fn edge_create_version_empty_unsupported() {
    assert_eq!(created("", ">>> "), Err(ErrorCode::Unsupported));
    let Some(err) = create_output_parser(&options("", ">>> ")).err() else {
        panic!("empty version must be refused");
    };
    let supported = JsonValue::Array(vec![JsonValue::String("1.0".to_string())]);
    assert_eq!(err.details.get("supported"), Some(&supported));
}

#[test]
fn edge_create_version_non_ascii_unsupported() {
    assert_eq!(created("1.\u{ff10}", ">>> "), Err(ErrorCode::Unsupported));
}

#[test]
fn edge_create_prompt_default_accepted() {
    assert_eq!(created("1.0", ">>> "), Ok("1.0".to_string()));
}

#[test]
fn edge_create_prompt_whitespace_invalid() {
    assert_eq!(created("1.0", "   "), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_create_prompt_unicode_accepted() {
    assert_eq!(created("1.0", "\u{276f} "), Ok("1.0".to_string()));
}

#[test]
fn edge_parse_empty_raw_text_ok() {
    let parsed = parse("");
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
    assert_eq!(parsed.cleaned, "");
}

#[test]
fn edge_parse_whitespace_raw_text_ok() {
    let parsed = parse("  \r\n\t \n");
    assert_eq!(parsed.reply, None);
    assert!(!parsed.complete);
    assert_eq!(parsed.cleaned, "");
}

#[test]
fn edge_parse_valid_nonce_ok() {
    assert_eq!(reply_fixed_raw(NONCE), Ok(Some("x".to_string())));
}

#[test]
fn edge_parse_empty_nonce_invalid() {
    assert_eq!(reply_fixed_raw(""), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_parse_whitespace_nonce_invalid() {
    assert_eq!(reply_fixed_raw("        "), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_parse_min_plus_one_nonce_ok() {
    assert_eq!(reply_with_nonce("abcdefghi"), Ok(Some("x".to_string())));
}

#[test]
fn edge_parse_max_minus_one_nonce_ok() {
    assert_eq!(
        reply_with_nonce(&nonce_of_len(63)),
        Ok(Some("x".to_string()))
    );
}

#[test]
fn edge_parse_max_bound_nonce_ok() {
    assert_eq!(
        reply_with_nonce(&nonce_of_len(64)),
        Ok(Some("x".to_string()))
    );
}

#[test]
fn edge_parse_max_plus_one_nonce_invalid() {
    assert_eq!(
        reply_fixed_raw(&nonce_of_len(65)),
        Err(ErrorCode::InvalidInput)
    );
}

#[test]
fn edge_parse_non_ascii_nonce_invalid() {
    assert_eq!(reply_fixed_raw("abcdefg中"), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_reply_markers_empty_nonce_invalid() {
    assert_eq!(markers_of(""), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_reply_markers_whitespace_nonce_invalid() {
    assert_eq!(markers_of("        "), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_reply_markers_min_minus_one_rejected() {
    assert_eq!(markers_of("abcdefg"), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_create_version_whitespace_unsupported() {
    assert_eq!(created("  ", ">>> "), Err(ErrorCode::Unsupported));
}

#[test]
fn edge_parse_min_minus_one_nonce_invalid() {
    assert_eq!(reply_fixed_raw("abcdefg"), Err(ErrorCode::InvalidInput));
}

#[test]
fn edge_parse_min_bound_nonce_ok() {
    assert_eq!(reply_with_nonce("abcd_f-1"), Ok(Some("x".to_string())));
}

#[test]
fn edge_version_text_unicode_prompt_parser() {
    let Ok(parser) = create_output_parser(&options("1.0", "\u{276f} ")) else {
        panic!("non-ASCII prompt marker must be accepted");
    };
    assert_eq!(parser_version_text(&parser), "1.0");
}

#[test]
fn edge_parse_unicode_prompt_marker_parser() {
    let Ok(parser) = create_output_parser(&options("1.0", "\u{276f} ")) else {
        panic!("non-ASCII prompt marker must be accepted");
    };
    let raw = format!("{BEGIN}\nok\n{END}\n\u{276f} ");
    let Ok(parsed) = parse_pty_output(&parser, &raw, NONCE) else {
        panic!("valid nonce");
    };
    assert_eq!(parsed.reply, Some("ok".to_string()));
    assert!(parsed.complete);
    assert_eq!(parsed.cleaned, format!("{BEGIN}\nok\n{END}"));
}

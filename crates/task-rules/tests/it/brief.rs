use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_task_rules::brief_cap::{MAX_BRIEF_BYTES, parse_brief, validate_brief_text};
use wefton_task_rules::brief_hash::parse_brief_bytes;

fn refusal(error: WeftonError, reason: &str, field: &str) {
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.details["reason"], JsonValue::String(reason.into()));
    assert_eq!(error.details["field"], JsonValue::String(field.into()));
    let (en, zh) = error.message.split_once(" / ").unwrap();
    assert!(en.contains("brief") && zh.contains("簡報"));
    assert_eq!(error.message.lines().count(), 1);
}

#[test]
fn complete_brief_requires_nonempty_fields() {
    validate_brief_text("plain text").unwrap();
    for (text, field) in [
        ("plain text", "goal"),
        ("goal: \t\nacceptance: ok\nconstraints: safe", "goal"),
        ("goal: x\nconstraints: safe", "acceptance"),
        ("goal: x\nchecks: ; \nlimits: safe", "acceptance"),
        ("goal: x\nchecks: ok", "constraints"),
        (
            "goal: x\nacceptance: ok\nconstraints: ;\nreport: done",
            "constraints",
        ),
    ] {
        let error = parse_brief_bytes(text.as_bytes()).unwrap_err();
        assert!(error.message.contains(field));
        refusal(error, &format!("brief_missing_{field}"), field);
    }
}

#[test]
fn acceptance_items_follow_headers_and_continuations() {
    for acceptance in ["Acceptance", "checks"] {
        for constraints in ["constraints", "LIMITS"] {
            let text = format!(
                " Goal :\n修復\n{acceptance}: a,b; ; c\n  d: e\ntier: 2\n{constraints}: safe"
            );
            assert_eq!(parse_brief(&text).unwrap(), ["a,b", "c", "d: e"]);
            validate_brief_text(&text).unwrap();
        }
    }
}

#[test]
fn aliases_share_caps_and_conflict_rules() {
    let text = "goal: x\nacceptance: a;b;c;d\nchecks: e\nlimits: 1;2\nconstraints: 3;4;5";
    assert_eq!(parse_brief(text).unwrap(), ["a", "b", "c", "d", "e"]);
    for (extra, reason) in [
        ("checks: f", "brief_bad_checks"),
        ("limits: 6", "brief_too_many_limits"),
        ("entries: 1;2;3;4;5;6;7;8;9;10;11", "brief_too_many_entries"),
        ("report: override L1", "brief_conflict_l1"),
    ] {
        let error = parse_brief(&format!("{text}\n{extra}")).unwrap_err();
        assert_eq!(error.details["reason"], JsonValue::String(reason.into()));
    }
}

#[test]
fn brief_cap_counts_bytes_across_all_lines() {
    let body = "goal: 文\nacceptance: ok\nconstraints: safe";
    let text = format!("{}{body}", "\n".repeat(MAX_BRIEF_BYTES - body.len()));
    assert_eq!(parse_brief(&text).unwrap(), ["ok"]);
    let mut oversized = text.as_bytes().to_vec();
    oversized.push(0xff);
    refusal(
        parse_brief_bytes(&oversized).unwrap_err(),
        "brief_too_large",
        "size",
    );
    refusal(
        parse_brief(&(text + " ")).unwrap_err(),
        "brief_too_large",
        "size",
    );
}

#[test]
fn brief_bytes_survive_crlf_nfd_cjk_no_final_newline() {
    let original = "  goal: cafe\u{301} 中文\r\nacceptance: 測試; ok \r\nconstraints: a\\b  ";
    for (text, expected) in [
        (
            original.to_owned(),
            "2bd92ae3a56413b8f4d95f0039e1b81a77fc8ee80f6706442ada17fdb527d089",
        ),
        (
            format!("{original}\n"),
            "03809be3cd5091cac976ad3464b219368f3ad0463058b07718bcdcf34dc8772e",
        ),
    ] {
        let brief = parse_brief_bytes(text.as_bytes()).unwrap();
        assert_eq!(brief.text.as_bytes(), text.as_bytes());
        assert_eq!(brief.sha256, expected);
        assert_eq!(brief.acceptance, ["測試", "ok"]);
    }
}

#[test]
fn brief_bom_refused_named() {
    let text = "\u{feff}goal: x\nchecks: ok\nlimits: safe";
    refusal(
        parse_brief_bytes(text.as_bytes()).unwrap_err(),
        "brief_has_bom",
        "brief",
    );
}

#[test]
fn invalid_utf8_names_first_bad_byte() {
    let prefix = "goal: 甲\nchecks: ok\nlimits: ";
    for invalid in [b"\xff".as_slice(), b"\xe4\xb8"] {
        let bytes = [prefix.as_bytes(), invalid].concat();
        let error = parse_brief_bytes(&bytes).unwrap_err();
        assert_eq!(
            error.details["byte"],
            JsonValue::Number(JsonNumber::Unsigned(prefix.len() as u64))
        );
        assert!(error.message.contains(&format!("byte {}", prefix.len())));
        assert!(
            error
                .message
                .contains(&format!("第 {} 位元組", prefix.len()))
        );
        refusal(error, "brief_not_utf8", "brief");
    }
}

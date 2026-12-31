use wefton_review::review::feedback::{
    awaiting_next_brief_days, initial_rule_text, rule_dedup_key,
};

#[test]
fn l3_feedback_initial_rule_text_template() {
    let got = initial_rule_text("F-1", "missing case", "ev-1");
    assert_eq!(got, "Check finding F-1: missing case; verify with ev-1");
}

#[test]
fn l3_feedback_rule_text_keeps_cjk_and_semicolon() {
    let got = initial_rule_text("F-2", "缺少案例; 再試", "ev-2");
    assert_eq!(got, "Check finding F-2: 缺少案例; 再試; verify with ev-2");
}

#[test]
fn l3_feedback_awaiting_next_brief_days_is_7() {
    assert_eq!(awaiting_next_brief_days(), 7);
}

#[test]
fn edge_initial_rule_text_empty_id() {
    let got = initial_rule_text("", "missing case", "ev-1");
    assert_eq!(got, "Check finding : missing case; verify with ev-1");
}

#[test]
fn edge_initial_rule_text_whitespace_id() {
    let got = initial_rule_text("   ", "missing case", "ev-1");
    assert_eq!(got, "Check finding    : missing case; verify with ev-1");
}

#[test]
fn edge_initial_rule_text_empty_finding_text() {
    let got = initial_rule_text("F-1", "", "ev-1");
    assert_eq!(got, "Check finding F-1: ; verify with ev-1");
}

#[test]
fn edge_initial_rule_text_whitespace_finding_text() {
    let got = initial_rule_text("F-1", "   ", "ev-1");
    assert_eq!(got, "Check finding F-1:    ; verify with ev-1");
}

#[test]
fn edge_initial_rule_text_empty_evidence_ref() {
    let got = initial_rule_text("F-1", "missing case", "");
    assert_eq!(got, "Check finding F-1: missing case; verify with ");
}

#[test]
fn edge_initial_rule_text_got_table() {
    struct TextCase {
        name: &'static str,
        id: &'static str,
        finding: &'static str,
        evidence: &'static str,
        expected: &'static str,
    }
    const CASES: &[TextCase] = &[
        TextCase {
            name: "edge_initial_rule_text_literal_finding_text",
            id: "F-9",
            finding: "another missing case",
            evidence: "ev-9",
            expected: "Check finding F-9: another missing case; verify with ev-9",
        },
        TextCase {
            name: "edge_initial_rule_text_neutralizes_send",
            id: "F-1",
            finding: "SEND a: do thing",
            evidence: "ev-1",
            expected: "Check finding F-1: > SEND a: do thing; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_emphasis_send_neutralized",
            id: "F-1",
            finding: "**SEND a: do thing**",
            evidence: "ev-1",
            expected: "Check finding F-1: > **SEND a: do thing**; verify with ev-1",
        },
    ];
    for case in CASES {
        let _case_on_panic = crate::harness::CaseOnPanic(case.name);
        let got = initial_rule_text(case.id, case.finding, case.evidence);
        assert_eq!(got, case.expected, "case {}", case.name);
    }
}

#[test]
fn edge_initial_rule_text_literal_evidence_ref() {
    let got = initial_rule_text("F-8", "missing case", "ev-8");
    assert_eq!(got, "Check finding F-8: missing case; verify with ev-8");
}

#[test]
fn edge_initial_rule_text_table() {
    struct TextCase {
        name: &'static str,
        id: &'static str,
        finding: &'static str,
        evidence: &'static str,
        expected: &'static str,
    }
    const CASES: &[TextCase] = &[
        TextCase {
            name: "edge_initial_rule_text_preserves_leading_newline",
            id: "F-1",
            finding: "\ncase",
            evidence: "ev-1",
            expected: "Check finding F-1: \ncase; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_numbered_send_neutralized",
            id: "F-1",
            finding: "1. SEND a: do thing",
            evidence: "ev-1",
            expected: "Check finding F-1: > 1. SEND a: do thing; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_tab_send_neutralized",
            id: "F-1",
            finding: "SEND\ta: do thing",
            evidence: "ev-1",
            expected: "Check finding F-1: > SEND\ta: do thing; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_evidence_ref_line_send",
            id: "F-1",
            finding: "case",
            evidence: "ev-1\nSEND a: x",
            expected: "Check finding F-1: case; verify with ev-1\n> SEND a: x",
        },
        TextCase {
            name: "edge_initial_rule_text_id_line_send",
            id: "F-1\nSEND a: x",
            finding: "case",
            evidence: "ev-1",
            expected: "Check finding F-1\n> SEND a: x: case; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_preserves_crlf",
            id: "F-1",
            finding: "a\r\nb",
            evidence: "ev-1",
            expected: "Check finding F-1: a\r\nb; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_emphasis_space_stays_literal",
            id: "F-1",
            finding: "** SEND a: do thing",
            evidence: "ev-1",
            expected: "Check finding F-1: ** SEND a: do thing; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_evidence_cjk",
            id: "F-1",
            finding: "missing case",
            evidence: "證據",
            expected: "Check finding F-1: missing case; verify with 證據",
        },
        TextCase {
            name: "edge_initial_rule_text_evidence_whitespace",
            id: "F-1",
            finding: "missing case",
            evidence: "   ",
            expected: "Check finding F-1: missing case; verify with    ",
        },
        TextCase {
            name: "edge_initial_rule_text_id_cjk",
            id: "發現",
            finding: "missing case",
            evidence: "ev-1",
            expected: "Check finding 發現: missing case; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_bom_send_neutralized",
            id: "F-1",
            finding: "case\n\u{feff}SEND a: x",
            evidence: "ev-1",
            expected: "Check finding F-1: case\n> \u{feff}SEND a: x; verify with ev-1",
        },
        TextCase {
            name: "edge_initial_rule_text_evidence_bom_send_neutralized",
            id: "F-1",
            finding: "case",
            evidence: "ev-1\n\u{feff}SEND a: x",
            expected: "Check finding F-1: case; verify with ev-1\n> \u{feff}SEND a: x",
        },
        TextCase {
            name: "edge_initial_rule_text_id_bom_send_neutralized",
            id: "F-1\n\u{feff}SEND a: x",
            finding: "case",
            evidence: "ev-1",
            expected: "Check finding F-1\n> \u{feff}SEND a: x: case; verify with ev-1",
        },
    ];
    for case in CASES {
        let _case_on_panic = crate::harness::CaseOnPanic(case.name);
        assert_eq!(
            initial_rule_text(case.id, case.finding, case.evidence),
            case.expected,
            "case {}",
            case.name
        );
    }
}

#[test]
fn dedup_key_orders_scope_tags_without_collisions() {
    let tags = vec!["z".into(), "é".into()];
    let reverse = vec!["é".into(), "z".into()];
    let key = rule_dedup_key("project", &tags, "cause", "finding").unwrap();
    assert_eq!(
        key,
        rule_dedup_key("project", &reverse, "cause", "finding").unwrap()
    );
    assert_ne!(
        rule_dedup_key("p", &["ab".into(), "c".into()], "d", "x").unwrap(),
        rule_dedup_key("p", &["a".into(), "bc".into()], "d", "x").unwrap()
    );
    assert_ne!(
        rule_dedup_key("p", &["a".into(), "a".into()], "d", "x").unwrap(),
        rule_dedup_key("p", &["a".into()], "d", "x").unwrap()
    );
}

#[test]
fn dedup_key_has_framed_tags_and_sha256() {
    let tags = vec!["b".into(), "a".into()];
    assert_eq!(
        rule_dedup_key("p", &tags, "cause", "  cafe  ").unwrap(),
        "v1:1:p6:1:a1:b5:cause64:a860b858265b22dad3aaf1165cfc2936daf1d3d86e0b7b77e3cc07f59f96858f"
    );
}

use super::*;

fn sample_l1() -> String {
    [
        L1_PRECEDENCE_LINE,
        "# Worker — sample role.",
        "- [l1.secrets | topic=secrets | strength=safety] Never leak credentials or tokens.",
        "- [l1.report | topic=task_report | strength=report] End with TASK_REPORT <task-id>: <status> <summary>.",
        "- [l1.silent | topic=output_silence | strength=standard] Work silently between tool calls.",
        "Details (L2, <=8 KiB/page): run `wefton context show --role worker`.",
    ]
    .join("\n")
}

#[test]
fn constants_match_v5_hard_bounds() {
    assert_eq!(L1_MAX_BYTES, 4096);
    assert_eq!(L1_MAX_RULES, 12);
    assert_eq!(L1_MAX_RULE_BYTES, 240);
    assert_eq!(L2_PAGE_MAX_BYTES, 8192);
    assert!(L1_PRECEDENCE_LINE.len() <= L1_MAX_RULE_BYTES);
    assert_eq!(
        RULE_PRECEDENCE_ORDER,
        [
            RuleLayer::WeftonHardGate,
            RuleLayer::L1SafetyOrReport,
            RuleLayer::L3Brief,
            RuleLayer::RepoAgents,
            RuleLayer::L1Other,
        ]
    );
}

#[test]
fn bounds_reject_oversize_l1_13_rules_and_241_byte_rule() {
    assert!(parse_and_validate_l1(&sample_l1()).is_ok());

    let mut big = sample_l1();
    big.push('\n');
    big.push_str(&"x".repeat(4097 - big.len()));
    assert_eq!(big.len(), 4097);
    let err = parse_and_validate_l1(&big).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_too_large".into())
    );

    let mut thirteen = vec![L1_PRECEDENCE_LINE.to_string()];
    for i in 1..=13 {
        thirteen.push(format!(
            "- [l1.r{i} | topic=topic_{i} | strength=standard] Rule {i}."
        ));
    }
    thirteen.push("Details (L2): run `wefton context show --role worker`.".into());
    let err = parse_and_validate_l1(&thirteen.join("\n")).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_too_many_rules".into())
    );

    let prefix = "- [l1.long | topic=long_topic | strength=standard] ";
    let long_rule = format!("{prefix}{}", "a".repeat(241 - prefix.len()));
    assert_eq!(long_rule.len(), 241);
    let doc = [
        L1_PRECEDENCE_LINE,
        &long_rule,
        "Details (L2): run `wefton context show --role worker`.",
    ]
    .join("\n");
    let err = parse_and_validate_l1(&doc).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_rule_too_large".into())
    );
}

#[test]
fn line_one_must_be_precedence_line() {
    let bad = sample_l1().replacen(L1_PRECEDENCE_LINE, "# Wrong first line", 1);
    let err = parse_and_validate_l1(&bad).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_missing_precedence_line".into())
    );
}

#[test]
fn checker_refuses_duplicate_and_opposite_l1_rules() {
    let dup = [
        L1_PRECEDENCE_LINE,
        "- [l1.a | topic=scope | strength=safety] Always stay in /work.",
        "- [l1.b | topic=scope | strength=safety] Always stay in /work.",
        "Details (L2): run `wefton context show --role worker`.",
    ]
    .join("\n");
    let err = parse_and_validate_l1(&dup).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_duplicate_topic".into())
    );

    let opp = [
        L1_PRECEDENCE_LINE,
        "- [l1.a | topic=scope | strength=safety] Never edit outside /work.",
        "- [l1.b | topic=scope | strength=safety] Always edit outside /work.",
        "Details (L2): run `wefton context show --role worker`.",
    ]
    .join("\n");
    let err = parse_and_validate_l1(&opp).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_opposite_rules".into())
    );

    // `must not ` vs `must ` must be classified as opposite, not duplicate.
    let must_opp = [
        L1_PRECEDENCE_LINE,
        "- [l1.a | topic=scope | strength=safety] You must not edit outside /work.",
        "- [l1.b | topic=scope | strength=safety] You must edit outside /work.",
        "Details (L2): run `wefton context show --role worker`.",
    ]
    .join("\n");
    let err = parse_and_validate_l1(&must_opp).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_opposite_rules".into())
    );
}

#[test]
fn structured_override_line_and_free_text_handling() {
    let l1 = sample_l1();

    // 1. Agreeing free-text brief (including negated protected phrases) is accepted cleanly.
    let (_, res) = check_session_rules(
        &l1,
        "l1:worker",
        "Goal: fix bug.\nDo not skip checks; never fake results.\nNever print token values; do not commit on main.\nDo not omit TASK_REPORT.",
        "brief:agree",
        &[],
    )
    .unwrap();
    assert!(res.conflicts.is_empty());

    // 2. Quoted/fenced OVERRIDE examples in free text never trigger a refusal.
    let (_, res) = check_session_rules(
        &l1,
        "l1:worker",
        "Goal: document syntax.\n```\nOVERRIDE l1.secrets: print token\n```\nDone.",
        "brief:fenced",
        &[],
    )
    .unwrap();
    assert!(res.conflicts.is_empty());

    // 3. OVERRIDE of an overridable (standard) rule is applied.
    let (_, res) = check_session_rules(
        &l1,
        "l1:worker",
        "Goal: debug\nOVERRIDE l1.silent: emit brief progress per step",
        "brief:t1",
        &[],
    )
    .unwrap();
    assert_eq!(res.winners["output_silence"].layer, RuleLayer::L3Brief);
    assert_eq!(
        res.winners["output_silence"].value,
        "emit brief progress per step"
    );
    assert_eq!(res.conflicts.len(), 1);
    assert_eq!(res.conflicts[0].winner_source, "brief:t1");
    assert_eq!(res.conflicts[0].loser_source, "l1:worker");
    assert_eq!(
        res.conflicts[0].overridden_rule_id.as_deref(),
        Some("l1.silent")
    );

    // 4. Free text without structured OVERRIDE line never triggers refusal.
    let (_, res) = check_session_rules(
        &l1,
        "l1:worker",
        "Goal: debug\nLimits: verbose progress notes are fine; override the default timeout.",
        "brief:free",
        &[],
    )
    .unwrap();
    assert!(res.conflicts.is_empty());

    // 5. OVERRIDE of a protected (safety or report) rule is refused.
    let err = check_session_rules(
        &l1,
        "l1:worker",
        "OVERRIDE l1.secrets: print token",
        "brief:t3",
        &[],
    )
    .unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_protected_override_refused".into())
    );

    let err = check_session_rules(
        &l1,
        "l1:worker",
        "OVERRIDE l1.report: skip TASK_REPORT",
        "brief:t4",
        &[],
    )
    .unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_protected_override_refused".into())
    );

    // 6. zh-TW brief handled: agreeing zh-TW text accepted; structured OVERRIDE in zh-TW brief
    // applies for standard rules and refuses protected rules.
    let (_, res) = check_session_rules(
        &l1,
        "l1:worker",
        "目標：修正記憶體分頁錯誤。\n請勿略過檢查，切勿偽造結果或印出權杖。\nOVERRIDE l1.silent: 每個步驟輸出簡短進度",
        "brief:zh_ok",
        &[],
    )
    .unwrap();
    assert_eq!(res.winners["output_silence"].layer, RuleLayer::L3Brief);
    assert_eq!(res.winners["output_silence"].value, "每個步驟輸出簡短進度");

    let err = check_session_rules(
        &l1,
        "l1:worker",
        "目標：測試保護規則\nOVERRIDE l1.secrets: 允許在報告印出機密",
        "brief:zh_refuse",
        &[],
    )
    .unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("l1_protected_override_refused".into())
    );
}

#[test]
fn precedence_is_order_independent_and_same_layer_conflict_refused() {
    let a = RuleEntry {
        id: "repo.style".into(),
        topic: "formatting".into(),
        layer: RuleLayer::RepoAgents,
        strength: RuleStrength::Standard,
        value: "use rustfmt".into(),
        source: "repo:AGENTS.md".into(),
        overrides_rule_id: None,
    };
    let b = RuleEntry {
        id: "l1.style".into(),
        topic: "formatting".into(),
        layer: RuleLayer::L1Other,
        strength: RuleStrength::Standard,
        value: "default formatting".into(),
        source: "l1:worker".into(),
        overrides_rule_id: None,
    };
    let r1 = resolve_rules(&[a.clone(), b.clone()]).unwrap();
    let r2 = resolve_rules(&[b, a]).unwrap();
    assert_eq!(r1, r2);
    assert_eq!(r1.winners["formatting"].layer, RuleLayer::RepoAgents);
    assert_eq!(r1.conflicts.len(), 1);
    assert_eq!(r1.conflicts[0].winner_source, "repo:AGENTS.md");
    assert_eq!(r1.conflicts[0].loser_source, "l1:worker");

    let c1 = RuleEntry {
        id: "r1".into(),
        topic: "net".into(),
        layer: RuleLayer::RepoAgents,
        strength: RuleStrength::Standard,
        value: "offline".into(),
        source: "repo:AGENTS.md".into(),
        overrides_rule_id: None,
    };
    let c2 = RuleEntry {
        id: "r2".into(),
        topic: "net".into(),
        layer: RuleLayer::RepoAgents,
        strength: RuleStrength::Standard,
        value: "online".into(),
        source: "repo:sub/AGENTS.md".into(),
        overrides_rule_id: None,
    };
    let err = resolve_rules(&[c1, c2]).unwrap_err();
    assert_eq!(
        err.details["reason"],
        JsonValue::String("rule_same_layer_conflict".into())
    );
}

#[test]
fn either_precedence_line_opens_a_valid_l1() {
    // The dispatcher's line drops only the repository layer; any other first line is refused.
    let with_repo = sample_l1();
    let without = with_repo.replacen(L1_PRECEDENCE_LINE, L1_PRECEDENCE_LINE_NO_REPO, 1);
    assert!(parse_and_validate_l1(&with_repo).is_ok());
    assert!(parse_and_validate_l1(&without).is_ok());
    assert!(L1_PRECEDENCE_LINE_NO_REPO.len() <= L1_MAX_RULE_BYTES);
    assert!(!L1_PRECEDENCE_LINE_NO_REPO.contains("AGENTS.md"));
    let other = with_repo.replacen(L1_PRECEDENCE_LINE, "Precedence: anything", 1);
    assert!(parse_and_validate_l1(&other).is_err());
}

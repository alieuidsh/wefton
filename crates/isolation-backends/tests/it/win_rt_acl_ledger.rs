use wefton_contracts::win_acl_records::{AclRowKind, AclTarget, InstallPrefix, RowOwner};
use wefton_isolation_backends::win_rt_acl::{
    InstallRecord, LedgerRow, REASONS, RowState, encode_header, encode_intent, encode_mark,
    parse_ledger, reason_text,
};

fn prefix() -> InstallPrefix {
    InstallPrefix::new([7, 8, 9]).expect("prefix")
}

fn row(seq: u64, target: AclTarget, kind: AclRowKind) -> LedgerRow {
    let sid = matches!(kind, AclRowKind::Allow | AclRowKind::Deny).then(|| prefix().sid_text(1000));
    LedgerRow {
        seq,
        target,
        volume: 0xabc,
        file_id: 0x1234_5678_9abc_def0_1122_3344_5566_7788,
        kind,
        sid,
        mask: 0x0010_00a1,
        inherit: 0,
        owner: RowOwner::Agent("worker-1".into()),
        prior: (kind == AclRowKind::Label).then(|| "none".to_string()),
    }
}

#[test]
fn ledger_round_trip_and_states() {
    let a = row(
        1,
        AclTarget::File("C:\\d\\spaces".into()),
        AclRowKind::Allow,
    );
    let b = row(
        2,
        AclTarget::RegistryKey("Environment".into()),
        AclRowKind::Deny,
    );
    let c = row(
        3,
        AclTarget::File("C:\\d\\spaces\\w".into()),
        AclRowKind::Label,
    );
    let text = [
        encode_header(&prefix()),
        encode_intent(&a),
        encode_mark(1, RowState::Done),
        encode_intent(&b),
        encode_intent(&c),
        encode_mark(3, RowState::Done),
        encode_mark(3, RowState::Removed),
    ]
    .concat();
    assert!(encode_intent(&b).contains("\"kind\":\"deny-regkey\""));
    let view = parse_ledger(text.as_bytes()).expect("parse");
    assert_eq!(view.prefix, prefix());
    assert!(!view.torn);
    assert_eq!(view.valid_len, text.len() as u64);
    assert_eq!(
        view.rows,
        vec![
            (a, RowState::Done),
            (b, RowState::Intent),
            (c, RowState::Removed)
        ]
    );
    assert_eq!(view.next_seq(), 4);
    assert_eq!(view.live().count(), 2);
}

#[test]
fn ledger_torn_tail_is_reported_not_parsed() {
    let a = row(1, AclTarget::File("C:\\d".into()), AclRowKind::Allow);
    let whole = [encode_header(&prefix()), encode_intent(&a)].concat();
    let torn = format!("{whole}{{\"op\":\"done\",\"se");
    let view = parse_ledger(torn.as_bytes()).expect("torn tail tolerated");
    assert!(view.torn);
    assert_eq!(view.valid_len, whole.len() as u64);
    assert_eq!(view.rows[0].1, RowState::Intent);
}

#[test]
fn ledger_fails_closed_on_damage() {
    let a = row(1, AclTarget::File("C:\\d".into()), AclRowKind::Allow);
    let header = encode_header(&prefix());
    let reason = |bytes: String| {
        parse_ledger(bytes.as_bytes())
            .err()
            .and_then(|e| match e.details.get("reason") {
                Some(wefton_foundation::core_error::JsonValue::String(s)) => Some(s.clone()),
                _ => None,
            })
    };
    let corrupt = Some("acl_ledger_corrupt".to_string());
    assert_eq!(reason(format!("{header}not json\n")), corrupt);
    assert_eq!(
        reason(format!("{header}{}", encode_mark(5, RowState::Done))),
        corrupt
    );
    assert_eq!(
        reason(format!(
            "{header}{}{}",
            encode_intent(&a),
            encode_intent(&a)
        )),
        corrupt
    );
    assert_eq!(
        reason(format!(
            "{header}{}{}{}",
            encode_intent(&a),
            encode_mark(1, RowState::Removed),
            encode_mark(1, RowState::Done)
        )),
        corrupt
    );
    let other = InstallPrefix::new([1, 2, 3]).expect("other");
    let foreign = row(1, AclTarget::File("C:\\d".into()), AclRowKind::Allow);
    let mut foreign_line = encode_intent(&foreign);
    foreign_line = foreign_line.replace(&prefix().text(), &other.text());
    assert_eq!(reason(format!("{header}{foreign_line}")), corrupt);
    assert_eq!(reason(String::new()), corrupt);
}

#[test]
fn install_record_allocates_stable_never_reused_rids() {
    let mut record = InstallRecord::new(prefix());
    assert_eq!(record.agent_rid("a").expect("a"), 100_000);
    assert_eq!(record.agent_rid("b").expect("b"), 100_001);
    assert_eq!(record.agent_rid("a").expect("a again"), 100_000);
    record.agents.remove("a");
    assert_eq!(record.agent_rid("a").expect("a new"), 100_002);
    assert_eq!(record.login_rid("codex").expect("codex"), 2000);
    let parsed = InstallRecord::parse(record.encode().as_bytes()).expect("parse");
    assert_eq!(parsed, record);
    assert!(InstallRecord::parse(b"{\"format\":\"x\"}").is_err());
}

#[test]
fn every_ledger_reason_has_english_and_chinese_text() {
    for reason in REASONS {
        let (en, zh) = reason_text(reason);
        assert!(en.is_ascii() && !en.is_empty(), "{reason}");
        assert!(
            zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{reason}"
        );
        assert_ne!(en, reason_text("not-a-reason").0, "{reason}");
    }
}

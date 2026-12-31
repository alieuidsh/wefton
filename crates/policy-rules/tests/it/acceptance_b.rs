use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_policy_rules::approval_rules::{
    ApprovalGateRequest, ApprovalOutcome, ApprovalRecord, ApprovalStatus, SessionGrant,
    evaluate_approval_gate, evaluate_session_grant, normalize_action, normalize_outcome,
    usable_approvals,
};

const DAY: Duration = Duration::from_millis(86_400_000);

type Gate = Result<ApprovalRecord, WeftonError>;

fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_792_195_200)
}

fn before_epoch() -> SystemTime {
    match UNIX_EPOCH.checked_sub(Duration::from_secs(1)) {
        Some(t) => t,
        None => panic!("this platform cannot hold a time before 1970"),
    }
}

fn rec(id: &str) -> ApprovalRecord {
    ApprovalRecord {
        id: id.to_string(),
        project_id: "proj_1".to_string(),
        requested_by: "agent:w".to_string(),
        action: "file_delete".to_string(),
        scope: Some("build/out".to_string()),
        rationale: String::new(),
        requires_human: true,
        decision: ApprovalStatus::Approved,
        decided_by: Some("human:ops".to_string()),
        decided_at: Some(t0()),
        created_at: t0(),
        expires_at: t0() + DAY,
        consumed_at: None,
        revoked_by: None,
        revoked_at: None,
    }
}

fn req() -> ApprovalGateRequest {
    ApprovalGateRequest {
        project_id: "proj_1".to_string(),
        action: "file_delete".to_string(),
        scope: Some("build/out".to_string()),
        actor: "human:tester".to_string(),
        session_id: None,
        session_generation: None,
        now: t0(),
    }
}

fn sreq() -> ApprovalGateRequest {
    let mut q = req();
    q.session_id = Some("s1".to_string());
    q.session_generation = Some(1);
    q
}

fn sg() -> SessionGrant {
    SessionGrant {
        approval_id: "a1".to_string(),
        status: ApprovalStatus::Approved,
        outcome: ApprovalOutcome::AllowSession,
        project_id: "proj_1".to_string(),
        action: "file_delete".to_string(),
        scope: Some("build/out".to_string()),
        session_id: "s1".to_string(),
        session_generation: 1,
    }
}

fn with<T>(mut value: T, edit: impl FnOnce(&mut T)) -> T {
    edit(&mut value);
    value
}

fn gate(records: &[ApprovalRecord], q: &ApprovalGateRequest) -> Gate {
    evaluate_approval_gate(records, q, None, None)
}

fn id_of(r: Gate) -> String {
    match r {
        Ok(record) => record.id,
        Err(e) => panic!("expected a record, got {e:?}"),
    }
}

fn ids(records: Vec<ApprovalRecord>) -> Vec<String> {
    records.into_iter().map(|r| r.id).collect()
}

fn outcome_name(o: ApprovalOutcome) -> &'static str {
    match o {
        ApprovalOutcome::AllowOnce => "allow-once",
        ApprovalOutcome::AllowSession => "allow-session",
        ApprovalOutcome::Deny => "deny",
        ApprovalOutcome::DenySession => "deny-session",
    }
}

type RecEdit = fn(&mut ApprovalRecord);
type ReqEdit = fn(&mut ApprovalGateRequest);
type GrantEdit = fn(&mut SessionGrant);
type Want = Result<&'static str, ErrorCode>;
const REFUSED: Want = Err(ErrorCode::ApprovalRequired);
const INVALID: Want = Err(ErrorCode::InvalidInput);
const A1: Want = Ok("a1");

fn res(r: Gate) -> Result<String, ErrorCode> {
    r.map(|x| x.id).map_err(|e| e.code)
}
#[test]
fn edge_gate_record_cases() {
    let cases: [(RecEdit, Want); 4] = [
        (|r| r.id = String::new(), Ok("")),
        (|r| r.action = " file_delete ".to_string(), REFUSED),
        (|r| r.expires_at = UNIX_EPOCH, REFUSED),
        (|r| r.expires_at = before_epoch(), REFUSED),
    ];
    for (i, (edit, w)) in cases.into_iter().enumerate() {
        let got = res(gate(&[with(rec("a1"), edit)], &req()));
        assert_eq!(got, w.map(str::to_string), "case {i}");
    }
    let first = with(rec("a1"), |r| r.rationale = "first".to_string());
    match gate(&[first, rec("a1")], &req()) {
        Ok(r) => assert_eq!(r.rationale, "first"),
        Err(e) => panic!("expected the first duplicate, got {e:?}"),
    }
}
#[test]
fn edge_gate_undecided_record_usable() {
    let r = with(rec("a1"), |r| r.decided_by = None);
    assert_eq!(id_of(gate(&[r], &req())), "a1");
}
#[test]
fn edge_gate_revocation_fields_unread() {
    let r = with(rec("a1"), |r| {
        r.revoked_by = Some("human:ops".into());
        r.revoked_at = Some(t0());
    });
    assert_eq!(id_of(gate(&[r], &req())), "a1");
}
#[test]
fn edge_gate_record_expiry_bound() {
    let cases: [(RecEdit, Want); 3] = [
        (|r| r.expires_at = t0() - Duration::from_millis(1), REFUSED),
        (|r| r.expires_at = t0(), REFUSED),
        (|r| r.expires_at = t0() + Duration::from_millis(1), A1),
    ];
    for (i, (edit, w)) in cases.into_iter().enumerate() {
        let got = res(gate(&[with(rec("a1"), edit)], &req()));
        assert_eq!(got, w.map(str::to_string), "case {i}");
    }
}
#[test]
fn edge_gate_request_cases() {
    let cases: [(ReqEdit, Want); 8] = [
        (|q| q.project_id = String::new(), INVALID),
        (|q| q.action = String::new(), INVALID),
        (|q| q.action = "   ".to_string(), INVALID),
        (|q| q.project_id = "proj_9".to_string(), REFUSED),
        (|q| q.now = UNIX_EPOCH, A1),
        (|q| q.now = before_epoch(), A1),
        (|q| q.actor = "human:human:tester".to_string(), A1),
        (|q| q.action = " File_Delete ".to_string(), A1),
    ];
    for (i, (edit, w)) in cases.into_iter().enumerate() {
        let got = res(gate(&[rec("a1")], &with(req(), edit)));
        assert_eq!(got, w.map(str::to_string), "case {i}");
    }
}
#[test]
fn edge_non_ascii_scope_matches() {
    let scope = || Some("建置/輸出".to_string());
    let r = with(rec("a1"), |r| r.scope = scope());
    let mut q = with(sreq(), |q| q.scope = scope());
    assert_eq!(id_of(gate(std::slice::from_ref(&r), &q)), "a1");
    assert_eq!(ids(usable_approvals(std::slice::from_ref(&r), &q)), ["a1"]);
    let mut grant = with(sg(), |g| g.scope = scope());
    grant.session_id = "會話".to_string();
    q.session_id = Some("會話".to_string());
    assert_eq!(id_of(evaluate_session_grant(&grant, &[r], &q)), "a1");
}
#[test]
fn edge_usable_cases() {
    let none: RecEdit = |_| {};
    let same: ReqEdit = |_| {};
    let cases: [(RecEdit, ReqEdit, usize); 17] = [
        (|r| r.action = " file_delete".to_string(), same, 0),
        (|r| r.expires_at = UNIX_EPOCH, same, 0),
        (|r| r.expires_at = before_epoch(), same, 0),
        (|r| r.expires_at = t0() - Duration::from_millis(1), same, 0),
        (|r| r.expires_at = t0(), same, 0),
        (|r| r.expires_at = t0() + Duration::from_millis(1), same, 1),
        (|r| r.scope = None, |q| q.scope = None, 1),
        (|r| r.project_id = "proj_2".to_string(), same, 0),
        (none, |q| q.action = String::new(), 0),
        (none, |q| q.action = "  ".to_string(), 0),
        (none, |q| q.project_id = "proj_9".to_string(), 0),
        (none, |q| q.now = UNIX_EPOCH, 1),
        (none, |q| q.now = before_epoch(), 1),
        (none, |q| q.now = t0() + DAY - Duration::from_millis(1), 1),
        (none, |q| q.now = t0() + DAY, 0),
        (none, |q| q.now = t0() + DAY + Duration::from_millis(1), 0),
        (none, |q| q.action = " File_Delete ".to_string(), 1),
    ];
    for (i, (r, q, n)) in cases.into_iter().enumerate() {
        let got = ids(usable_approvals(&[with(rec("a1"), r)], &with(req(), q)));
        assert_eq!(got, vec!["a1".to_string(); n], "case {i}");
    }
    let blank = with(rec("a1"), |r| r.scope = Some(String::new()));
    let q_blank = with(req(), |q| q.scope = Some(String::new()));
    assert_eq!(ids(usable_approvals(&[blank], &q_blank)), ["a1"]);
    assert_eq!(
        ids(usable_approvals(&[rec("a1"), rec("a1")], &req())),
        ["a1", "a1"]
    );
}
#[test]
fn edge_session_grant_cases() {
    let grant_cases: [(GrantEdit, Want); 4] = [
        (|g| g.approval_id = String::new(), REFUSED),
        (|g| g.outcome = ApprovalOutcome::AllowOnce, REFUSED),
        (|g| g.outcome = ApprovalOutcome::Deny, REFUSED),
        (|g| g.outcome = ApprovalOutcome::DenySession, REFUSED),
    ];
    for (i, (g, w)) in grant_cases.into_iter().enumerate() {
        let got = res(evaluate_session_grant(
            &with(sg(), g),
            &[rec("a1")],
            &sreq(),
        ));
        assert_eq!(got, w.map(str::to_string), "grant {i}");
    }
    let record_cases: [(RecEdit, Want); 9] = [
        (|r| r.scope = Some(String::new()), REFUSED),
        (|r| r.scope = None, REFUSED),
        (|r| r.action = " file_delete".to_string(), REFUSED),
        (|r| r.project_id = "proj_2".to_string(), REFUSED),
        (|r| r.expires_at = UNIX_EPOCH, REFUSED),
        (|r| r.expires_at = before_epoch(), REFUSED),
        (|r| r.expires_at = t0() - Duration::from_millis(1), REFUSED),
        (|r| r.expires_at = t0(), REFUSED),
        (|r| r.expires_at = t0() + Duration::from_millis(1), A1),
    ];
    for (i, (r, w)) in record_cases.into_iter().enumerate() {
        let got = res(evaluate_session_grant(
            &sg(),
            &[with(rec("a1"), r)],
            &sreq(),
        ));
        assert_eq!(got, w.map(str::to_string), "record {i}");
    }
    let blank = with(sg(), |g| g.session_id = "  ".to_string());
    let q_blank = with(sreq(), |q| q.session_id = Some("  ".to_string()));
    assert_eq!(
        res(evaluate_session_grant(&blank, &[rec("a1")], &q_blank)),
        REFUSED.map(str::to_string)
    );
    let zero = with(sg(), |g| g.session_generation = 0);
    let q_zero = with(sreq(), |q| q.session_generation = Some(0));
    assert_eq!(
        res(evaluate_session_grant(&zero, &[rec("a1")], &q_zero)),
        A1.map(str::to_string)
    );
    let g_none = with(sg(), |g| g.scope = None);
    let r_none = with(rec("a1"), |r| r.scope = None);
    let q_none = with(sreq(), |q| q.scope = None);
    assert_eq!(
        res(evaluate_session_grant(&g_none, &[r_none], &q_none)),
        A1.map(str::to_string)
    );
    assert_eq!(
        res(evaluate_session_grant(&sg(), &[], &sreq())),
        REFUSED.map(str::to_string)
    );
    let revoked = with(rec("a1"), |r| r.decision = ApprovalStatus::Revoked);
    assert_eq!(
        res(evaluate_session_grant(
            &sg(),
            &[revoked, rec("a1")],
            &sreq()
        )),
        REFUSED.map(str::to_string)
    );
    assert_eq!(
        res(evaluate_session_grant(
            &sg(),
            &[rec("a0"), rec("a1")],
            &sreq()
        )),
        A1.map(str::to_string)
    );
}
#[test]
fn edge_session_grant_request_cases() {
    let cases: [(ReqEdit, Want); 7] = [
        (|q| q.action = String::new(), INVALID),
        (|q| q.action = "   ".to_string(), INVALID),
        (|q| q.now = UNIX_EPOCH, A1),
        (|q| q.now = before_epoch(), A1),
        (|q| q.session_generation = Some(0), REFUSED),
        (|q| q.session_generation = Some(1), A1),
        (|q| q.action = " FILE_DELETE ".to_string(), A1),
    ];
    for (i, (edit, w)) in cases.into_iter().enumerate() {
        let got = evaluate_session_grant(&sg(), &[rec("a1")], &with(sreq(), edit));
        assert_eq!(res(got), w.map(str::to_string), "case {i}");
    }
}
#[test]
fn edge_normalize_action_cases() {
    for (raw, want) in [
        ("0", "0"),
        ("-1", "-1"),
        ("file delete", "file delete"),
        ("ÄKTION", "äktion"),
        ("file_delete file_delete", "file_delete file_delete"),
    ] {
        assert_eq!(normalize_action(raw), Ok(want.to_string()));
    }
}
#[test]
fn edge_normalize_outcome_cases() {
    for value in [
        "",
        "   ",
        "0",
        "-1",
        "maybe",
        "允許",
        "allow-onceallow-once",
    ] {
        assert_eq!(
            outcome_name(normalize_outcome(Some(value))),
            "deny",
            "{value:?}"
        );
    }
}

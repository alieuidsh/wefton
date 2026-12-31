use super::*;

fn e4_request(rationale: &str, expires_in_ms: u64, now: std::time::SystemTime) -> ApprovalRequest {
    ApprovalRequest {
        project_id: "P".into(),
        actor: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        rationale: rationale.into(),
        now,
        expires_in_ms,
    }
}

fn e4_count(p: &FakeStatePorts) -> usize {
    p.store.list("approvals", &|_| true).unwrap().len()
}

fn e4_refused(request: &ApprovalRequest) -> (WeftonError, usize, usize) {
    let (s, p, a) = fixture();
    let error = request_approval(&s, request).unwrap_err();
    let appended = a.lock().unwrap().events.len();
    (error, e4_count(&p), appended)
}

fn e4_stored(p: &FakeStatePorts, id: &str, key: &str) -> Option<JsonValue> {
    p.store
        .get("approvals", id)
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
}

fn e4_fixture_held(value: &str) -> (ApprovalStore, Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let audit = Arc::new(Mutex::new(AuditState::default()));
    let ports = Arc::new(FakeStatePorts {
        audit: FakeAudit(audit.clone()),
        store: NoStore::default(),
        filesystem: NoFilesystem,
        credentials: NoCredentials,
    });
    ports
        .store
        .insert(
            "projects",
            &InsertRecord {
                id: "P".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let mut held = wefton_foundation::redact::held_value_registry();
    if !value.is_empty() {
        wefton_foundation::redact::register_held_value(&mut held, value);
    }
    let owner = approval_store(ports.clone(), Arc::new(held));
    (owner, ports, audit)
}

fn e4_audit_scope(a: &Arc<Mutex<AuditState>>) -> Option<JsonValue> {
    let audit = a.lock().unwrap();
    let JsonValue::Object(event) = &audit.events[0] else {
        panic!("event object")
    };
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    data.get("scope").cloned()
}

#[test]
fn e4_request_actor_punctuation() {
    let (s, p, _a) = fixture();
    let mut request = e4_request("reason", 86_400_000, t0());
    request.actor = "human:A/../x".into();
    let record = request_approval(&s, &request).unwrap();
    assert_eq!(
        e4_stored(&p, &record.id, "requestedBy"),
        Some(string("human:A/../x"))
    );
}

#[test]
fn e4_request_scope_whitespace() {
    let (s, p, _a) = fixture();
    let mut request = e4_request("reason", 86_400_000, t0());
    request.scope = Some("  ".into());
    let record = request_approval(&s, &request).unwrap();
    assert_eq!(e4_stored(&p, &record.id, "scope"), Some(string("  ")));
}

#[test]
fn e4_request_rationale_empty() {
    let (s, p, _a) = fixture();
    let record = request_approval(&s, &e4_request("", 86_400_000, t0())).unwrap();
    assert_eq!(e4_stored(&p, &record.id, "rationale"), Some(string("")));
}

#[test]
fn e4_request_rationale_whitespace() {
    let (s, p, _a) = fixture();
    let record = request_approval(&s, &e4_request("   ", 86_400_000, t0())).unwrap();
    assert_eq!(e4_stored(&p, &record.id, "rationale"), Some(string("   ")));
}

#[test]
fn e4_request_rationale_1999() {
    let (s, _p, _a) = fixture();
    let record = request_approval(&s, &e4_request(&"r".repeat(1999), 86_400_000, t0())).unwrap();
    assert!(
        record.rationale == "r".repeat(1999),
        "rationale at 1999 stored exactly"
    );
    assert!(
        record.decision == ApprovalStatus::Pending,
        "decision at 1999 is pending"
    );
}

#[test]
fn e4_request_rationale_2000() {
    let (s, _p, _a) = fixture();
    let record = request_approval(&s, &e4_request(&"r".repeat(2000), 86_400_000, t0())).unwrap();
    assert!(
        record.rationale == "r".repeat(2000),
        "rationale at 2000 stored exactly"
    );
    assert!(
        record.decision == ApprovalStatus::Pending,
        "decision at 2000 is pending"
    );
}

#[test]
fn e4_request_rationale_2001() {
    let (error, stored, appended) = e4_refused(&e4_request(&"r".repeat(2001), 86_400_000, t0()));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "rationale must be a string of at most 2000 characters"
    );
    assert_eq!((stored, appended), (0, 0));
}

#[test]
fn e4_request_rationale_utf16_over() {
    let (error, stored, appended) =
        e4_refused(&e4_request(&"\u{1F600}".repeat(1001), 86_400_000, t0()));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "rationale must be a string of at most 2000 characters"
    );
    assert_eq!((stored, appended), (0, 0));
}

#[test]
fn e4_request_expiry_zero() {
    let (error, stored, appended) = e4_refused(&e4_request("reason", 0, t0()));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "expiresInMs must be a positive integer");
    assert_eq!((stored, appended), (0, 0));
}

#[test]
fn e4_request_expiry_one_ms() {
    let (s, p, _a) = fixture();
    let record = request_approval(&s, &e4_request("reason", 1, t0())).unwrap();
    assert_eq!(
        e4_stored(&p, &record.id, "expiresAt"),
        Some(string("2023-11-14T22:13:20.001Z"))
    );
}

#[test]
fn e4_request_expiry_max_minus_one() {
    let (error, stored, appended) = e4_refused(&e4_request("reason", u64::MAX - 1, t0()));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "time out of range");
    assert_eq!((stored, appended), (0, 0));
}

#[test]
fn e4_request_expiry_max() {
    let (error, stored, appended) = e4_refused(&e4_request("reason", u64::MAX, t0()));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "time out of range");
    assert_eq!((stored, appended), (0, 0));
}

#[test]
fn e4_request_now_epoch() {
    let (s, p, _a) = fixture();
    let record = request_approval(&s, &e4_request("reason", 86_400_000, UNIX_EPOCH)).unwrap();
    assert_eq!(
        e4_stored(&p, &record.id, "createdAt"),
        Some(string("1970-01-01T00:00:00.000Z"))
    );
    assert_eq!(
        e4_stored(&p, &record.id, "expiresAt"),
        Some(string("1970-01-02T00:00:00.000Z"))
    );
}

#[test]
fn e4_request_now_before_epoch() {
    let (s, p, _a) = fixture();
    let now = UNIX_EPOCH - Duration::from_secs(1);
    let record = request_approval(&s, &e4_request("reason", 86_400_000, now)).unwrap();
    assert_eq!(
        e4_stored(&p, &record.id, "createdAt"),
        Some(string("1969-12-31T23:59:59.000Z"))
    );
}

#[test]
fn e4_request_audit_failure_removes_record() {
    let (s, p, a) = fixture();
    a.lock().unwrap().fail_next = true;
    let error = request_approval(&s, &e4_request("reason", 86_400_000, t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(e4_count(&p), 0);
    assert_eq!(a.lock().unwrap().events.len(), 0);
}

#[test]
fn e4_revoke_audit_failure() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    a.lock().unwrap().fail_next = true;
    let error = revoke_approval(&s, "a1", "human:A", t0()).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 0);
}

#[test]
fn e4_constructor_held_control() {
    let (s, _p, a) = e4_fixture_held("");
    let mut request = e4_request("reason", 86_400_000, t0());
    request.scope = Some("s3cr3t-value".into());
    request_approval(&s, &request).unwrap();
    assert_eq!(e4_audit_scope(&a), Some(string("s3cr3t-value")));
}

#[test]
fn e4_constructor_held_redacts() {
    let (s, _p, a) = e4_fixture_held("s3cr3t-value");
    let mut request = e4_request("reason", 86_400_000, t0());
    request.scope = Some("s3cr3t-value".into());
    request_approval(&s, &request).unwrap();
    let scope = e4_audit_scope(&a);
    assert!(!matches!(scope, Some(JsonValue::String(ref text)) if text.contains("s3cr3t-value")));
}

#[test]
fn e8_request_scope_punctuation() {
    let (s, p, _a) = fixture();
    let mut request = e4_request("reason", 86_400_000, t0());
    request.scope = Some("build/../out".into());
    let record = request_approval(&s, &request).unwrap();
    assert_eq!(
        e4_stored(&p, &record.id, "scope"),
        Some(string("build/../out"))
    );
}

#[test]
fn e8_request_rationale_punctuation() {
    let (s, p, _a) = fixture();
    let record = request_approval(
        &s,
        &e4_request("why? because: it's <needed>!", 86_400_000, t0()),
    )
    .unwrap();
    assert_eq!(
        e4_stored(&p, &record.id, "rationale"),
        Some(string("why? because: it's <needed>!"))
    );
}

#[test]
fn project_and_relay_release_failures_override_body_results() {
    let (service, ports, _) = fixture();
    seed(&ports, "a1", "P", 0, false, "file_delete");
    *ports.store.4.lock().unwrap() = true;
    for project in ["P", "missing"] {
        let err = restore_approval(
            &service,
            project,
            "a1",
            "human:A",
            t0() + Duration::from_secs(3600),
        )
        .unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&string("lock_release_failed"))
        );
    }
    for id in ["a1", "missing"] {
        let err = wefton_service::approval_store::relay_approval_audit(&service, id).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&string("lock_release_failed"))
        );
    }
}

#[test]
fn consume_surfaces_failed_audit_lock_release_before_relay() {
    let (service, ports, audit) = fixture();
    seed(&ports, "a1", "P", 0, false, "file_delete");
    *ports.store.4.lock().unwrap() = true;
    let request = wefton_policy_rules::approval_rules::ApprovalGateRequest {
        project_id: "P".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        actor: "human:A".into(),
        session_id: None,
        session_generation: None,
        now: t0(),
    };
    let err = consume_approval(&service, &request, None, None).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&string("lock_release_failed"))
    );
    let stored = ports.store.get("approvals", "a1").unwrap().unwrap();
    assert!(matches!(
        stored.fields.get("pending_audit"),
        Some(JsonValue::Object(_))
    ));
    assert!(audit.lock().unwrap().events.is_empty());
}

#[test]
fn approval_decision_and_revocation_updates_hold_the_authority_lock() {
    let (service, ports, _) = fixture();
    let requested = request_approval(&service, &e4_request("reason", 60_000, t0())).unwrap();
    decide_approval(
        &service,
        &requested.id,
        "human:A",
        ApprovalStatus::Approved,
        t0() + Duration::from_secs(1),
    )
    .unwrap();
    revoke_approval(
        &service,
        &requested.id,
        "human:A",
        t0() + Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(*ports.store.5.lock().unwrap(), vec![true, true]);
}

#[test]
fn committed_approval_decision_with_release_failure_is_not_reported_as_failed_write() {
    let (service, ports, audit) = fixture();
    let requested = request_approval(&service, &e4_request("reason", 60_000, t0())).unwrap();
    *ports.store.4.lock().unwrap() = true;
    let error = decide_approval(
        &service,
        &requested.id,
        "human:A",
        ApprovalStatus::Approved,
        t0() + Duration::from_secs(1),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&string("authorization_unavailable"))
    );
    let saved = ports
        .store
        .get("approvals", &requested.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.fields.get("decision"), Some(&string("APPROVED")));
    assert_eq!(audit.lock().unwrap().events.len(), 2);
    assert_eq!(*ports.store.5.lock().unwrap(), vec![true]);
}

#[test]
fn approval_decision_refuses_project_before_authority_without_writing() {
    let (service, ports, _) = fixture();
    let requested = request_approval(&service, &e4_request("reason", 60_000, t0())).unwrap();
    let project = wefton_state_ports::store::authority_reentry::enter_project();
    let error = decide_approval(
        &service,
        &requested.id,
        "human:A",
        ApprovalStatus::Approved,
        t0() + Duration::from_secs(1),
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&string("lock_order_violation"))
    );
    assert!(ports.store.5.lock().unwrap().is_empty());
    let saved = ports
        .store
        .get("approvals", &requested.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.fields.get("decision"), Some(&string("PENDING")));
    drop(project);
}

#[test]
fn restore_updates_under_authority_then_project_lock() {
    let (service, ports, _) = fixture();
    seed(&ports, "a1", "P", 0, true, "file_delete");
    let restored = restore_approval(
        &service,
        "P",
        "a1",
        "human:A",
        t0() + Duration::from_secs(3600),
    )
    .unwrap();
    assert!(restored.is_some());
    assert_eq!(*ports.store.5.lock().unwrap(), vec![true]);
    let paths = ports.store.6.lock().unwrap();
    assert_eq!(
        paths.as_slice(),
        [
            PathBuf::from("locks/project-P.lock"),
            PathBuf::from("locks/effect-authorization.lock"),
            PathBuf::from("locks/project-P.lock")
        ]
    );
}

#[test]
fn authority_lock_failure_keeps_the_named_acquisition_and_release_cause() {
    let (service, ports, _) = fixture();
    let mut failure = error(ErrorCode::IoError);
    failure
        .details
        .insert("reason".into(), string("lock_timeout"));
    *ports.store.7.lock().unwrap() = Some(failure);
    let err = request_approval(&service, &e4_request("reason", 60_000, t0())).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&string("authorization_unavailable"))
    );
    assert_eq!(err.details.get("lock_phase"), Some(&string("acquire")));
    assert_eq!(err.details.get("lock_cause"), Some(&string("lock_timeout")));
    *ports.store.7.lock().unwrap() = None;
    let requested = request_approval(&service, &e4_request("reason", 60_000, t0())).unwrap();
    *ports.store.4.lock().unwrap() = true;
    let err = decide_approval(
        &service,
        &requested.id,
        "human:A",
        ApprovalStatus::Approved,
        t0() + Duration::from_secs(1),
    )
    .unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&string("authorization_unavailable"))
    );
    assert_eq!(err.details.get("lock_phase"), Some(&string("release")));
    assert_eq!(
        err.details.get("lock_cause"),
        Some(&string("lock_test_release"))
    );
}

#[test]
fn committed_restore_reports_authority_release_failure_without_rollback_claim() {
    let (service, ports, audit) = fixture();
    seed(&ports, "a1", "P", 0, true, "file_delete");
    *ports.store.8.lock().unwrap() = Some(PathBuf::from("locks/effect-authorization.lock"));
    let err = restore_approval(
        &service,
        "P",
        "a1",
        "human:A",
        t0() + Duration::from_secs(3600),
    )
    .unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&string("authorization_unavailable"))
    );
    assert_eq!(err.details.get("lock_phase"), Some(&string("release")));
    let saved = ports.store.get("approvals", "a1").unwrap().unwrap();
    assert!(!saved.fields.contains_key("consumedAt"));
    assert_eq!(audit.lock().unwrap().events.len(), 1);
}

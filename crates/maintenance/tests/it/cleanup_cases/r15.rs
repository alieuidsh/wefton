#[test]
fn r15_cleanup_retry_removes_fresh_listing_and_audits() {
    let rig = Rig::fixture();
    let request = rig.request(vec![LeftoverKind::State], false);
    let result = wefton_maintenance::n01_obligations::cleanup_retry(
        &rig, &rig, None, &rig, &request,
    ).unwrap();
    assert_state_removal(&result, state_item('a', "runtime", 33));
    let m = rig.0.lock().unwrap();
    assert!(!m.directories.contains(&Rig::state_path('a', "runtime")));
    let actions: Vec<_> = item_events(&m.events).iter().map(|event| match event {
        JsonValue::Object(fields) => fields["action"].clone(),
        _ => panic!("invalid audit event"),
    }).collect();
    assert_eq!(actions, [
        string("cleanup.intent"),
        string("cleanup.outcome"),
        string("cleanup.retry"),
    ]);
}

#[test]
fn r15_cleanup_retry_refuses_non_human() {
    let rig = Rig::fixture();
    let mut request = rig.request(vec![LeftoverKind::State], false);
    request.actor = "agent:worker".into();
    let error = wefton_maintenance::n01_obligations::cleanup_retry(
        &rig, &rig, None, &rig, &request,
    ).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.details.get("reason"), Some(&string("leader_required")));
}

#[test]
fn r15_cleanup_retry_failed_counts() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().removal_failure = true;
    let request = rig.request(vec![LeftoverKind::State], false);
    let result = wefton_maintenance::n01_obligations::cleanup_retry(
        &rig, &rig, None, &rig, &request,
    ).unwrap();
    assert_eq!(result.failed, 1);
    assert_eq!(result.removed, vec![]);
    assert_eq!(rig.list(vec![LeftoverKind::State]).leftovers, vec![state_item('a', "runtime", 33)]);
}

#[test]
fn r15_cleanup_keeps_state_when_keep_state() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().records.get_mut("agents").unwrap()[0]
        .fields.insert("keepState".into(), JsonValue::Bool(true));
    let request = rig.request(vec![LeftoverKind::State], false);
    let result = wefton_maintenance::n01_obligations::cleanup_retry(
        &rig, &rig, None, &rig, &request,
    ).unwrap();
    let mut item = state_item('a', "runtime", 33);
    item.bytes = None;
    assert_eq!(result.skipped, vec![SkippedLeftover { item, reason: CleanupSkipReason::KeepState }]);
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 0);
    assert!(rig.0.lock().unwrap().directories.contains(&Rig::state_path('a', "runtime")));
}

#[test]
fn r15_cleanup_keep_state_set_after_listing_skips_with_exact_reason() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().keep_on_get = true;
    let result = rig.remove(vec![LeftoverKind::State], false);
    let reasons: Vec<_> = result.skipped.iter().map(|skipped| skipped.reason.clone()).collect();
    assert_eq!(reasons, [CleanupSkipReason::KeepState]);
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 0);
    assert!(rig.0.lock().unwrap().directories.contains(&Rig::state_path('a', "runtime")));
}

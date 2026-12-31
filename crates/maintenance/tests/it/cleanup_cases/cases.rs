use super::*;

#[rustfmt::skip]
fn state_event(action: &str, mut data: BTreeMap<String, JsonValue>) -> JsonValue {
    data.insert("agentId".into(), string(&id('a'))); data.insert("kind".into(), string("state"));
    data.insert("path".into(), string(Rig::state_path('a', "runtime").to_str().unwrap()));
    JsonValue::Object(BTreeMap::from([
        ("actor".into(), string("human:owner")), ("action".into(), string(action)),
        ("scope".into(), JsonValue::Null), ("correlationId".into(), JsonValue::Null),
        ("data".into(), JsonValue::Object(data)),
    ]))
}

#[rustfmt::skip]
fn state_intent() -> JsonValue {
    state_event("cleanup.intent", BTreeMap::from([
        ("device".into(), string("1")), ("inode".into(), string("1")),
        ("birthTime".into(), string(&format!("{:?}", UNIX_EPOCH))), ("head".into(), JsonValue::Null),
    ]))
}

#[test]
fn edge_remove_state_control() {
    let rig = Rig::fixture();
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_state_removal(&result, state_item('a', "runtime", 33));
    let summary = rig.0.lock().unwrap().events.last().cloned();
    let Some(JsonValue::Object(summary)) = summary else {
        panic!("cleanup.summary")
    };
    assert_eq!(summary["action"], string("cleanup.summary"));
    let JsonValue::Object(data) = &summary["data"] else {
        panic!("summary data")
    };
    assert_eq!(data["gate"], string("B16"));
    assert_eq!(data["removedIds"], JsonValue::Array(vec![string(&id('a'))]));
    assert_eq!(
        item_events(&rig.0.lock().unwrap().events),
        vec![
            state_intent(),
            state_event(
                "cleanup.outcome",
                BTreeMap::from([("result".into(), string("removed"))])
            ),
        ]
    );
}

#[test]
fn cleanup_keeps_state_when_identity_changes() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().changed_on_intent = true;
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 0);
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item: state_item('a', "runtime", 33),
            reason: CleanupSkipReason::RemoveFailed,
        }]
    );
    let memory = rig.0.lock().unwrap();
    assert!(
        memory
            .files
            .contains_key(&Rig::state_path('a', "runtime").join("state.bin"))
    );
    assert_eq!(
        item_events(&memory.events),
        vec![
            state_intent(),
            state_event(
                "cleanup.outcome",
                BTreeMap::from([("result".into(), string("skipped:remove_failed"))])
            )
        ]
    );
}

#[test]
fn cleanup_counts_outcome_audit_failure() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().fail_outcome = true;
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 1);
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item: state_item('a', "runtime", 33),
            reason: CleanupSkipReason::RemoveFailed,
        }]
    );
    let memory = rig.0.lock().unwrap();
    assert_eq!(item_events(&memory.events), vec![state_intent()]);
    assert_eq!(
        memory
            .files
            .get(&Rig::state_path('a', "runtime").join("state.bin")),
        None
    );
}

#[test]
fn cleanup_reports_failed_observation_without_removing() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().audit_failure = true;
    let error = remove_retired_leftovers(
        &rig,
        &rig,
        None,
        &rig,
        &rig.request(vec![LeftoverKind::State], false),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "unused fixture capability");
    assert_eq!(error.details, BTreeMap::new());
    let memory = rig.0.lock().unwrap();
    assert_eq!(memory.events, vec![]);
    assert!(
        memory
            .files
            .contains_key(&Rig::state_path('a', "runtime").join("state.bin"))
    );
    assert!(
        memory
            .log
            .iter()
            .any(|entry| entry == &format!("release:{}", id('a')))
    );
}

#[rustfmt::skip]
fn deferred_event(agent: char, reason: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("actor".into(), string("human:owner")), ("action".into(), string("cleanup.deferred")),
        ("scope".into(), JsonValue::Null), ("correlationId".into(), JsonValue::Null),
        ("data".into(), JsonValue::Object(BTreeMap::from([( "agentId".into(), string(&id(agent))), ("reason".into(), string(reason))]))),
    ]))
}

#[test]
fn cleanup_lists_dirty_worktree_with_observation() {
    let rig = Rig::fixture();
    rig.worktrees();
    let mut request = rig.request(vec![LeftoverKind::Worktree], false);
    request.agent_ids = Some(vec![id('b'), id('c')]);
    let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 0);
    let item = result.listing.leftovers[0].clone();
    assert_eq!(item.dirty, Some(true));
    assert_eq!(item.path, Some(PathBuf::from("data/worktrees/b")));
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item,
            reason: CleanupSkipReason::Dirty,
        }]
    );
    let memory = rig.0.lock().unwrap();
    assert_eq!(
        item_events(&memory.events),
        vec![deferred_event('b', "dirty")]
    );
}

#[test]
fn cleanup_keeps_unpushed_worktree_and_audits_reason() {
    let rig = Rig::fixture();
    rig.worktrees();
    let mut request = rig.request(vec![LeftoverKind::Worktree], false);
    request.agent_ids = Some(vec![id('a')]);
    let result = remove_retired_leftovers(&rig, &rig, None, &rig, &request).unwrap();
    assert_eq!(result.removed, vec![]);
    assert_eq!(result.failed, 0);
    let item = result.listing.leftovers[0].clone();
    assert_eq!(item.path, Some(PathBuf::from("data/worktrees/a")));
    assert_eq!(item.dirty, Some(false));
    assert_eq!(
        result.skipped,
        vec![SkippedLeftover {
            item,
            reason: CleanupSkipReason::UnmergedOrUnpushedCommits,
        }]
    );
    let memory = rig.0.lock().unwrap();
    assert_eq!(
        item_events(&memory.events),
        vec![deferred_event('a', "unmerged_or_unpushed_commits")]
    );
    assert_eq!(
        memory.calls.last(),
        Some(&(
            "git".into(),
            vec![
                "-C".into(),
                "data/worktrees/a".into(),
                "branch".into(),
                "-r".into(),
                "--contains".into(),
                "HEAD".into()
            ]
        ))
    );
}

#[test]
fn crmaint04_hold() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().on_lock = Some(|m| {
        let name = "wefton-agent-11111111-00000000-00000000-00000000";
        m.files.insert(Path::new("data/sandbox-hosts/containers").join(format!("{name}.json")),
            serde_json::json!({"name":name,"hostHash":"11111111","agentId":id('a'),"projectId":"p","pid":42,"recordedAt":"2026-01-01T00:00:00.000Z","processStartedAt":"2026-01-01T00:00:00.000Z"}).to_string().into_bytes());
        m.files.insert("data/sandbox-hosts/11111111.json".into(),
            serde_json::json!({"hostHash":"11111111","pid":42,"startedAt":"2026-01-01T00:00:00.000Z","heartbeatAt":"2026-01-01T00:00:00.000Z"}).to_string().into_bytes());
    });
    for _ in 0..2 {
        let result = rig.remove(vec![LeftoverKind::State], false);
        assert!(result.removed.is_empty());
        assert_eq!(
            result.skipped[0].reason,
            CleanupSkipReason::UnknownContainerState
        );
        let mut m = rig.0.lock().unwrap();
        assert!(
            m.files
                .contains_key(&Rig::state_path('a', "runtime").join("state.bin"))
        );
        assert!(!m.log.iter().any(|line| line.starts_with("delete:")));
        m.files
            .retain(|path, _| !path.starts_with("data/sandbox-hosts"));
        m.files.insert(
            "data/sandbox-hosts/containers/bad.json".into(),
            serde_json::json!({"agentId":id('a')})
                .to_string()
                .into_bytes(),
        );
    }
    rig.0
        .lock()
        .unwrap()
        .files
        .remove(Path::new("data/sandbox-hosts/containers/bad.json"));
    assert_eq!(
        rig.remove(vec![LeftoverKind::State], false).removed.len(),
        1
    );
}

#[test]
fn crmaint04_lock() {
    let rig = Rig::fixture();
    rig.0.lock().unwrap().lose_on_intent = true;
    let result = rig.remove(vec![LeftoverKind::State], false);
    assert!(result.removed.is_empty());
    let m = rig.0.lock().unwrap();
    assert!(
        m.lost
            && m.files
                .contains_key(&Rig::state_path('a', "runtime").join("state.bin"))
    );
}

#[test]
fn crmaint04_size() {
    let rig = Rig::fixture();
    assert_eq!(
        rig.list(vec![LeftoverKind::State]).leftovers,
        [state_item('a', "runtime", 33)]
    );
    assert_eq!(rig.0.lock().unwrap().unbounded_reads, 0);
    rig.0.lock().unwrap().metadata_error = true;
    let result = list_retired_leftovers(&rig, &rig, None, &rig.query(vec![LeftoverKind::State]));
    if let Ok(listing) = result {
        assert!(listing.leftovers.iter().all(|item| item.bytes.is_none()));
    }
}

#[test]
fn crmaint04_git_lock() {
    let rig = Rig::fixture();
    rig.worktrees();
    rig.0.lock().unwrap().lose_on_branch = true;
    let result = rig.remove(vec![LeftoverKind::Worktree], false);
    let memory = rig.0.lock().unwrap();
    assert!(memory.lost, "late git hook not reached: {result:?}");
    assert!(result.removed.is_empty());
    assert!(!memory.log.iter().any(|line| line.starts_with("delete:")));
}

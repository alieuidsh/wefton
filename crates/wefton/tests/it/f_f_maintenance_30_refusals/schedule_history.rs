#[test]
fn schedule_human_pass_makes_followup_not_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    use wefton_maintenance::ops_schedule::create_maintenance_timer;
    let fx = support::setup("schedule_human_pass_makes_followup_not_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    // A human pass through the production steps entry writes the same
    // durable completion record the schedule entry and the timer read.
    let human_at = *now.lock().unwrap();
    let human = wefton_maintenance::ops_maintenance_steps::run_maintenance(
        &coord,
        None,
        &wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest {
            data_dir: fx.root.clone(),
            project_id: Some(support::SCHEDULE_PROJECT.to_string()),
            actor: "human:operator".to_string(),
            apply_models: false,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            // No isolation engine is installed here. Request a complete human prune.
            only: vec!["prune".into()],
            now: human_at,
        },
        &wefton_maintenance::ops_maintenance_steps::default_steps(),
    )
    .expect("F30 schedule_human_pass_makes_followup_not_due: human pass runs");
    assert!(human.ok(), "{human:?}");
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        Some(human_at),
        "F30 schedule_human_pass_makes_followup_not_due: human pass time indexed"
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_human_pass_makes_followup_not_due: human pass recorded"
    );
    // A timer pass right after it is not due.
    let projects: Arc<dyn ProjectService> = support::stub_projects();
    let tick_clock = now.clone();
    let last_state = fx.state.clone();
    let mut timer = create_maintenance_timer(
        projects,
        support::SCHEDULE_PROJECT,
        Box::new(move || {
            panic!("F30 schedule_human_pass_makes_followup_not_due: timer must not run")
        }),
        Box::new(move || *tick_clock.lock().unwrap()),
        Box::new(|_: &str| {}),
        Box::new(move || {
            wefton_maintenance::ops_schedule::last_completed_pass_at(
                last_state.store(),
                last_state.audit(),
                support::SCHEDULE_PROJECT,
            )
        }),
    );
    assert!(
        !timer
            .tick()
            .expect("F30 schedule_human_pass_makes_followup_not_due: tick runs"),
        "F30 schedule_human_pass_makes_followup_not_due: timer pass right after a human pass is not due"
    );
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_human_pass_makes_followup_not_due: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_human_pass_makes_followup_not_due: outcome"
    );
    // The reported last-pass time is the max of the indexed human time and
    // the audit event's real-time stamp, so only its presence is pinned.
    assert!(
        outcome.last_pass_at.is_some(),
        "F30 schedule_human_pass_makes_followup_not_due: last pass time reported"
    );
    assert!(
        outcome.next_due_at.is_some(),
        "F30 schedule_human_pass_makes_followup_not_due: next due time reported"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_human_pass_makes_followup_not_due",
    );
    support::assert_unchanged(
        &before,
        &fx.root,
        "schedule_human_pass_makes_followup_not_due",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_human_pass_makes_followup_not_due: no new pass record"
    );
}

#[test]
fn schedule_restart_uses_durable_record() {
    use wefton_maintenance::ops_schedule::create_maintenance_timer;
    let fx = support::setup("schedule_restart_uses_durable_record");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    record_setup_pass(&fx, &coord, *now.lock().unwrap());
    let last = match wefton_maintenance::ops_schedule::last_completed_pass_at(
        fx.state.store(),
        fx.state.audit(),
        support::SCHEDULE_PROJECT,
    )
    .expect("F30 schedule_restart_uses_durable_record: read last pass")
    {
        wefton_maintenance::ops_schedule::LastPass::Found(time) => time,
        other => panic!("F30 schedule_restart_uses_durable_record: pass recorded, got {other:?}"),
    };
    let tick_now = Arc::new(std::sync::Mutex::new(
        last + std::time::Duration::from_secs(3_600),
    ));
    let projects: Arc<dyn ProjectService> = support::stub_projects();
    let tick_clock = tick_now.clone();
    let run_clock = tick_now.clone();
    let run_coord = coord.clone();
    let run_root = fx.root.clone();
    let last_state = fx.state.clone();
    let mut timer = create_maintenance_timer(
        projects,
        support::SCHEDULE_PROJECT,
        Box::new(move || {
            wefton_maintenance::ops_maintenance::run_scheduled_maintenance_pass(
                &run_coord,
                &wefton_maintenance::ops_maintenance::MaintenancePassRequest {
                    data_dir: run_root.clone(),
                    project_id: support::SCHEDULE_PROJECT.to_string(),
                    actor: "system:maintenance".to_string(),
                    apply_models: false,
                    now: *run_clock.lock().unwrap(),
                },
            )
        }),
        Box::new(move || *tick_clock.lock().unwrap()),
        Box::new(|_: &str| {}),
        Box::new(move || {
            wefton_maintenance::ops_schedule::last_completed_pass_at(
                last_state.store(),
                last_state.audit(),
                support::SCHEDULE_PROJECT,
            )
        }),
    );
    assert!(
        !timer
            .tick()
            .expect("F30 schedule_restart_uses_durable_record: tick runs"),
        "F30 schedule_restart_uses_durable_record: pass 1 h ago is not due"
    );
    *tick_now.lock().unwrap() = last + std::time::Duration::from_secs(7 * 3_600);
    let before = support::pass_count(&fx, support::SCHEDULE_PROJECT);
    assert!(
        timer
            .tick()
            .expect("F30 schedule_restart_uses_durable_record: tick runs"),
        "F30 schedule_restart_uses_durable_record: pass 7 h ago is due"
    );
    timer
        .settle(std::time::Duration::from_secs(60))
        .expect("F30 schedule_restart_uses_durable_record: settle runs");
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before + 1,
        "F30 schedule_restart_uses_durable_record: restarted timer runs one pass"
    );
}

#[test]
fn schedule_buried_pass_stays_not_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup_long_history("schedule_buried_pass_stays_not_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    let first = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_pass_stays_not_due: first due-check runs");
    assert_eq!(
        first.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_buried_pass_stays_not_due: first run is due"
    );
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        Some(*now.lock().unwrap()),
        "F30 schedule_buried_pass_stays_not_due: pass time indexed"
    );
    support::bury_under_noise(&fx, support::SCHEDULE_PROJECT, 1_024);
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_pass_stays_not_due: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_buried_pass_stays_not_due: outcome"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_buried_pass_stays_not_due",
    );
    assert_eq!(outcome.last_pass_at, Some(*now.lock().unwrap()));
    support::assert_unchanged(&before, &fx.root, "schedule_buried_pass_stays_not_due");
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_buried_pass_stays_not_due: no new pass record"
    );
}

#[test]
fn schedule_buried_audit_only_pass_stays_not_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup_long_history("schedule_buried_audit_only_pass_stays_not_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now);
    let pass_at = support::append_audit_only_pass(&fx, support::SCHEDULE_PROJECT);
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_buried_audit_only_pass_stays_not_due: setup records one pass"
    );
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        None,
        "F30 schedule_buried_audit_only_pass_stays_not_due: no index entry"
    );
    support::bury_under_noise(&fx, support::SCHEDULE_PROJECT, 1_024);
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_audit_only_pass_stays_not_due: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_buried_audit_only_pass_stays_not_due: outcome"
    );
    assert_eq!(outcome.last_pass_at, Some(pass_at));
    support::assert_single_segment_scan(
        &fx,
        1_025,
        wefton_maintenance::ops_schedule::LastPass::Found(pass_at),
    );
    support::assert_unchanged(
        &before,
        &fx.root,
        "schedule_buried_audit_only_pass_stays_not_due",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_buried_audit_only_pass_stays_not_due: no new pass record"
    );
}

#[test]
fn schedule_buried_human_pass_stays_not_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    let fx = support::setup_long_history("schedule_buried_human_pass_stays_not_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    let first = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_human_pass_stays_not_due: first due-check runs");
    assert_eq!(
        first.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_buried_human_pass_stays_not_due: first run is due"
    );
    // A newer human pass through the production steps entry, one hour after
    // the indexed scheduled pass; its audit event is then buried past the
    // 1024 short-circuit window.
    let human_at = *now.lock().unwrap() + std::time::Duration::from_secs(3_600);
    let human = wefton_maintenance::ops_maintenance_steps::run_maintenance(
        &coord,
        None,
        &wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest {
            data_dir: fx.root.clone(),
            project_id: Some(support::SCHEDULE_PROJECT.to_string()),
            actor: "human:operator".to_string(),
            apply_models: false,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            // No isolation engine is installed here. Request a complete human prune.
            only: vec!["prune".into()],
            now: human_at,
        },
        &wefton_maintenance::ops_maintenance_steps::default_steps(),
    )
    .expect("F30 schedule_buried_human_pass_stays_not_due: human pass runs");
    assert!(human.ok(), "{human:?}");
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        2,
        "F30 schedule_buried_human_pass_stays_not_due: human pass recorded"
    );
    support::bury_under_noise(&fx, support::SCHEDULE_PROJECT, 1_025);
    // Six and a half hours after the scheduled pass, but only five and a
    // half after the human pass: due only if the human pass is forgotten.
    // The human-pass time is a fake-future hour only the store index holds.
    *now.lock().unwrap() += std::time::Duration::from_secs(6 * 3_600 + 1_800);
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_human_pass_stays_not_due: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_buried_human_pass_stays_not_due: outcome"
    );
    assert_eq!(
        outcome.last_pass_at,
        Some(human_at),
        "F30 schedule_buried_human_pass_stays_not_due: due-check sees the human pass"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_buried_human_pass_stays_not_due",
    );
    support::assert_unchanged(
        &before,
        &fx.root,
        "schedule_buried_human_pass_stays_not_due",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        2,
        "F30 schedule_buried_human_pass_stays_not_due: no new pass record"
    );
}

#[test]
fn schedule_buried_timer_pass_stays_not_due() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    use wefton_maintenance::ops_schedule::create_maintenance_timer;
    let fx = support::setup_long_history("schedule_buried_timer_pass_stays_not_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    let first = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_timer_pass_stays_not_due: first due-check runs");
    assert_eq!(
        first.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_buried_timer_pass_stays_not_due: first run is due"
    );
    // A newer timer pass through the production timer entry, seven hours
    // after the indexed scheduled pass (due, so the tick runs it); its
    // audit event is then buried past the 1024 short-circuit window.
    let tick_now = Arc::new(std::sync::Mutex::new(
        *now.lock().unwrap() + std::time::Duration::from_secs(7 * 3_600),
    ));
    let projects: Arc<dyn ProjectService> = support::stub_projects();
    let tick_clock = tick_now.clone();
    let run_clock = tick_now.clone();
    let run_coord = coord.clone();
    let run_root = fx.root.clone();
    let last_state = fx.state.clone();
    let mut timer = create_maintenance_timer(
        projects,
        support::SCHEDULE_PROJECT,
        Box::new(move || {
            wefton_maintenance::ops_maintenance::run_scheduled_maintenance_pass(
                &run_coord,
                &wefton_maintenance::ops_maintenance::MaintenancePassRequest {
                    data_dir: run_root.clone(),
                    project_id: support::SCHEDULE_PROJECT.to_string(),
                    actor: "system:maintenance".to_string(),
                    apply_models: false,
                    now: *run_clock.lock().unwrap(),
                },
            )
        }),
        Box::new(move || *tick_clock.lock().unwrap()),
        Box::new(|_: &str| {}),
        Box::new(move || {
            wefton_maintenance::ops_schedule::last_completed_pass_at(
                last_state.store(),
                last_state.audit(),
                support::SCHEDULE_PROJECT,
            )
        }),
    );
    assert!(
        timer
            .tick()
            .expect("F30 schedule_buried_timer_pass_stays_not_due: tick runs"),
        "F30 schedule_buried_timer_pass_stays_not_due: pass 7 h ago is due"
    );
    timer
        .settle(std::time::Duration::from_secs(60))
        .expect("F30 schedule_buried_timer_pass_stays_not_due: settle runs");
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        2,
        "F30 schedule_buried_timer_pass_stays_not_due: timer pass recorded"
    );
    support::bury_under_noise(&fx, support::SCHEDULE_PROJECT, 1_025);
    // Right after the timer pass: due only if the timer pass is forgotten.
    // The timer-pass time is a fake-future hour only the store index holds.
    *now.lock().unwrap() = *tick_now.lock().unwrap();
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_buried_timer_pass_stays_not_due: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_buried_timer_pass_stays_not_due: outcome"
    );
    assert_eq!(
        outcome.last_pass_at,
        Some(*tick_now.lock().unwrap()),
        "F30 schedule_buried_timer_pass_stays_not_due: due-check sees the timer pass"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_not_due",
        "maintenance not due",
        "維護尚未到期",
        "schedule_buried_timer_pass_stays_not_due",
    );
    support::assert_unchanged(
        &before,
        &fx.root,
        "schedule_buried_timer_pass_stays_not_due",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        2,
        "F30 schedule_buried_timer_pass_stays_not_due: no new pass record"
    );
}

#[test]
fn schedule_unknown_history_reports_history_incomplete() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    use wefton_maintenance::ops_schedule::LastPass;
    let fx = support::setup_long_history("schedule_unknown_history_reports_history_incomplete");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    support::append_audit_only_pass(&fx, support::SCHEDULE_PROJECT);
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_unknown_history_reports_history_incomplete: setup records one pass"
    );
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        None,
        "F30 schedule_unknown_history_reports_history_incomplete: no index entry"
    );
    assert_eq!(wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX, 1_536);
    support::bury_under_noise(
        &fx,
        support::SCHEDULE_PROJECT,
        wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX,
    );
    support::assert_single_segment_scan(&fx, 1_537, LastPass::Unknown);
    let lookup = wefton_maintenance::ops_schedule::last_completed_pass_at(
        fx.state.store(),
        fx.state.audit(),
        support::SCHEDULE_PROJECT,
    )
    .expect("F30 schedule_unknown_history_reports_history_incomplete: lookup runs");
    assert_eq!(
        lookup,
        LastPass::Unknown,
        "F30 schedule_unknown_history_reports_history_incomplete: truncated history reads unknown"
    );
    let before = support::snapshot(&fx.root);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_unknown_history_reports_history_incomplete: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::HistoryIncomplete,
        "F30 schedule_unknown_history_reports_history_incomplete: outcome"
    );
    assert!(
        outcome.last_pass_at.is_none(),
        "F30 schedule_unknown_history_reports_history_incomplete: no last pass reported"
    );
    assert!(
        outcome.next_due_at.is_none(),
        "F30 schedule_unknown_history_reports_history_incomplete: no next due reported"
    );
    assert!(
        outcome.pass.is_none(),
        "F30 schedule_unknown_history_reports_history_incomplete: no pass result when unknown"
    );
    support::assert_outcome_text(
        &outcome,
        "passHistoryIncomplete",
        "maintenance history incomplete",
        "維護歷史不完整",
        "schedule_unknown_history_reports_history_incomplete",
    );
    support::assert_unchanged(
        &before,
        &fx.root,
        "schedule_unknown_history_reports_history_incomplete",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        1,
        "F30 schedule_unknown_history_reports_history_incomplete: no new pass record"
    );
    record_setup_pass(&fx, &coord, *now.lock().unwrap());
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        2,
        "F30 schedule_unknown_history_reports_history_incomplete: indexed pass heals"
    );
    let healed = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_unknown_history_reports_history_incomplete: healed due-check runs");
    assert_eq!(
        healed.outcome,
        ScheduleOutcome::NotDue,
        "F30 schedule_unknown_history_reports_history_incomplete: indexed pass ends unknown"
    );
    assert!(
        healed.last_pass_at.is_some(),
        "F30 schedule_unknown_history_reports_history_incomplete: healed pass time reported"
    );
}

#[test]
fn schedule_short_history_without_pass_runs() {
    use wefton_feature_ports::maintenance::ScheduleOutcome;
    use wefton_maintenance::ops_schedule::LastPass;
    let fx = support::setup("schedule_short_history_without_pass_runs");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now);
    support::bury_under_noise(&fx, support::SCHEDULE_PROJECT, 10);
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        None,
        "F30 schedule_short_history_without_pass_runs: no index entry"
    );
    let lookup = wefton_maintenance::ops_schedule::last_completed_pass_at(
        fx.state.store(),
        fx.state.audit(),
        support::SCHEDULE_PROJECT,
    )
    .expect("F30 schedule_short_history_without_pass_runs: lookup runs");
    assert_eq!(
        lookup,
        LastPass::NoneInCompleteHistory,
        "F30 schedule_short_history_without_pass_runs: complete history reads none"
    );
    let before = support::pass_count(&fx, support::SCHEDULE_PROJECT);
    let outcome = coord
        .schedule_maintenance(support::SCHEDULE_PROJECT)
        .expect("F30 schedule_short_history_without_pass_runs: due-check runs");
    assert_eq!(
        outcome.outcome,
        ScheduleOutcome::Ran,
        "F30 schedule_short_history_without_pass_runs: outcome"
    );
    assert!(
        outcome.pass.is_some(),
        "F30 schedule_short_history_without_pass_runs: pass summary reported"
    );
    support::assert_outcome_text(
        &outcome,
        "maintenance_ran",
        "maintenance ran",
        "維護已執行",
        "schedule_short_history_without_pass_runs",
    );
    assert_eq!(
        support::pass_count(&fx, support::SCHEDULE_PROJECT),
        before + 1,
        "F30 schedule_short_history_without_pass_runs: exactly one new pass record"
    );
}

#[test]
fn schedule_failed_human_pass_leaves_followup_due() {
    let fx = support::setup("schedule_failed_human_pass_leaves_followup_due");
    let now = Arc::new(std::sync::Mutex::new(SystemTime::now()));
    let coord = support::schedule_coordinator(&fx, now.clone());
    let at = *now.lock().unwrap();
    // No engine is available for worktrees. The attempt must be audited,
    // but neither the durable index nor the audit fallback can call it done.
    let failed = wefton_maintenance::ops_maintenance_steps::run_maintenance(
        &coord,
        None,
        &wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest {
            data_dir: fx.root.clone(),
            project_id: Some(support::SCHEDULE_PROJECT.to_string()),
            actor: "human:operator".to_string(),
            apply_models: false,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            only: Vec::new(),
            now: at,
        },
        &wefton_maintenance::ops_maintenance_steps::default_steps(),
    )
    .unwrap();
    assert!(!failed.ok());
    assert_eq!(
        support::stored_last_pass(&fx, support::SCHEDULE_PROJECT),
        None
    );
    assert_eq!(support::pass_count(&fx, support::SCHEDULE_PROJECT), 1);
    assert_eq!(
        coord
            .schedule_maintenance(support::SCHEDULE_PROJECT)
            .unwrap()
            .outcome,
        wefton_feature_ports::maintenance::ScheduleOutcome::Ran
    );
}

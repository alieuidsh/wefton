#[test]
fn dg_packets_v2_p6_handshake_pause_orders_replacement() {
    let f = Fixture::new();

    let trigger_task = f.make_task(PROJECT, true);
    let trigger_dir =
        f.publish_packet(PROJECT, &trigger_task, "rev-a-p6h", &f.project_dir(PROJECT));
    let pending = f.make_task(PROJECT, true);
    let pending_dir = f.publish_packet(PROJECT, &pending, "rev-b-pending", &f.project_dir(PROJECT));
    let recent = f.make_task(PROJECT, true);
    let recent_dir = f.publish_packet(PROJECT, &recent, "rev-c-recent", &f.project_dir(PROJECT));
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-p6h", &f.project_dir(PROJECT));
    std::fs::write(f.outside.join("secret.txt"), b"do not touch").unwrap();

    let audit_lock = wefton_storage::st_store::acquire_file_lock(
        &f.root.join("audit.log.lock"),
        &wefton_state_ports::store::LockOptions {
            timeout: Duration::from_secs(10),
            stale_after: Duration::from_secs(5),
        },
    )
    .unwrap();
    let mut child = f.spawn_maintenance();

    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while trigger_dir.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("maintenance exited ({status}) before the trigger deletion started");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "trigger deletion never started"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    audit_watch::AuditWatch::new(&f.root).wait(&mut child, true, deadline);

    // All plans were captured before the first delete. Keep terminal state
    // and packet versions fixed while only the task eligibility changes.
    let state = f.state();
    let store = state.project_store(PROJECT).unwrap();
    for (id, key, value) in [
        (
            pending,
            "reviews",
            V::Array(vec![V::Object(BTreeMap::from([(
                "verdict".into(),
                text("PENDING"),
            )]))]),
        ),
        (recent, "updatedAt", text("2099-01-01T00:00:00.000Z")),
    ] {
        let started = std::time::Instant::now();
        store
            .update("tasks", &id, None, &mut |row| {
                row.fields.insert(key.into(), value.clone());
                Ok(None)
            })
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(60));
    }

    assert!(
        child.try_wait().unwrap().is_none(),
        "maintenance finished while the audit lock was held: the run is not paused between plan capture and victim deletion"
    );
    assert!(
        dir.is_dir(),
        "victim deleted while the run was paused: {dir:?}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&f.outside, &dir).unwrap();
    drop(audit_lock);

    let output = child.wait_with_output().unwrap();
    let lines = f.output_lines(&output);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert!(
        pending_dir.is_dir() && f.row_exists("rev-b-pending-1"),
        "{lines:?}"
    );
    assert!(
        recent_dir.is_dir() && f.row_exists("rev-c-recent-1"),
        "{lines:?}"
    );
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert_eq!(part["skipped"], 3, "{lines:?}");
    assert_eq!(part["failed"], 0, "{lines:?}");
    let skipped = part["skippedPackets"].as_array().unwrap();
    assert_eq!(skipped.len(), 3, "{lines:?}");
    assert_eq!(entry_id(&skipped[2]), "rev-p6h-1", "{lines:?}");
    assert_eq!(entry_reason(&skipped[2]), "escape", "{lines:?}");
    assert!(f.row_exists("rev-p6h-1"), "{lines:?}");
    assert!(!f.row_exists("rev-a-p6h-1"), "{lines:?}");
    assert!(!trigger_dir.exists(), "{trigger_dir:?}");
    assert!(
        dir.symlink_metadata().unwrap().file_type().is_symlink(),
        "{dir:?}"
    );
    assert_eq!(
        std::fs::read(f.outside.join("secret.txt")).unwrap(),
        b"do not touch"
    );
}

#[test]
fn dg_packets_v2_dry_run_reports_plan_and_writes_nothing() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-dry", &f.project_dir(PROJECT));

    let (output, lines) = f.maintenance(&["--dry-run"]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["dryRun"], true, "{lines:?}");
    assert_eq!(part["removed"], 1, "{lines:?}");
    let planned = part["planned"].as_array().unwrap();
    assert_eq!(planned.len(), 1, "{lines:?}");
    assert_eq!(entry_id(&planned[0]), "rev-dry-1", "{lines:?}");
    assert!(f.row_exists("rev-dry-1"), "{lines:?}");
    assert!(dir.is_dir(), "{dir:?}");

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["dryRun"], false, "{lines:?}");
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert!(!f.row_exists("rev-dry-1"), "{lines:?}");
    assert!(!dir.exists(), "{dir:?}");
}

#[test]
fn dg_packets_v2_l1_live_lease_keeps_then_release_removes() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-l1", &f.project_dir(PROJECT));
    let service = f.leases();
    let guard = service.take("rev-l1-1").unwrap();
    assert!(
        matches!(service.liveness("rev-l1-1"), ObjectLiveness::Live { .. }),
        "lease must read Live while held"
    );

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 0, "{lines:?}");
    let unowned = part["keptUnowned"].as_array().unwrap();
    assert_eq!(unowned.len(), 1, "{lines:?}");
    assert_eq!(entry_id(&unowned[0]), "rev-l1-1", "{lines:?}");
    assert_eq!(entry_reason(&unowned[0]), "liveness_live", "{lines:?}");
    assert!(f.row_exists("rev-l1-1"), "{lines:?}");
    assert!(dir.is_dir(), "{dir:?}");

    guard.release().unwrap();
    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert!(!f.row_exists("rev-l1-1"), "{lines:?}");
    assert!(!dir.exists(), "{dir:?}");
}

#[test]
fn dg_packets_v2_l2_unknown_lease_keeps_with_reason() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-l2", &f.project_dir(PROJECT));
    std::fs::write(f.lease_file("rev-l2-1"), b"{corrupt").unwrap();

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 0, "{lines:?}");
    let unowned = part["keptUnowned"].as_array().unwrap();
    assert_eq!(unowned.len(), 1, "{lines:?}");
    assert_eq!(entry_id(&unowned[0]), "rev-l2-1", "{lines:?}");
    assert_eq!(entry_reason(&unowned[0]), "liveness_unknown", "{lines:?}");
    assert!(f.row_exists("rev-l2-1"), "{lines:?}");
    assert!(dir.is_dir(), "{dir:?}");
}

#[test]
fn dg_packets_v2_l4_missing_lease_record_proceeds() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-l4", &f.project_dir(PROJECT));
    std::fs::remove_file(f.lease_file("rev-l4-1")).unwrap();
    let lock = f.root.join("object-leases").join("rev-l4-1.lease.lock");
    if lock.exists() {
        std::fs::remove_file(&lock).unwrap();
    }

    let (output, lines) = f.maintenance(&[]);
    assert_eq!(output.status.code(), Some(0), "{lines:?}");
    let part = f.packets_part(&lines);
    assert_eq!(part["ok"], true, "{lines:?}");
    assert_eq!(part["removed"], 1, "{lines:?}");
    assert!(!f.row_exists("rev-l4-1"), "{lines:?}");
    assert!(!dir.exists(), "{dir:?}");
}

#[test]
fn dg_packets_v2_l5_publish_refused_while_lease_live() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let source_dir = f.project_dir(PROJECT).join("src-l5");
    f.file_sources(PROJECT, &task, "rev-l5", &source_dir);

    let service = f.leases();
    let _held = service.take("rev-l5-1").unwrap();

    let failed = wefton_review::review::packet::publish(
        &wefton_review::review::packet::PacketInput::DispatchedTask {
            task_id: task.clone(),
            request_id: "Q".into(),
            report_revision: 2,
            artifact_id: "A".into(),
            review_id: "rev-l5".into(),
            round: 1,
            base_commit: "c0ffee".into(),
            brief_ref: "brief-rev-l5".into(),
            constraints_ref: "cons-rev-l5".into(),
            report_ref: "report-rev-l5".into(),
            prior_finding_refs: vec![],
            fix_scope_ref: None,
        },
        &PlatformDeadline {
            operation_id: "op".into(),
            phase: "packet".into(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        f.scoped(PROJECT).as_ref(),
        &service,
    )
    .expect_err("publish while the lease is held must refuse");
    assert_eq!(failed.code, ErrorCode::IoError);
    assert_eq!(
        failed.details.get("reason"),
        Some(&V::String("lock_reentrant".into()))
    );
    assert!(
        !source_dir.join("packet-rev-l5-1").exists(),
        "no tree may exist after a refused allocate"
    );
    assert!(!f.row_exists("rev-l5-1"));
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

#[test]
fn crmaint05_recovery() {
    let f = Fixture::new();
    let task = f.make_task(PROJECT, true);
    let dir = f.publish_packet(PROJECT, &task, "rev-recover", &f.project_dir(PROJECT));
    let lock = f.root.join("audit.log.lock");
    if lock.is_file() {
        std::fs::remove_file(&lock).unwrap();
    }
    std::fs::create_dir(&lock).unwrap();
    let (output, lines) = f.maintenance(&[]);
    assert!(!output.status.success(), "{lines:?}");
    assert!(!dir.exists(), "{lines:?}");
    std::fs::remove_dir(&lock).unwrap();
    for _ in 0..2 {
        let (output, lines) = f.maintenance(&[]);
        assert!(output.status.success(), "{lines:?}");
        assert!(!f.row_exists("rev-recover-1"), "{lines:?}");
    }
    let events = f.state().audit().read_since(0, &mut |_| {}).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.action == "reverify_delete.deleted")
            .count(),
        1
    );
}

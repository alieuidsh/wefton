use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::audit::{AuditPort, AuditVerifyOptions, sanitize_audit_event};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};

#[test]
fn active_verify_checks_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("資料 dir");
    std::fs::create_dir(&path).expect("directory");
    let log = open_audit_log(AuditLogOptions {
        file: path.join("audit.log"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    log.append(&event, &mut |_| {}).expect("append");
    let options = AuditVerifyOptions {
        active_only: true,
        skip_archive: true,
    };
    let result = log.verify(&options, &mut |_| {}).expect("verify");
    assert!(result.ok);
    assert_eq!(result.count, 1);
    std::fs::write(path.join("audit.log"), b"broken\n").expect("tamper");
    assert!(!log.verify(&options, &mut |_| {}).expect("verification").ok);
}

#[test]
fn dg_audit_a4_unlisted_segment_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 4096,
    });
    let segments = dir.path().join("audit-segments");
    std::fs::create_dir(&segments).expect("segments");
    std::fs::write(segments.join("audit-9-10.log"), b"stray").expect("stray");
    let options = AuditVerifyOptions {
        active_only: false,
        skip_archive: true,
    };
    assert!(log.verify(&options, &mut |_| {}).is_err());
}

#[test]
fn dg_audit_a3_oversized_record_is_refused_without_writing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("audit.log");
    let log = open_audit_log(AuditLogOptions {
        file: path.clone(),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "oversized",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    log.append(&event, &mut |_| {}).expect("initial append");
    let before = std::fs::read(&path).expect("initial bytes");
    let capped = open_audit_log(AuditLogOptions {
        file: path.clone(),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 32,
    });
    let error = capped.append(&event, &mut |_| {}).expect_err("refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("audit_segment_full".into()))
    );
    assert_eq!(std::fs::read(&path).expect("unchanged"), before);
    assert!(!dir.path().join("audit-segments.json").exists());
}

fn rotation_and_pruning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("資料 dir");
    std::fs::create_dir(&path).expect("directory");
    let active = path.join("audit.log");
    let log = open_audit_log(AuditLogOptions {
        file: active.clone(),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    for _ in 0..200 {
        log.append(&event, &mut |_| {}).expect("append");
    }
    let names: Vec<_> = std::fs::read_dir(path.join("audit-segments"))
        .expect("read dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().to_string())
        .filter(|s| s.starts_with("audit-") && s.ends_with(".log"))
        .collect();
    assert!(names.len() >= 2);
    assert!(path.join("audit-segments.json").exists());
    assert!(std::fs::metadata(&active).expect("active").len() <= 4096);
    let options = AuditVerifyOptions {
        active_only: false,
        skip_archive: true,
    };
    assert_eq!(
        log.verify(&options, &mut |_| {}).expect("verify").count,
        200
    );
    let mut read_bytes = 0_u64;
    let appended = log
        .append(&event, &mut |bytes| read_bytes += bytes)
        .expect("bounded append");
    assert_eq!(appended.seq, 201);
    assert!(read_bytes <= 4096);
    let before = std::fs::read(&active).expect("active bytes");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("audit-segments.json")).expect("manifest"))
            .expect("json");
    let segments = manifest["segments"].as_array().expect("segments");
    let expected = segments[0]["name"].as_str().expect("name").to_string();
    let total: u64 = segments
        .iter()
        .map(|segment| segment["bytes"].as_u64().expect("bytes"))
        .sum();
    let cap = total - segments[0]["bytes"].as_u64().expect("bytes");
    let preview = wefton_storage::prune_sealed_segments(
        &log,
        Duration::MAX,
        cap,
        std::time::SystemTime::now(),
        true,
    )
    .expect("preview");
    assert_eq!(preview.removed.as_slice(), std::slice::from_ref(&expected));
    assert_eq!(preview.kept_count, segments.len() - 1);
    for name in &preview.removed {
        assert!(path.join("audit-segments").join(name).exists());
    }
    #[cfg(target_os = "linux")]
    let original_segment = std::fs::read(path.join("audit-segments").join(&expected)).unwrap();
    let actual = wefton_storage::prune_sealed_segments(
        &log,
        Duration::MAX,
        cap,
        std::time::SystemTime::now(),
        false,
    )
    .expect("prune");
    assert_eq!(preview.removed, actual.removed);
    assert_eq!(before, std::fs::read(&active).expect("active"));
    assert!(
        log.verify(&options, &mut |_| {})
            .expect("verify after prune")
            .ok
    );
    #[cfg(target_os = "linux")]
    let staged = {
        // Simulate interruption after persisting the new anchor and
        // renaming the old segment to quarantine, before unlink.
        use wefton_foundation::retention_dir::quarantine_name;
        let manifest_path = path.join("audit-segments.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        manifest["pendingPrune"] = serde_json::json!([&expected]);
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let staged = path.join("audit-segments").join(quarantine_name(&expected));
        std::fs::write(&staged, original_segment).unwrap();
        assert!(log.verify(&options, &mut |_| {}).unwrap().ok);
        staged
    };
    log.append(&event, &mut |_| {}).expect("append after prune");
    #[cfg(target_os = "linux")]
    assert!(!staged.exists(), "append recovered the pending removal");
    assert!(
        log.verify(&options, &mut |_| {})
            .expect("verify appended")
            .ok
    );
}

#[test]
fn dg_audit_a1_rotation() {
    rotation_and_pruning();
}

#[test]
fn dg_audit_a5_pruning() {
    rotation_and_pruning();
}

#[test]
fn dg_audit_a8_unicode_path() {
    rotation_and_pruning();
}

fn seal_crash(listed: bool) {
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("audit.log");
        let log = open_audit_log(AuditLogOptions {
            file: path.clone(),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: 4096,
        });
        let event = sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .expect("event");
        let first = log.append(&event, &mut |_| {}).expect("first");
        if listed {
            for _ in 0..20 {
                log.append(&event, &mut |_| {}).expect("fill");
            }
            let bytes = std::fs::read(&path).expect("active");
            assert!(!bytes.is_empty());
            let last = log
                .read_tail(1, &mut |_| {})
                .expect("tail")
                .pop()
                .expect("record");
            let first_seq = std::str::from_utf8(&bytes)
                .expect("utf8")
                .lines()
                .next()
                .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .and_then(|v| v["seq"].as_u64())
                .expect("seq");
            let manifest_path = dir.path().join("audit-segments.json");
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest"))
                    .expect("json");
            let name = format!("audit-{first_seq}-{}.log", last.seq);
            std::fs::rename(&path, dir.path().join("audit-segments").join(&name)).expect("rename");
            manifest["segments"].as_array_mut().expect("segments").push(serde_json::json!({"name":name,"firstSeq":first_seq,"lastSeq":last.seq,"lastHash":last.hash,"bytes":bytes.len(),"sealedAt":0}));
            std::fs::write(
                manifest_path,
                serde_json::to_vec(&manifest).expect("encode"),
            )
            .expect("manifest");
            assert_eq!(
                log.append(&event, &mut |_| {}).expect("append").seq,
                last.seq + 1
            );
        } else {
            std::fs::create_dir(dir.path().join("audit-segments")).expect("segments");
            std::fs::rename(&path, dir.path().join("audit-segments/audit-1-1.log"))
                .expect("rename");
            assert_eq!(
                log.append(&event, &mut |_| {}).expect("append").seq,
                first.seq + 1
            );
        }
        let result = log
            .verify(
                &AuditVerifyOptions {
                    active_only: false,
                    skip_archive: true,
                },
                &mut |_| {},
            )
            .expect("verify");
        assert!(result.ok);
        assert!(dir.path().join("audit-segments.json").exists());
        assert_eq!(result.count, if listed { 22 } else { 2 });
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join("audit-segments.json")).expect("manifest"),
        )
        .expect("json");
        assert!(
            manifest["segments"]
                .as_array()
                .expect("segments")
                .iter()
                .any(|entry| entry["firstSeq"] == 1)
        );
    }
}

#[test]
fn dg_audit_a10_unlisted_seal_recovery() {
    seal_crash(false);
}

#[test]
fn dg_audit_a11_missing_active_recovery() {
    seal_crash(true);
}

#[test]
fn dg_audit_a2_sealed_tamper_reports_sequence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    for _ in 0..200 {
        log.append(&event, &mut |_| {}).expect("append");
    }
    let options = AuditVerifyOptions {
        active_only: false,
        skip_archive: true,
    };
    assert_eq!(
        log.verify(&options, &mut |_| {}).expect("verify").count,
        200
    );
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("audit-segments.json")).expect("manifest"),
    )
    .expect("json");
    let segment = dir
        .path()
        .join("audit-segments")
        .join(manifest["segments"][0]["name"].as_str().expect("name"));
    let mut bytes = std::fs::read(&segment).expect("segment");
    let position = bytes.windows(5).position(|w| w == b"human").expect("actor");
    bytes[position] = b'H';
    std::fs::write(segment, bytes).expect("tamper");
    let result = log.verify(&options, &mut |_| {}).expect("verify");
    assert!(!result.ok);
    assert_eq!(result.broken_at, Some(1));
}

#[test]
fn dg_audit_a7_concurrent_handles_preserve_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let options = AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(20),
        max_segment_bytes: 4096,
    };
    let mut threads = Vec::new();
    for _ in 0..2 {
        let options = options.clone();
        threads.push(std::thread::spawn(move || {
            let log = open_audit_log(options);
            let event = sanitize_audit_event(
                "human",
                "test",
                &JsonValue::Null,
                &JsonValue::Null,
                &JsonValue::Null,
                &wefton_foundation::redact::held_value_registry(),
            )
            .expect("event");
            for _ in 0..100 {
                log.append(&event, &mut |_| {}).expect("append");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("thread");
    }
    let log = open_audit_log(options);
    let result = log
        .verify(
            &AuditVerifyOptions {
                active_only: false,
                skip_archive: true,
            },
            &mut |_| {},
        )
        .expect("verify");
    assert!(result.ok);
    assert_eq!(result.count, 200);
}

#[test]
fn dg_audit_a6_age_prunes_only_old_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    for _ in 0..100 {
        log.append(&event, &mut |_| {}).expect("append");
    }
    let manifest_path = dir.path().join("audit-segments.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest")).expect("json");
    let segments = manifest["segments"].as_array_mut().expect("segments");
    assert!(segments.len() > 1);
    let first = segments[0]["name"].as_str().expect("name").to_string();
    for (i, item) in segments.iter_mut().enumerate() {
        item["sealedAt"] = serde_json::json!(if i == 0 { 10 } else { 100 });
        item["sealedAtNanos"] = serde_json::json!(if i == 0 { 500_000_000 } else { 0 });
    }
    std::fs::write(
        manifest_path,
        serde_json::to_vec(&manifest).expect("encode"),
    )
    .expect("write");
    let boundary = std::time::UNIX_EPOCH + Duration::from_millis(60_500);
    let preview = wefton_storage::prune_sealed_segments(
        &log,
        Duration::from_secs(50),
        u64::MAX,
        boundary,
        true,
    )
    .expect("boundary");
    assert!(preview.removed.is_empty());

    let preview = wefton_storage::prune_sealed_segments(
        &log,
        Duration::from_secs(50),
        u64::MAX,
        boundary + Duration::from_nanos(100),
        true,
    )
    .expect("past boundary");
    assert_eq!(preview.removed, vec![first.clone()]);
    let report = wefton_storage::prune_sealed_segments(
        &log,
        Duration::from_secs(50),
        u64::MAX,
        std::time::UNIX_EPOCH + Duration::from_secs(120),
        false,
    )
    .expect("prune");
    assert_eq!(report.removed, vec![first]);
    assert!(report.kept_count > 0);
    assert!(
        log.verify(
            &AuditVerifyOptions {
                active_only: false,
                skip_archive: true
            },
            &mut |_| {}
        )
        .expect("verify")
        .ok
    );
}

#[test]
fn pruning_interrupted_after_manifest_recovers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    for _ in 0..40 {
        log.append(&event, &mut |_| {}).expect("append");
    }
    let manifest_path = dir.path().join("audit-segments.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest")).expect("json");
    let removed = manifest["segments"]
        .as_array_mut()
        .expect("segments")
        .remove(0);
    let name = removed["name"].as_str().expect("name").to_string();
    manifest["prunedThroughSeq"] = removed["lastSeq"].clone();
    manifest["anchorHash"] = removed["lastHash"].clone();
    manifest["pendingPrune"] = serde_json::json!([name]);
    std::fs::write(
        manifest_path,
        serde_json::to_vec(&manifest).expect("encode"),
    )
    .expect("write");
    assert!(dir.path().join("audit-segments").join(&name).exists());
    log.append(&event, &mut |_| {}).expect("recover and append");
    assert!(!dir.path().join("audit-segments").join(name).exists());
    assert!(
        log.verify(
            &AuditVerifyOptions {
                active_only: false,
                skip_archive: true
            },
            &mut |_| {}
        )
        .expect("verify")
        .ok
    );
}

#[test]
fn stale_manifest_tmp_does_not_block_recovery() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 4096,
    });
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    for _ in 0..40 {
        log.append(&event, &mut |_| {}).expect("append");
    }
    drop(log);
    let manifest_path = dir.path().join("audit-segments.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest")).expect("json");
    let removed = manifest["segments"]
        .as_array_mut()
        .expect("segments")
        .remove(0);
    let name = removed["name"].as_str().expect("name").to_string();
    manifest["prunedThroughSeq"] = removed["lastSeq"].clone();
    manifest["anchorHash"] = removed["lastHash"].clone();
    manifest["pendingPrune"] = serde_json::json!([name]);
    std::fs::write(
        &manifest_path,
        serde_json::to_string(&manifest).expect("json"),
    )
    .expect("write");
    std::fs::write(dir.path().join("audit-segments.json.tmp"), b"stale").expect("stale tmp");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 4096,
    });
    log.append(&event, &mut |_| {})
        .expect("append past a stale manifest tmp");
    assert!(
        log.verify(
            &AuditVerifyOptions {
                active_only: false,
                skip_archive: true
            },
            &mut |_| {}
        )
        .expect("verify")
        .ok
    );
}

#[test]
fn root_stray_segment_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = open_audit_log(AuditLogOptions {
        file: dir.path().join("audit.log"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 4096,
    });
    std::fs::write(dir.path().join("audit-9-10.log"), b"stray").expect("stray");
    let event = sanitize_audit_event(
        "human",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("event");
    assert!(log.append(&event, &mut |_| {}).is_err());
}

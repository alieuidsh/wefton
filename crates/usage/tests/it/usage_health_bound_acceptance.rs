//! ACCEPTANCE:

use std::time::Duration;

use wefton_foundation::core_error::{ErrorCode, JsonValue};

use crate::u_c4_usage_d_health::health_fakes::{
    HEALTH_COLLECTION, JsonObjExt, PROJECT, bind, binding_status, entry_str, episode_keys,
    failure_read, fill_slots, fixture_now, fixture_number, harness, is_tombstone,
    mark_slot_delivered_closed, max_slot_no, overflow_suppressed, parts, row_counts,
    seed_watermarks_at_boundary, slot_entries, success_read, time_json, tombstone_slot,
    watermark_retained,
};
use wefton_usage::health::{candidate_store_cap, health_episodes, record_attempt};
use wefton_usage_rules::read_parse::{ReadFailureReason, ReadStage};

macro_rules! assert_row_bound {
    ($store:expr) => {{
        let cap = candidate_store_cap() as usize;
        let (slots, tombstones, bindings, episodes) = row_counts($store);
        assert!(
            bindings <= cap,
            "binding statuses {bindings} exceed cap {cap}"
        );
        assert!(
            tombstones <= cap,
            "tombstones {tombstones} exceed cap {cap}"
        );
        assert!(
            slots <= 2 * cap,
            "stored slots {slots} exceed 2*cap {}",
            2 * cap
        );
        assert!(episodes <= cap, "episodes {episodes} exceed cap {cap}");
        assert!(
            slots + bindings + episodes <= 4 * cap,
            "stored entries exceed 4*cap"
        );
    }};
}

#[test]
fn usage_health_bound_backpressure_statuses() {
    let (health, store, _) = harness();
    let cap = candidate_store_cap() as usize;
    fill_slots(&health, &store, cap, "pending", true);
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let reject = |i| {
        let binding = bind(&format!("bind-bound-{i}"), "openai.codex");
        assert!(
            record_attempt(&health, &binding, &read, fixture_now())
                .unwrap()
                .is_none()
        );
        assert!(binding_status(&store, &binding.opaque_source_binding).is_some());
        assert!(
            store
                .get_record(
                    "usage-health-bindings",
                    &format!("{PROJECT}\u{1f}{}", binding.opaque_source_binding),
                )
                .is_none()
        );
    };
    reject(0);
    assert_eq!(overflow_suppressed(&store), 1);
    assert_row_bound!(&store);
    let checkpoint = (cap + 86) as u64;
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        fields
            .get_mut("overflow")
            .and_then(JsonObjExt::as_object_mut)
            .expect("overflow from the first rejection")
            .insert("suppressed".into(), fixture_number(checkpoint));
    });
    assert_eq!(overflow_suppressed(&store), checkpoint);
    reject(cap + 86);
    assert_eq!(overflow_suppressed(&store), checkpoint + 1);
    reject(cap + 87);
    assert!(binding_status(&store, &format!("bind-bound-{}", cap + 86)).is_none());
    let entries = slot_entries(&store);
    assert_eq!(
        entries.iter().filter(|entry| !is_tombstone(entry)).count(),
        cap
    );
    assert_eq!(overflow_suppressed(&store), (cap + 88) as u64);
    assert!(binding_status(&store, &format!("bind-bound-{}", cap + 87)).is_some());
    assert!(binding_status(&store, "bind-bound-0").is_none());
    assert_row_bound!(&store);
}

#[test]
fn usage_health_bound_success_statuses() {
    let (health, store, _) = harness();
    let cap = candidate_store_cap() as usize;
    for i in 0..(cap + 88) {
        let binding = bind(&format!("bind-ok-{i}"), "openai.codex");
        assert!(
            record_attempt(&health, &binding, &success_read(), fixture_now())
                .unwrap()
                .is_none()
        );
    }
    assert!(binding_status(&store, &format!("bind-ok-{}", cap + 87)).is_some());
    assert_row_bound!(&store);
}

#[test]
fn usage_health_bound_tombstones_compact() {
    let (health, store, _) = harness();
    let cap = candidate_store_cap() as usize;
    fill_slots(&health, &store, cap, "delivered", false);
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let now = fixture_now();
    let admit = |i| {
        let binding = bind(&format!("bind-cycle-{i}"), "openai.codex");
        let admitted = record_attempt(&health, &binding, &read, now).unwrap();
        assert!(
            admitted.is_some(),
            "cycle {i} must be admitted after compaction"
        );
        mark_slot_delivered_closed(&store, max_slot_no(&store), now, now, false);
    };
    admit(0);
    let (older, first_tied, second_tied) = seed_watermarks_at_boundary(&store, now);
    assert_eq!(row_counts(&store).1, cap - 1);
    admit(cap - 1);
    assert_eq!(row_counts(&store).1, cap);
    assert!(watermark_retained(&store, older));
    admit(cap);
    assert_row_bound!(&store);
    assert!(!watermark_retained(&store, older));
    assert!(watermark_retained(&store, first_tied));
    admit(cap + 1);
    assert!(!watermark_retained(&store, first_tied));
    assert!(watermark_retained(&store, second_tied));
    let entries = slot_entries(&store);
    assert_eq!(
        entries.iter().filter(|entry| !is_tombstone(entry)).count(),
        cap
    );
    assert!(entries.iter().filter(|entry| is_tombstone(entry)).count() > 0);
    assert_row_bound!(&store);
}

#[test]
fn rv_health_bound_retains_recent_success() {
    let (health, store, _) = harness();
    let base = fixture_now();
    for i in 0..511 {
        let binding = bind(&format!("bind-other-{i}"), "openai.codex");
        let at = base + Duration::from_secs(i as u64 + 1);
        assert!(
            record_attempt(&health, &binding, &success_read(), at)
                .unwrap()
                .is_none()
        );
    }
    let target = bind("bind-target", "openai.codex");
    let failure = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let opened_at = base + Duration::from_secs(600);
    assert!(
        record_attempt(&health, &target, &failure, opened_at)
            .unwrap()
            .is_some()
    );
    let succeeded = base + Duration::from_secs(700);
    assert!(
        record_attempt(&health, &target, &success_read(), succeeded)
            .unwrap()
            .is_none()
    );
    let unrelated = bind("bind-unseen", "openai.codex");
    let unrelated_at = base + Duration::from_secs(800);
    assert!(
        record_attempt(&health, &unrelated, &success_read(), unrelated_at)
            .unwrap()
            .is_none()
    );
    let timeout = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let recurred_at = base + Duration::from_secs(900);
    let candidate = record_attempt(&health, &target, &timeout, recurred_at)
        .unwrap()
        .expect("recurrence candidate");
    assert!(candidate.body.contains("cache cache"), "{}", candidate.body);
    let health_view = candidate
        .evidence_snapshot
        .binding_health
        .as_ref()
        .expect("binding health");
    assert_eq!(health_view.last_success_at, Some(succeeded));
    let status = binding_status(&store, "bind-target").expect("target status");
    assert_eq!(status.get("last_success_at"), Some(&time_json(succeeded)));
    assert_row_bound!(&store);
}

#[test]
fn usage_health_bound_success_survives_unrelated_and_restart() {
    let (store, state, agents) = parts();
    let health = health_episodes(state.clone(), agents.clone());
    let base = fixture_now();
    let target = bind("bind-keep", "openai.codex");
    assert!(
        record_attempt(&health, &target, &success_read(), base)
            .unwrap()
            .is_none()
    );
    for i in 0..600 {
        let binding = bind(&format!("bind-noise-{i}"), "openai.codex");
        let at = base + Duration::from_secs(i as u64 + 1);
        assert!(
            record_attempt(&health, &binding, &success_read(), at)
                .unwrap()
                .is_none()
        );
    }
    let restarted = health_episodes(state, agents);
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let at = base + Duration::from_secs(1000);
    let candidate = record_attempt(&restarted, &target, &read, at)
        .unwrap()
        .expect("candidate after restart");
    assert!(candidate.body.contains("cache cache"), "{}", candidate.body);
    let health_view = candidate
        .evidence_snapshot
        .binding_health
        .as_ref()
        .expect("binding health");
    assert_eq!(health_view.last_success_at, Some(base));
    let status = binding_status(&store, "bind-keep").expect("kept status");
    assert_eq!(status.get("last_success_at"), Some(&time_json(base)));
    assert_eq!(entry_str(&status, "status").as_deref(), Some("failed"));
}

#[test]
fn usage_health_bound_watermark_retirement_keeps_dedup() {
    let (health, store, _) = harness();
    let cap = candidate_store_cap() as usize;
    let target = bind("bind-open", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let now = fixture_now();
    fill_slots(&health, &store, cap - 1, "delivered", false);
    let opened = record_attempt(&health, &target, &read, now)
        .unwrap()
        .expect("protected episode");
    let protected_slot = max_slot_no(&store);
    tombstone_slot(&store, protected_slot, true);
    let recurrent = bind(&format!("bind-fill-{}", cap - 2), "openai.codex");
    record_attempt(&health, &recurrent, &success_read(), now).unwrap();
    let admit = |binding| {
        let admitted = record_attempt(&health, &binding, &read, now).unwrap();
        assert!(admitted.is_some(), "cycle must be admitted");
        mark_slot_delivered_closed(&store, max_slot_no(&store), now, now, false);
    };
    admit(recurrent);
    admit(bind("bind-spin-first", "openai.codex"));
    let (older, first_tied, _) = seed_watermarks_at_boundary(&store, now);
    assert_eq!(row_counts(&store).1, cap);
    admit(bind("bind-spin-boundary", "openai.codex"));
    assert!(!watermark_retained(&store, older));
    assert!(watermark_retained(&store, first_tied));
    assert!(watermark_retained(&store, protected_slot));
    assert!(
        episode_keys(&store).contains(&"bind-open\0credential_access".to_string()),
        "open episode index must survive watermark retirement"
    );
    assert!(
        record_attempt(&health, &target, &read, fixture_now())
            .unwrap()
            .is_none(),
        "repeat must stay suppressed by the open episode"
    );
    let status = binding_status(&store, "bind-open").expect("protected binding authority");
    assert_eq!(
        entry_str(&status, "failure_episode_id"),
        opened
            .evidence_snapshot
            .binding_health
            .unwrap()
            .failure_episode_id
    );
    assert_row_bound!(&store);
    let entries = slot_entries(&store);
    assert!(
        entries.iter().filter(|entry| is_tombstone(entry)).count()
            <= candidate_store_cap() as usize
    );
}

#[test]
fn usage_health_bound_uses_real_global_store() {
    let dir = tempfile::tempdir().unwrap();
    let health = crate::u_c4_usage_d_health::health_fakes::file_health(dir.path());
    let binding = bind("bind-file-store", "openai.codex");
    let at = fixture_now();
    assert!(
        record_attempt(&health, &binding, &success_read(), at)
            .unwrap()
            .is_none()
    );
    let restarted = crate::u_c4_usage_d_health::health_fakes::file_health(dir.path());
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let candidate = record_attempt(&restarted, &binding, &read, at + Duration::from_secs(1))
        .unwrap()
        .expect("candidate from the real store");
    assert!(candidate.body.contains("cache cache"), "{}", candidate.body);
    assert_eq!(
        candidate
            .evidence_snapshot
            .binding_health
            .unwrap()
            .last_success_at,
        Some(at)
    );
}

#[test]
fn usage_health_bound_retirement_preserves_pending_during_expiry() {
    let (health, store, _) = harness();
    let now = fixture_now();
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    for name in ["expired-a", "expired-b", "keep-pending"] {
        let binding = bind(name, "openai.codex");
        assert!(
            record_attempt(&health, &binding, &read, now)
                .unwrap()
                .is_some()
        );
    }
    let ended = now - Duration::from_secs(48 * 3600);
    for slot in [1, 2] {
        mark_slot_delivered_closed(&store, slot, ended, ended, false);
    }
    let cap = candidate_store_cap();
    store.patch_fields(
        crate::u_c4_usage_d_health::health_fakes::HEALTH_COLLECTION,
        crate::u_c4_usage_d_health::health_fakes::PROJECT,
        |fields| {
            let Some(JsonValue::Array(live)) = fields.get_mut("slots") else {
                panic!("missing live candidates");
            };
            let mut watermarks = Vec::new();
            for slot in 4..4 + cap {
                let mut row = live[0].clone();
                let JsonValue::Object(fields) = &mut row else {
                    panic!("missing candidate object");
                };
                fields.insert("slot".into(), fixture_number(slot));
                fields.insert("tombstone".into(), JsonValue::Bool(true));
                fields.insert("materialized".into(), JsonValue::Bool(false));
                fields.insert("failure_episode_id".into(), JsonValue::Null);
                watermarks.push(row);
            }
            watermarks.append(live);
            *live = watermarks;
            fields.insert("next_slot".into(), fixture_number(cap + 4));
        },
    );
    assert!(
        record_attempt(&health, &bind("new-arrival", "openai.codex"), &read, now)
            .unwrap()
            .is_some()
    );
    let live = slot_entries(&store)
        .into_iter()
        .filter(|entry| !is_tombstone(entry))
        .filter_map(|entry| entry_str(&entry, "source_binding"))
        .collect::<Vec<_>>();
    assert_eq!(live, ["keep-pending", "new-arrival"]);
    assert_row_bound!(&store);
}

#[test]
fn rv_fix1_authority_and_project_commit_atomically() {
    let (health, store, _) = harness();
    let base = fixture_now();
    let target = bind("bind-atomic", "openai.codex");
    assert!(
        record_attempt(&health, &target, &success_read(), base)
            .unwrap()
            .is_none()
    );
    store.race_next_get(false);
    let error = record_attempt(
        &health,
        &target,
        &success_read(),
        base + Duration::from_secs(1),
    )
    .expect_err("project conflict must fail the attempt");
    assert_eq!(error.code, ErrorCode::Conflict);
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let candidate = record_attempt(&health, &target, &read, base + Duration::from_secs(2))
        .unwrap()
        .expect("recurrence candidate");
    assert!(candidate.body.contains("cache cache"), "{}", candidate.body);
    assert_eq!(
        candidate
            .evidence_snapshot
            .binding_health
            .as_ref()
            .expect("binding health")
            .last_success_at,
        Some(base)
    );
    let status = binding_status(&store, "bind-atomic").expect("target status");
    assert_eq!(status.get("last_success_at"), Some(&time_json(base)));
}

#[test]
fn rv_fix1_legacy_row_rejection_keeps_newer_authority() {
    let (health, store, _) = harness();
    let base = fixture_now();
    let target = bind("bind-legacy", "openai.codex");
    let newer = base + Duration::from_secs(1);
    record_attempt(&health, &target, &success_read(), newer).unwrap();
    let mut legacy_status = binding_status(&store, "bind-legacy").expect("seeded authority");
    legacy_status.insert("observed_at".into(), time_json(base));
    legacy_status.insert("last_success_at".into(), time_json(base));
    let supported = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap().fields;
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        fields.remove("schema_version");
        fields.remove("migration");
        fields.insert(
            "bindings".into(),
            JsonValue::Object([("bind-legacy".into(), JsonValue::Object(legacy_status))].into()),
        );
    });
    let authority_id = format!("{PROJECT}\u{1f}bind-legacy");
    let authority = store.get_record("usage-health-bindings", &authority_id);
    let legacy = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap();
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    for binding in [&bind("bind-unrelated", "openai.codex"), &target] {
        let error = record_attempt(&health, binding, &read, newer)
            .expect_err("unversioned legacy row must not be admitted or migrated");
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert!(
            error
                .message
                .contains("usage health project schema version")
        );
        assert!(
            error
                .message
                .contains("delete the pre-release usage health data"),
            "{}",
            error.message
        );
        assert_eq!(
            store.get_record(HEALTH_COLLECTION, PROJECT),
            Some(legacy.clone())
        );
        assert_eq!(
            store.get_record("usage-health-bindings", &authority_id),
            authority
        );
    }
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| *fields = supported);
    record_attempt(&health, &target, &success_read(), base).unwrap();
    let candidate = record_attempt(&health, &target, &read, newer + Duration::from_secs(1))
        .unwrap()
        .expect("supported row still has the keyed success");
    assert!(candidate.body.contains("cache cache"));
    assert_eq!(
        candidate
            .evidence_snapshot
            .binding_health
            .unwrap()
            .last_success_at,
        Some(newer)
    );
    let status = binding_status(&store, "bind-legacy").expect("retained status");
    assert_eq!(status.get("last_success_at"), Some(&time_json(newer)));
}

#[test]
fn rv_fix2_legacy_episode_indexes_rejected_without_rewrite() {
    let (health, store, _) = harness();
    let cap = candidate_store_cap();
    let now = fixture_now();
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let binding = bind("bind-live", "openai.codex");
    record_attempt(&health, &binding, &read, now).unwrap();
    for schema in [
        None,
        Some(fixture_number(0)),
        Some(fixture_number(2)),
        Some(JsonValue::String("1".into())),
        Some(fixture_number(1)),
    ] {
        let current = schema == Some(fixture_number(1));
        store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
            fields.remove("migration");
            if let Some(schema) = schema {
                fields.insert("schema_version".into(), schema);
            } else {
                fields.remove("schema_version");
            }
            let episodes = fields
                .get_mut("episodes")
                .and_then(JsonObjExt::as_object_mut)
                .expect("episode index");
            let template = episodes.get("bind-live\0timeout").unwrap().clone();
            for i in 0..cap {
                let mut orphan = template.clone();
                let row = orphan.as_object_mut().unwrap();
                row.insert("slot".into(), fixture_number(i + 2));
                row.insert(
                    "failure_episode_id".into(),
                    JsonValue::String(format!("hep-orphan-{i}")),
                );
                episodes.insert(format!("bind-orphan-{i}\0timeout"), orphan);
            }
        });
        assert_eq!(row_counts(&store).3, cap as usize + 1);
        let before = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap();
        for target in [&binding, &bind("bind-orphan-0", "openai.codex")] {
            let error = record_attempt(&health, target, &success_read(), now)
                .expect_err("oversized episode index must not survive a successful write");
            assert_eq!(error.code, ErrorCode::IntegrityFailure);
            let expected = if current {
                "usage health project row exceeds candidate store cap"
            } else {
                "usage health project schema version"
            };
            assert!(error.message.contains(expected), "{}", error.message);
            assert_eq!(
                store.get_record(HEALTH_COLLECTION, PROJECT),
                Some(before.clone())
            );
        }
    }
}

#[test]
fn usage_health_bound_store_without_batch_fails_closed() {
    let (health, store, _) = harness();
    let base = fixture_now();
    let target = bind("bind-no-batch", "openai.codex");
    record_attempt(&health, &target, &success_read(), base).unwrap();
    let project_before = store.get_record(HEALTH_COLLECTION, PROJECT);
    let authority_before = store.get_record(
        "usage-health-bindings",
        &format!("{PROJECT}\u{1f}bind-no-batch"),
    );
    store.set_unsupported_batch(true);
    let error = record_attempt(
        &health,
        &target,
        &success_read(),
        base + Duration::from_secs(1),
    )
    .expect_err("a store without atomic batch support must fail closed");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(store.get_record(HEALTH_COLLECTION, PROJECT), project_before);
    assert_eq!(
        store.get_record(
            "usage-health-bindings",
            &format!("{PROJECT}\u{1f}bind-no-batch")
        ),
        authority_before
    );
}

#[test]
fn usage_health_bound_sqlite_rejects_entire_stale_project_batch() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::store::{AuditedChange, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    let dir = tempfile::tempdir().unwrap();
    let health = crate::u_c4_usage_d_health::health_fakes::file_health(dir.path());
    let binding = bind("bind-sqlite-atomic", "openai.codex");
    let now = fixture_now();
    record_attempt(&health, &binding, &success_read(), now).unwrap();
    let options = FileStoreOptions {
        dir: dir.path().into(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    };
    let store = open_file_store(options.clone());
    let authority_id = format!(
        "{}\u{1f}{}",
        binding.project_id, binding.opaque_source_binding
    );
    let authority = store
        .get("usage-health-bindings", &authority_id)
        .unwrap()
        .expect("persisted authority");
    let project = store
        .get("usage_health", &binding.project_id)
        .unwrap()
        .expect("persisted project");
    let mut newer = authority.clone();
    newer.fields.insert(
        "last_success_at".into(),
        time_json(now + Duration::from_secs(1)),
    );
    let mut stale = project.clone();
    stale.version += 1;
    stale
        .fields
        .insert("schema_version".into(), JsonValue::Null);
    let error = store
        .commit_batch(&[
            AuditedChange::Replace {
                collection: "usage-health-bindings".into(),
                record: newer,
            },
            AuditedChange::Replace {
                collection: "usage_health".into(),
                record: stale,
            },
        ])
        .expect_err("stale project must roll back the authority change");
    assert_eq!(error.code, ErrorCode::Conflict);
    let reopened = open_file_store(options);
    assert_eq!(
        reopened
            .get("usage-health-bindings", &authority_id)
            .unwrap(),
        Some(authority)
    );
    assert_eq!(
        reopened.get("usage_health", &binding.project_id).unwrap(),
        Some(project)
    );
}

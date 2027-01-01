#[path = "common/health_fakes.rs"]
pub(crate) mod health_fakes;

use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

use health_fakes::{
    HEALTH_COLLECTION, JsonObjExt, MemStore, PROJECT, bind, binding_status, compacted_count,
    entry_str, entry_u64, episode_id, episode_keys, failure_read, fill_slots, fixture_now, harness,
    is_tombstone, key_matches, mark_slot_delivered_closed, max_slot_no, overflow_last,
    overflow_suppressed, parts, slot_count, slot_entries, success_read, time_json, tombstone_slot,
    visible_cap_counts, visible_reason,
};
use wefton_contracts::usage_outcome_records::{
    NoticeDestinationRole, UsageNoticeKey, UsageNoticeKind,
};
use wefton_feature_ports::usage_reading::ReadHealth;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_usage::health::{
    HealthEpisodes, NextAction, RequiredActor, aliases_accounting_notice,
    candidate_retention_hours, candidate_store_cap, health_episodes, reason_action, record_attempt,
    record_attempt_with_ticket, retry_command,
};
use wefton_usage_rules::read_parse::{ReadFailureReason, ReadStage};

#[test]
fn s166_reason_action_credential_access() {
    let action = reason_action(ReadFailureReason::CredentialAccess);
    assert_eq!(action.action, NextAction::RepairUnknown);
    assert_eq!(action.actor, RequiredActor::Isolation);
}

#[test]
fn s166_reason_action_read_failure() {
    let action = reason_action(ReadFailureReason::ReadFailure);
    assert_eq!(action.action, NextAction::RetryUsageCheck);
    assert_eq!(action.actor, RequiredActor::Leader);
}

#[test]
fn s166_reason_action_timeout() {
    let action = reason_action(ReadFailureReason::Timeout);
    assert_eq!(action.action, NextAction::RetryUsageCheck);
    assert_eq!(action.actor, RequiredActor::Leader);
}

#[test]
fn s166_reason_action_parse_failure() {
    let action = reason_action(ReadFailureReason::ParseFailure);
    assert_eq!(action.action, NextAction::RepairUnknown);
    assert_eq!(action.actor, RequiredActor::ReaderResearch);
}

#[test]
fn s166_reason_action_no_data() {
    let action = reason_action(ReadFailureReason::NoData);
    assert_eq!(action.action, NextAction::RetryUsageCheck);
    assert_eq!(action.actor, RequiredActor::Leader);
}

#[test]
fn s166_reason_action_unsupported() {
    let action = reason_action(ReadFailureReason::Unsupported);
    assert_eq!(action.action, NextAction::ReaderResearch);
    assert_eq!(action.actor, RequiredActor::ReaderResearch);
}

#[test]
fn s166_reason_action_unverified() {
    let action = reason_action(ReadFailureReason::Unverified);
    assert_eq!(action.action, NextAction::ReaderResearch);
    assert_eq!(action.actor, RequiredActor::ReaderResearch);
}

#[test]
fn s166_retry_command_exact_text() {
    assert_eq!(
        retry_command("proj-s16a-fixture", "agent:lead-1"),
        "wefton usage status --project proj-s16a-fixture --actor agent:lead-1"
    );
}

#[test]
fn edge_retry_command_empty_project_embeds_text() {
    assert_eq!(
        retry_command("", "agent:lead-1"),
        "wefton usage status --project '' --actor agent:lead-1"
    );
}

#[test]
fn s166_candidate_store_cap_is_512() {
    assert_eq!(candidate_store_cap(), 512);
}

#[test]
fn s166_candidate_retention_is_24_hours() {
    assert_eq!(candidate_retention_hours(), 24);
}

#[test]
fn edge_aliases_empty_binding_returns_false() {
    assert!(!aliases("", "credential_access", "ep-1"));
}

#[test]
fn edge_aliases_whitespace_reason_returns_false() {
    assert!(!aliases("bind-codex-a", " \t", "ep-1"));
}

#[test]
fn edge_aliases_non_ascii_episode_returns_false() {
    assert!(!aliases("bind-codex-a", "credential_access", "ep-λ"));
}

#[test]
fn edge_retry_command_whitespace_project_embeds_text() {
    assert_eq!(
        retry_command(" \t", "agent:lead-1"),
        "wefton usage status --project \"$(printf ' \\011')\" --actor agent:lead-1"
    );
}

#[test]
fn edge_aliases_whitespace_binding_returns_false() {
    assert!(!aliases(" \t", "credential_access", "ep-1"));
}

#[test]
fn edge_aliases_negative_binding_returns_false() {
    assert!(!aliases("-neg", "credential_access", "ep-1"));
}

#[test]
fn edge_aliases_non_ascii_binding_returns_false() {
    assert!(!aliases("bind-λ", "credential_access", "ep-1"));
}

#[test]
fn edge_aliases_empty_reason_returns_false() {
    assert!(!aliases("bind-codex-a", "", "ep-1"));
}

#[test]
fn edge_aliases_negative_reason_returns_false() {
    assert!(!aliases("bind-codex-a", "-neg", "ep-1"));
}

#[test]
fn edge_aliases_non_ascii_reason_returns_false() {
    assert!(!aliases("bind-codex-a", "crédential", "ep-1"));
}

#[test]
fn edge_aliases_empty_episode_returns_false() {
    assert!(!aliases("bind-codex-a", "credential_access", ""));
}

#[test]
fn edge_aliases_whitespace_episode_returns_false() {
    assert!(!aliases("bind-codex-a", "credential_access", " \t"));
}

#[test]
fn edge_aliases_negative_episode_returns_false() {
    assert!(!aliases("bind-codex-a", "credential_access", "-ep"));
}

#[test]
fn edge_retry_command_negative_project_embeds_text() {
    assert_eq!(
        retry_command("-p", "agent:lead-1"),
        "wefton usage status --project=-p --actor agent:lead-1"
    );
}

#[test]
fn edge_retry_command_non_ascii_project_embeds_text() {
    assert_eq!(
        retry_command("proj-λ", "agent:lead-1"),
        "wefton usage status --project 'proj-λ' --actor agent:lead-1"
    );
}

#[test]
fn edge_retry_command_actor_embeds_text() {
    assert_eq!(
        retry_command("proj-s16a-fixture", "agent:lead-1"),
        "wefton usage status --project proj-s16a-fixture --actor agent:lead-1"
    );
}

#[test]
fn edge_retry_command_empty_actor_embeds_text() {
    assert_eq!(
        retry_command("proj-s16a-fixture", ""),
        "wefton usage status --project proj-s16a-fixture --actor ''"
    );
}

#[test]
fn edge_retry_command_whitespace_actor_embeds_text() {
    assert_eq!(
        retry_command("proj-s16a-fixture", " \t"),
        "wefton usage status --project proj-s16a-fixture --actor \"$(printf ' \\011')\""
    );
}

#[test]
fn edge_retry_command_negative_actor_embeds_text() {
    assert_eq!(
        retry_command("proj-s16a-fixture", "-agent"),
        "wefton usage status --project proj-s16a-fixture --actor=-agent"
    );
}

#[test]
fn edge_retry_command_non_ascii_actor_embeds_text() {
    assert_eq!(
        retry_command("proj-s16a-fixture", "agent:λ"),
        "wefton usage status --project proj-s16a-fixture --actor 'agent:λ'"
    );
}

#[test]
fn h6_alias_when_binding_reason_episode_match() {
    assert!(aliases("bind-codex-a", "credential_access", "ep-1"));
}

#[test]
fn h6_no_alias_when_binding_differs() {
    assert!(!aliases("bind-codex-b", "credential_access", "ep-1"));
}

#[test]
fn h6_no_alias_when_reason_differs() {
    assert!(!aliases("bind-codex-a", "no_data", "ep-1"));
}

#[test]
fn h6_no_alias_when_episode_differs() {
    assert!(!aliases("bind-codex-a", "credential_access", "ep-2"));
}

fn aliases(binding: &str, reason: &str, episode: &str) -> bool {
    let candidate = sample_candidate("bind-codex-a", "credential_access", "ep-1");
    aliases_accounting_notice(&candidate, binding, reason, episode)
}

fn sample_candidate(
    binding: &str,
    reason: &str,
    episode: &str,
) -> wefton_contracts::usage_outcome_records::ReadHealthCandidate {
    wefton_contracts::usage_outcome_records::ReadHealthCandidate {
        key: UsageNoticeKey::ReadHealth {
            project_id: PROJECT.into(),
            source_binding: binding.into(),
            normalized_reason: reason.into(),
            failure_episode_id: episode.into(),
        },
        kind: UsageNoticeKind::ReadHealth,
        body: String::new(),
        evidence_snapshot: wefton_contracts::usage_outcome_records::CandidateEvidence {
            evaluation_id: String::new(),
            observed_at_utc: fixture_now(),
            readings: Vec::new(),
            binding_health: None,
            forecast: None,
            eligibility: None,
            unused_annotations: None,
            evidence_refs: Vec::new(),
        },
        created_at_utc: fixture_now(),
        destination_role: NoticeDestinationRole::CurrentLeader,
        initial_wake_request: true,
        reset_at: None,
        latest_presentation_at: None,
    }
}

#[test]
fn h1_first_failure_opens_episode_and_candidate() {
    let (health, _, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("candidate");
    assert!(key_matches(&candidate, "bind-codex-a", "credential_access"));
    assert_eq!(candidate.kind, UsageNoticeKind::ReadHealth);
    assert_eq!(
        candidate.destination_role,
        NoticeDestinationRole::CurrentLeader
    );
    assert!(candidate.initial_wake_request);
    match &candidate.key {
        UsageNoticeKey::ReadHealth {
            project_id,
            failure_episode_id,
            ..
        } => {
            assert_eq!(project_id, PROJECT);
            assert!(!failure_episode_id.is_empty());
        }
        _ => unreachable!(),
    }
}

#[test]
fn stale_store_update_returns_conflict_without_losing_records() {
    let (health, store, _) = harness();
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(
            &health,
            &bind("existing", "openai.codex"),
            &read,
            fixture_now()
        )
        .unwrap()
        .is_some()
    );
    let before = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap().fields;
    store.race_next_get(false);
    let error = record_attempt(&health, &bind("new", "openai.codex"), &read, fixture_now())
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    let after = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap().fields;
    assert!(before.get("slots") == after.get("slots"));
    assert!(before.get("episodes") == after.get("episodes"));
}

#[test]
fn first_insert_race_returns_conflict() {
    let (health, store, _) = harness();
    store.race_next_get(true);
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let error = record_attempt(&health, &bind("new", "openai.codex"), &read, fixture_now())
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        store
            .get_record(HEALTH_COLLECTION, PROJECT)
            .unwrap()
            .fields
            .is_empty()
    );
}

#[test]
fn empty_accepted_whole_answer_advances_ticket_so_older_failure_drops() {
    let (health, _, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    // A newer accepted whole answer with empty windows and no failure reason
    // still moves the health ticket forward (a write of the ticket alone).
    let mut empty_accepted = success_read();
    empty_accepted.windows.clear();
    assert!(
        record_attempt_with_ticket(&health, &binding, &empty_accepted, fixture_now(), 2)
            .unwrap()
            .is_none()
    );
    // An older failure arriving later is dropped: no candidate, no episode.
    let failure = failure_read(ReadFailureReason::ReadFailure, ReadStage::Query);
    assert!(
        record_attempt_with_ticket(&health, &binding, &failure, fixture_now(), 1)
            .unwrap()
            .is_none()
    );
    assert!(health.candidates().unwrap().is_empty());
}

#[test]
fn failing_agents_does_not_block_candidate() {
    let (health, _, agents) = harness();
    agents.fail_leader();
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &bind("new", "openai.codex"), &read, fixture_now())
        .unwrap()
        .unwrap();
    assert_eq!(
        candidate.destination_role,
        NoticeDestinationRole::CurrentLeader
    );
    assert!(agents.calls().is_empty());
}

#[test]
fn malformed_slots_return_integrity_error() {
    for bad_slot in [
        JsonValue::String("invalid".into()),
        JsonValue::Object(BTreeMap::from([(
            "created_at".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        )])),
    ] {
        let (health, store, _) = harness();
        let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
        assert!(
            record_attempt(
                &health,
                &bind("existing", "openai.codex"),
                &read,
                fixture_now()
            )
            .unwrap()
            .is_some()
        );
        store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
            fields.insert("slots".into(), JsonValue::Array(vec![bad_slot]));
        });
        let before = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap().fields;
        let error = record_attempt(&health, &bind("new", "openai.codex"), &read, fixture_now())
            .err()
            .unwrap();
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert!(before == store.get_record(HEALTH_COLLECTION, PROJECT).unwrap().fields);
    }
}

#[test]
fn h1_success_keeps_pending_candidate_visible() {
    for delivery in ["pending", "uncertain"] {
        let (health, store, _) = harness();
        let binding = bind("bind-original", "openai.codex");
        let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
        let first = record_attempt(&health, &binding, &read, fixture_now())
            .unwrap()
            .unwrap();
        store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
            let Some(JsonValue::Array(slots)) = fields.get_mut("slots") else {
                return;
            };
            slots[0]
                .as_object_mut()
                .unwrap()
                .insert("delivery".into(), JsonValue::String(delivery.into()));
        });
        assert!(
            record_attempt(&health, &binding, &success_read(), fixture_now())
                .unwrap()
                .is_none()
        );
        let listed = health.candidates().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0] == first);
        assert_eq!(
            entry_str(&slot_entries(&store)[0], "delivery").as_deref(),
            Some(delivery)
        );
        fill_slots(&health, &store, 511, "delivered", false);
        let admitted = record_attempt(
            &health,
            &bind("extra", "openai.codex"),
            &read,
            fixture_now(),
        )
        .unwrap();
        assert!(admitted.is_some());
        assert!(health.candidates().unwrap().iter().any(|c| c == &first));
        let original = &slot_entries(&store)[0];
        assert!(!is_tombstone(original));
        assert_eq!(entry_str(original, "delivery").as_deref(), Some(delivery));
    }
}

#[test]
fn h1_second_success_keeps_first_episode_end_time() {
    let (health, store, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let first = fixture_now();
    let second = first + Duration::from_secs(60);
    assert!(
        record_attempt(&health, &binding, &read, first)
            .unwrap()
            .is_some()
    );
    assert!(
        record_attempt(&health, &binding, &success_read(), first)
            .unwrap()
            .is_none()
    );
    assert!(
        record_attempt(&health, &binding, &success_read(), second)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        slot_entries(&store)[0].get("episode_ended_at"),
        Some(&time_json(first))
    );
}

#[test]
fn h1_repeat_same_reason_keeps_one_episode() {
    let (store, state, agents) = parts();
    let health = health_episodes(state.clone(), agents.clone());
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let first = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("first");
    let first_episode = episode_id(&first);
    assert!(
        record_attempt(&health, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    let listed = health.candidates().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(episode_id(&listed[0]), first_episode);
    let count = |store: &MemStore| {
        let record = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap();
        let episodes = record.fields.get("episodes").unwrap().as_object().unwrap();
        let episode = episodes
            .get("bind-codex-a\0credential_access")
            .unwrap()
            .as_object()
            .unwrap();
        entry_u64(episode, "attempt_count")
    };
    assert_eq!(count(&store), Some(2));
    let restarted = health_episodes(state, agents);
    assert!(
        record_attempt(&restarted, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    assert_eq!(count(&store), Some(3));
    let listed = restarted.candidates().unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0] == first);
    assert_eq!(episode_id(&listed[0]), first_episode);
}

#[test]
fn edge_repeat_failure_count_survives_restart() {
    let (store, state, agents) = parts();
    let health = health_episodes(state.clone(), agents.clone());
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let first = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("first candidate");
    let first_episode = episode_id(&first);
    assert!(!first_episode.is_empty());
    assert!(
        record_attempt(&health, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    let episode = || {
        let record = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap();
        let episodes = record.fields.get("episodes").unwrap().as_object().unwrap();
        episodes
            .get("bind-codex-a\0credential_access")
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    };
    let before = episode();
    assert_eq!(entry_u64(&before, "attempt_count"), Some(2));
    assert_eq!(
        entry_str(&before, "failure_episode_id"),
        Some(first_episode.clone())
    );
    let candidates = health.candidates().unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].key == first.key);
    let restarted = health_episodes(state, agents);
    assert!(
        record_attempt(&restarted, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    let after = episode();
    assert_eq!(entry_u64(&after, "attempt_count"), Some(3));
    assert_eq!(entry_str(&after, "failure_episode_id"), Some(first_episode));
    let candidates = restarted.candidates().unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].key == first.key);
    assert!(candidates[0] == first);
}

#[test]
fn h1_reason_change_opens_new_episode() {
    let (health, _, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let cred = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let timeout = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let first = record_attempt(&health, &binding, &cred, fixture_now())
        .unwrap()
        .expect("first");
    let second = record_attempt(&health, &binding, &timeout, fixture_now())
        .unwrap()
        .expect("second");
    assert_ne!(episode_id(&first), episode_id(&second));
}

#[test]
fn h1_success_closes_and_recurrence_new_id() {
    let (health, _, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let cred = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let first = record_attempt(&health, &binding, &cred, fixture_now())
        .unwrap()
        .expect("first");
    record_attempt(&health, &binding, &success_read(), fixture_now()).unwrap();
    let again = record_attempt(&health, &binding, &cred, fixture_now())
        .unwrap()
        .expect("recurrence");
    assert_ne!(episode_id(&first), episode_id(&again));
}

#[test]
fn h1_success_closes_all_reasons_of_binding() {
    let (health, _, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    record_attempt(
        &health,
        &binding,
        &failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch),
        fixture_now(),
    )
    .unwrap();
    record_attempt(
        &health,
        &binding,
        &failure_read(ReadFailureReason::Timeout, ReadStage::Query),
        fixture_now(),
    )
    .unwrap();
    let before = health.candidates().unwrap();
    assert_eq!(before.len(), 2);
    record_attempt(&health, &binding, &success_read(), fixture_now()).unwrap();
    let cred = record_attempt(
        &health,
        &binding,
        &failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch),
        fixture_now(),
    )
    .unwrap()
    .expect("new cred episode");
    let timeout = record_attempt(
        &health,
        &binding,
        &failure_read(ReadFailureReason::Timeout, ReadStage::Query),
        fixture_now(),
    )
    .unwrap()
    .expect("new timeout episode");
    assert_ne!(episode_id(&cred), episode_id(&timeout));
}

#[test]
fn h1_restart_preserves_open_episode_ids() {
    let (_, state, agents) = parts();
    let health = health_episodes(state.clone(), agents.clone());
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let first = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("first");
    let episode = episode_id(&first);
    let health2 = health_episodes(state, agents);
    assert!(
        record_attempt(&health2, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    let candidates = health2.candidates().unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(episode_id(&candidates[0]), episode);
}

#[test]
fn h2_two_bindings_same_reason_two_candidates() {
    let (health, _, _) = harness();
    let a = bind("bind-codex-a", "openai.codex");
    let b = bind("bind-codex-b", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let ca = record_attempt(&health, &a, &read, fixture_now())
        .unwrap()
        .expect("a");
    let cb = record_attempt(&health, &b, &read, fixture_now())
        .unwrap()
        .expect("b");
    assert_ne!(episode_id(&ca), episode_id(&cb));
}

#[test]
fn h2_closing_one_binding_keeps_other_open() {
    let (health, _, _) = harness();
    let a = bind("bind-codex-a", "openai.codex");
    let b = bind("bind-codex-b", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    record_attempt(&health, &a, &read, fixture_now()).unwrap();
    record_attempt(&health, &b, &read, fixture_now()).unwrap();
    record_attempt(&health, &a, &success_read(), fixture_now()).unwrap();
    let b_episode = episode_id(
        &health
            .candidates()
            .unwrap()
            .into_iter()
            .find(|c| key_matches(c, "bind-codex-b", "credential_access"))
            .expect("bind-b still open"),
    );
    assert!(
        record_attempt(&health, &b, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    let listed = health.candidates().unwrap();
    assert_eq!(listed.len(), 2);
    let b_candidate = listed
        .iter()
        .find(|c| key_matches(c, "bind-codex-b", "credential_access"))
        .unwrap();
    assert_eq!(episode_id(b_candidate), b_episode);
}

#[test]
fn h4_unsupported_opens_one_episode_no_requery() {
    let (health, store, agents) = harness();
    let binding = bind("bind-pi-a", "pi.pi");
    let read = failure_read(ReadFailureReason::Unsupported, ReadStage::Launch);
    let first = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("first");
    let first_status = binding_status(&store, "bind-pi-a").expect("status after first");
    let later = fixture_now() + Duration::from_secs(60);
    let second = record_attempt(&health, &binding, &read, later).unwrap();
    assert!(second.is_none());

    assert!(agents.calls().is_empty());
    assert_eq!(
        episode_keys(&store),
        vec!["bind-pi-a\0unsupported".to_string()]
    );
    let second_status = binding_status(&store, "bind-pi-a").expect("status after repeat");
    assert_ne!(
        entry_str(&second_status, "attempt_id"),
        entry_str(&first_status, "attempt_id")
    );
    assert_eq!(
        entry_str(&second_status, "failure_episode_id"),
        Some(episode_id(&first))
    );
    assert_eq!(second_status.get("observed_at"), Some(&time_json(later)));
    let listed = health.candidates().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(episode_id(&listed[0]), episode_id(&first));
    assert!(first.body.contains("usage not readable"));
    assert!(first.body.contains("unsupported"));
    assert!(first.body.contains("reader research"));
}

#[test]
fn fx_pct_unparsable_distinct_episode_from_no_data() {
    let (health, _, _) = harness();
    let binding = bind("bind-muse-a", "meta.muse");
    let no_data = failure_read(ReadFailureReason::NoData, ReadStage::Parse);
    let parse = failure_read(ReadFailureReason::ParseFailure, ReadStage::Parse);
    let first = record_attempt(&health, &binding, &no_data, fixture_now())
        .unwrap()
        .expect("no_data");
    let second = record_attempt(&health, &binding, &parse, fixture_now())
        .unwrap()
        .expect("parse");
    assert_ne!(episode_id(&first), episode_id(&second));
}

#[test]
fn h7_cap_minus_one_reserves_slot_512() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 511, "pending", true);
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("slot 512");
    assert_eq!(slot_count(&store), 512);
    assert!(key_matches(&candidate, "bind-free", "credential_access"));
    assert_eq!(max_slot_no(&store), 512);
}

#[test]
fn h7_cap_compacts_oldest_settled_record() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "delivered", false);
    let oldest = slot_entries(&store).remove(0);
    assert_eq!(entry_u64(&oldest, "slot"), Some(1));
    let oldest_episode = entry_str(&oldest, "failure_episode_id").expect("oldest episode id");
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("admitted after compact");
    assert_eq!(compacted_count(&store), 1);
    assert!(key_matches(&candidate, "bind-free", "credential_access"));
    assert_eq!(slot_count(&store), 512);
    let tombstones: Vec<_> = slot_entries(&store)
        .into_iter()
        .filter(is_tombstone)
        .collect();
    assert_eq!(tombstones.len(), 1);
    let mark = &tombstones[0];
    assert_eq!(entry_u64(mark, "slot"), Some(1));
    assert_eq!(entry_str(mark, "failure_episode_id"), Some(oldest_episode));
    assert_eq!(
        entry_str(mark, "source_binding").as_deref(),
        Some("bind-fill-0")
    );
    assert_eq!(
        entry_str(mark, "normalized_reason").as_deref(),
        Some("credential_access")
    );
    assert_eq!(entry_str(mark, "project_id").as_deref(), Some(PROJECT));
    assert_eq!(entry_str(mark, "delivery").as_deref(), Some("delivered"));
    assert_eq!(mark.get("materialized"), Some(&JsonValue::Bool(false)));
    assert_eq!(mark.get("body"), Some(&JsonValue::Null));
    assert_eq!(mark.get("compacted_at"), Some(&time_json(fixture_now())));
    assert_eq!(mark.get("settled_at"), oldest.get("settled_at"));
    assert_eq!(mark.get("episode_ended_at"), oldest.get("episode_ended_at"));
}

#[test]
fn overflow_failure_survives_other_bindings_and_delayed_success() {
    let (health, store, _) = harness();
    fill_slots(
        &health,
        &store,
        candidate_store_cap() as usize,
        "pending",
        true,
    );
    let binding = bind("first", "openai.codex");
    let other = bind("second", "openai.codex");
    let failure = failure_read(ReadFailureReason::ReadFailure, ReadStage::Query);
    for target in [&binding, &other] {
        record_attempt_with_ticket(&health, target, &failure, fixture_now(), 2).unwrap();
    }
    record_attempt_with_ticket(&health, &binding, &success_read(), fixture_now(), 1).unwrap();
    let status = binding_status(&store, "first").unwrap();
    assert_eq!(entry_str(&status, "status").as_deref(), Some("failed"));
    record_attempt_with_ticket(&health, &binding, &failure, fixture_now(), 2).unwrap();
    assert_eq!(overflow_suppressed(&store), 2);
    for target in [&binding, &other] {
        record_attempt_with_ticket(&health, target, &success_read(), fixture_now(), 3).unwrap();
        let status = binding_status(&store, &target.opaque_source_binding).unwrap();
        assert_eq!(
            status.get("last_success_at"),
            Some(&time_json(fixture_now()))
        );
    }
}

#[test]
fn h7_all_pending_backpressures_store_full() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "pending", true);
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        visible_reason(&store).as_deref(),
        Some("candidate_store_full")
    );
    assert_eq!(slot_count(&store), 512);
    let counts = visible_cap_counts(&store).expect("visible counts");
    assert_eq!(counts, (512, 512, 512));
    let status = binding_status(&store, "bind-free").expect("per-attempt status");
    let attempt_id = entry_str(&status, "attempt_id").unwrap_or_default();
    assert!(!attempt_id.is_empty());
    assert_eq!(status.get("observed_at"), Some(&time_json(fixture_now())));
    assert_eq!(entry_str(&status, "status").as_deref(), Some("failed"));
    assert_eq!(
        entry_str(&status, "reason").as_deref(),
        Some("credential_access")
    );
    assert_eq!(status.get("failure_episode_id"), Some(&JsonValue::Null));
    assert_eq!(status.get("last_success_at"), Some(&JsonValue::Null));
    let capacity = status
        .get("capacity")
        .and_then(|v| v.as_object())
        .expect("capacity in status");
    assert_eq!(
        entry_str(capacity, "reason").as_deref(),
        Some("candidate_store_full")
    );
    assert_eq!(entry_u64(capacity, "cap"), Some(512));
    assert_eq!(entry_u64(capacity, "occupied"), Some(512));
    assert_eq!(entry_u64(capacity, "pending_uncertain"), Some(512));
    assert_eq!(overflow_suppressed(&store), 1);
    assert!(
        !episode_keys(&store)
            .iter()
            .any(|key| key.starts_with("bind-free\0"))
    );
    assert!(
        !slot_entries(&store)
            .iter()
            .any(|e| entry_str(e, "source_binding").as_deref() == Some("bind-free"))
    );
}

#[test]
fn h7_ten_arrivals_keep_512_plus_overflow_record() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "pending", true);
    for i in 0..10 {
        let binding = bind(&format!("bind-overflow-{i}"), "openai.codex");
        let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
        assert!(
            record_attempt(&health, &binding, &read, fixture_now())
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(slot_count(&store), 512);
    assert_eq!(overflow_suppressed(&store), 10);
    let (last_binding, last_reason) = overflow_last(&store);
    assert_eq!(last_binding, "bind-overflow-9");
    assert_eq!(last_reason, "credential_access");
}

#[test]
fn h7_settled_but_open_saturation_backpressures() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "delivered", true);
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        visible_reason(&store).as_deref(),
        Some("candidate_store_full")
    );
    assert_eq!(compacted_count(&store), 0);
}

#[test]
fn h7_pending_settling_frees_no_slot() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 511, "pending", true);
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    record_attempt(&health, &binding, &read, fixture_now()).unwrap();
    mark_slot_delivered_closed(&store, 512, fixture_now(), fixture_now(), true);
    assert_eq!(slot_count(&store), 512);
    let newcomer = bind("bind-newcomer", "openai.codex");
    assert!(
        record_attempt(&health, &newcomer, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    assert_eq!(compacted_count(&store), 0);
    assert_eq!(slot_count(&store), 512);
    let slots = slot_entries(&store);
    let settled = slots
        .iter()
        .find(|slot| entry_u64(slot, "slot") == Some(512))
        .expect("settled slot");
    assert!(!is_tombstone(settled));
    assert!(
        !slots
            .iter()
            .any(|slot| { entry_str(slot, "source_binding").as_deref() == Some("bind-newcomer") })
    );
    assert!(
        !episode_keys(&store)
            .iter()
            .any(|key| key.starts_with("bind-newcomer\0"))
    );
}

#[test]
fn h7_freed_slot_next_attempt_no_phantoms() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "pending", true);
    let suppressed = bind("bind-suppressed", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health, &suppressed, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    let has_suppressed = |store: &MemStore| {
        slot_entries(store)
            .iter()
            .filter(|e| entry_str(e, "source_binding").as_deref() == Some("bind-suppressed"))
            .count()
    };
    assert_eq!(has_suppressed(&store), 0);
    assert!(
        !episode_keys(&store)
            .iter()
            .any(|key| key.starts_with("bind-suppressed\0"))
    );
    assert!(health.candidates().unwrap().iter().all(|c| !key_matches(
        c,
        "bind-suppressed",
        "credential_access"
    )));
    assert_eq!(overflow_suppressed(&store), 1);
    tombstone_slot(&store, 1, false);
    let admitted = record_attempt(&health, &suppressed, &read, fixture_now())
        .unwrap()
        .expect("after compact");
    assert!(key_matches(
        &admitted,
        "bind-suppressed",
        "credential_access"
    ));
    assert_eq!(
        admitted.body,
        "usage read failed: binding bind-suppressed reason credential_access cache never action repair unknown; isolation to diagnose launch credential access actor isolation"
    );
    assert_eq!(admitted.created_at_utc, fixture_now());
    assert_eq!(visible_reason(&store), None);
    assert_eq!(visible_cap_counts(&store), None);
    assert_eq!(
        overflow_last(&store),
        ("bind-suppressed".into(), "credential_access".into())
    );

    assert_eq!(has_suppressed(&store), 1);
    assert_eq!(max_slot_no(&store), 513);
    assert_eq!(slot_count(&store), 512);
    assert_eq!(overflow_suppressed(&store), 1);
    let listed = health.candidates().unwrap();
    assert_eq!(listed.len(), 512);
    let matching: Vec<_> = listed
        .iter()
        .filter(|c| key_matches(c, "bind-suppressed", "credential_access"))
        .collect();
    assert_eq!(matching.len(), 1);
    assert!(*matching[0] == admitted, "materialized candidate changed");
}

#[test]
fn h7_compacts_all_expired_before_admission() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "pending", true);
    let now = fixture_now();
    for slot in 1..=3 {
        mark_slot_delivered_closed(
            &store,
            slot,
            now,
            now - Duration::from_secs(25 * 3600),
            false,
        );
    }
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health, &bind("bind-free", "openai.codex"), &read, now)
            .unwrap()
            .is_some()
    );
    assert_eq!(compacted_count(&store), 3);
    assert_eq!(slot_count(&store), 510);
    let slots = slot_entries(&store);
    assert!(slots.iter().take(3).all(is_tombstone));
    assert!(!is_tombstone(&slots[3]));
}

#[test]
fn h7_exact_retention_boundary_is_not_expired() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "delivered", false);
    let now = UNIX_EPOCH
        + Duration::from_secs(fixture_now().duration_since(UNIX_EPOCH).unwrap().as_secs());
    mark_slot_delivered_closed(&store, 1, now, now - Duration::from_secs(24 * 3600), false);
    mark_slot_delivered_closed(&store, 2, now, now - Duration::from_secs(25 * 3600), false);
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health, &bind("bind-free", "openai.codex"), &read, now)
            .unwrap()
            .is_some()
    );
    let slots = slot_entries(&store);
    assert!(!is_tombstone(&slots[0]));
    assert!(is_tombstone(&slots[1]));
    assert_eq!(compacted_count(&store), 1);
}

#[test]
fn h7_compaction_removes_closed_episode_row() {
    let (health, store, _) = harness();
    let binding = bind("bind-original", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health, &binding, &read, fixture_now())
            .unwrap()
            .is_some()
    );
    assert!(
        record_attempt(&health, &binding, &success_read(), fixture_now())
            .unwrap()
            .is_none()
    );
    mark_slot_delivered_closed(&store, 1, fixture_now(), fixture_now(), false);
    assert!(episode_keys(&store).contains(&"bind-original\0credential_access".to_string()));
    fill_slots(&health, &store, 511, "pending", true);
    assert!(
        record_attempt(
            &health,
            &bind("bind-free", "openai.codex"),
            &read,
            fixture_now()
        )
        .unwrap()
        .is_some()
    );
    assert!(is_tombstone(&slot_entries(&store)[0]));
    assert!(!episode_keys(&store).contains(&"bind-original\0credential_access".to_string()));
}

#[test]
fn h7_compaction_expired_before_oldest() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "delivered", false);
    let now = fixture_now();
    mark_slot_delivered_closed(&store, 1, now, now - Duration::from_secs(23 * 3600), false);
    mark_slot_delivered_closed(&store, 2, now, now - Duration::from_secs(25 * 3600), false);
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    record_attempt(&health, &binding, &read, now).unwrap();
    let entries = slot_entries(&store);
    let find = |n: u64| {
        entries
            .iter()
            .filter(|e| entry_u64(e, "slot") == Some(n))
            .collect::<Vec<_>>()
    };
    let slot1 = find(1);
    let slot2 = find(2);
    assert_eq!(slot1.len(), 1);
    assert!(!is_tombstone(slot1[0]), "slot 1 must stay a live record");
    assert_eq!(slot2.len(), 1);
    assert!(is_tombstone(slot2[0]), "slot 2 must become a tombstone");
    assert_eq!(compacted_count(&store), 1);
}

#[test]
fn h7_epoch_observed_at_full_store_falls_back_to_oldest_settled() {
    let (health, store, _) = harness();
    fill_slots(&health, &store, 512, "delivered", false);
    let binding = bind("bind-free", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, UNIX_EPOCH)
        .unwrap()
        .expect("admitted through oldest-settled fallback");
    assert!(key_matches(&candidate, "bind-free", "credential_access"));
    assert_eq!(candidate.created_at_utc, UNIX_EPOCH);
    assert_eq!(compacted_count(&store), 1);
    assert_eq!(slot_count(&store), 512);
    let tombstones: Vec<_> = slot_entries(&store)
        .into_iter()
        .filter(is_tombstone)
        .collect();
    assert_eq!(tombstones.len(), 1);
    assert_eq!(entry_u64(&tombstones[0], "slot"), Some(1));
    assert_eq!(
        tombstones[0].get("compacted_at"),
        Some(&time_json(UNIX_EPOCH))
    );
}

#[test]
fn h1_failure_after_success_keeps_last_success_and_stage() {
    let (health, store, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let succeeded = fixture_now();
    let failed = succeeded + Duration::from_secs(60);
    let again = succeeded + Duration::from_secs(120);
    assert!(
        record_attempt(&health, &binding, &success_read(), succeeded)
            .unwrap()
            .is_none()
    );
    let status = binding_status(&store, "bind-codex-a").expect("status after success");
    assert_eq!(entry_str(&status, "status").as_deref(), Some("success"));
    assert_eq!(status.get("last_success_at"), Some(&time_json(succeeded)));
    let read = failure_read(ReadFailureReason::Timeout, ReadStage::Query);
    let candidate = record_attempt(&health, &binding, &read, failed)
        .unwrap()
        .expect("candidate");
    assert_eq!(
        candidate.body,
        "usage read failed: binding bind-codex-a reason timeout cache cache action read usage status actor leader"
    );
    let evidence = &candidate.evidence_snapshot;
    let health_view = evidence.binding_health.as_ref().expect("binding health");
    assert_eq!(health_view.last_success_at, Some(succeeded));
    assert_eq!(health_view.latest_attempt.observed_at_utc, failed);
    assert_eq!(
        health_view.latest_attempt.reason.as_deref(),
        Some("timeout")
    );
    assert_eq!(evidence.evidence_refs, vec!["stage:query".to_string()]);
    assert!(
        record_attempt(&health, &binding, &read, again)
            .unwrap()
            .is_none()
    );
    let status = binding_status(&store, "bind-codex-a").expect("status after failures");
    assert_eq!(entry_str(&status, "status").as_deref(), Some("failed"));
    assert_eq!(status.get("observed_at"), Some(&time_json(again)));
    assert_eq!(status.get("last_success_at"), Some(&time_json(succeeded)));
    let listed = health.candidates().unwrap();
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].evidence_snapshot == candidate.evidence_snapshot,
        "evidence snapshot changed after reload"
    );
}

#[test]
fn h1_first_failure_without_success_says_never_and_keeps_stage() {
    let (health, store, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("candidate");
    let evidence = &candidate.evidence_snapshot;
    let health_view = evidence.binding_health.as_ref().expect("binding health");
    assert_eq!(
        candidate.body,
        "usage read failed: binding bind-codex-a reason credential_access cache never action repair unknown; isolation to diagnose launch credential access actor isolation"
    );
    assert_eq!(health_view.last_success_at, None);
    assert_eq!(evidence.evidence_refs, vec!["stage:launch".to_string()]);
    let status = binding_status(&store, "bind-codex-a").expect("status");
    assert_eq!(status.get("last_success_at"), Some(&JsonValue::Null));
}

fn restart_fields_unchanged(
    setup: impl FnOnce(&HealthEpisodes, &MemStore),
    expected_overflow: u64,
    expected_visible: Option<(u64, u64, u64)>,
) {
    let (store, state, agents) = parts();
    let health = health_episodes(state.clone(), agents.clone());
    setup(&health, &store);
    let before = store
        .get_record(HEALTH_COLLECTION, PROJECT)
        .unwrap()
        .fields
        .clone();
    let keys: Vec<_> = health
        .candidates()
        .unwrap()
        .into_iter()
        .map(|c| c.key)
        .collect();
    let health2 = health_episodes(state, agents);
    let restarted_keys: Vec<_> = health2
        .candidates()
        .unwrap()
        .into_iter()
        .map(|c| c.key)
        .collect();
    assert!(keys == restarted_keys);
    let after = store.get_record(HEALTH_COLLECTION, PROJECT).unwrap().fields;
    assert!(before == after);
    let binding = bind("bind-fill-1", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    assert!(
        record_attempt(&health2, &binding, &read, fixture_now())
            .unwrap()
            .is_none()
    );
    assert_eq!(overflow_suppressed(&store), expected_overflow);
    assert_eq!(visible_cap_counts(&store), expected_visible);
    assert_eq!(
        visible_reason(&store).as_deref(),
        expected_visible.map(|_| "candidate_store_full")
    );
    let saved_keys: Vec<_> = health2
        .candidates()
        .unwrap()
        .into_iter()
        .map(|c| c.key)
        .collect();
    assert!(keys == saved_keys);
}

#[test]
fn h7_restart_preserves_every_state() {
    restart_fields_unchanged(
        |health, mem| {
            fill_slots(health, mem, 511, "pending", true);
            assert_eq!(slot_count(mem), 511);
        },
        0,
        None,
    );
    restart_fields_unchanged(
        |health, mem| {
            fill_slots(health, mem, 512, "pending", true);
            assert_eq!(slot_count(mem), 512);
            let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
            assert!(
                record_attempt(
                    health,
                    &bind("overflow", "openai.codex"),
                    &read,
                    fixture_now()
                )
                .unwrap()
                .is_none()
            );
        },
        1,
        Some((512, 512, 512)),
    );
    restart_fields_unchanged(
        |health, mem| {
            fill_slots(health, mem, 512, "delivered", true);
            assert_eq!(slot_count(mem), 512);
            let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
            assert!(
                record_attempt(
                    health,
                    &bind("overflow", "openai.codex"),
                    &read,
                    fixture_now()
                )
                .unwrap()
                .is_none()
            );
        },
        1,
        Some((512, 512, 0)),
    );
    restart_fields_unchanged(
        |health, mem| {
            fill_slots(health, mem, 512, "pending", true);
            tombstone_slot(mem, 1, false);
            let binding = bind("bind-free", "openai.codex");
            let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
            assert!(
                record_attempt(health, &binding, &read, fixture_now())
                    .unwrap()
                    .is_some()
            );
        },
        0,
        None,
    );
}

#[test]
fn h7_pending_candidate_survives_retention_expiry() {
    let (health, store, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let pending = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("pending");
    store.patch_fields(HEALTH_COLLECTION, PROJECT, |fields| {
        let Some(JsonValue::Array(items)) = fields.get_mut("slots") else {
            return;
        };
        for item in items.iter_mut() {
            let Some(map) = item.as_object_mut() else {
                continue;
            };
            let this = match map.get("slot") {
                Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
                _ => continue,
            };
            if this != 1 {
                continue;
            }
            let ended = fixture_now() - Duration::from_secs(30 * 3600);
            map.insert(
                "episode_ended_at".into(),
                JsonValue::Object(BTreeMap::from([
                    (
                        "secs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(
                            ended.duration_since(UNIX_EPOCH).unwrap().as_secs(),
                        )),
                    ),
                    (
                        "nanos".into(),
                        JsonValue::Number(JsonNumber::Unsigned(
                            ended.duration_since(UNIX_EPOCH).unwrap().subsec_nanos() as u64,
                        )),
                    ),
                ])),
            );
            map.insert("episode_open".into(), JsonValue::Bool(false));
        }
    });
    fill_slots(&health, &store, 511, "delivered", false);
    let overflow = bind("bind-free", "openai.codex");
    record_attempt(
        &health,
        &overflow,
        &failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch),
        fixture_now(),
    )
    .unwrap();
    let listed = health.candidates().unwrap();
    let survived = listed
        .iter()
        .find(|c| key_matches(c, "bind-codex-a", "credential_access"))
        .expect("pending key survives compaction");
    assert_eq!(episode_id(survived), episode_id(&pending));
    assert_eq!(slot_count(&store), 512);
}

#[test]
fn h5_pending_candidate_returned_unchanged() {
    let (health, _, _) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("candidate");
    let first = health.candidates().unwrap();
    let second = health.candidates().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(first[0].key, second[0].key);
    assert_eq!(first[0].body, second[0].body);
    assert_eq!(first[0].created_at_utc, second[0].created_at_utc);
    assert_eq!(
        first[0].evidence_snapshot.evaluation_id,
        candidate.evidence_snapshot.evaluation_id
    );
    assert!(first[0] == candidate);
}

#[test]
fn h5_leader_replacement_keeps_same_key() {
    let (health, _, agents) = harness();
    let binding = bind("bind-codex-a", "openai.codex");
    let read = failure_read(ReadFailureReason::CredentialAccess, ReadStage::Launch);
    let candidate = record_attempt(&health, &binding, &read, fixture_now())
        .unwrap()
        .expect("candidate");
    agents.set_leader(Some("agent-b".into()));
    let pending = health.candidates().unwrap();
    assert_eq!(pending[0].key, candidate.key);
    assert_eq!(pending[0].body, candidate.body);
    assert_eq!(
        pending[0].destination_role,
        NoticeDestinationRole::CurrentLeader
    );
}

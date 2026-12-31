//! ACCEPTANCE:
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_feature_ports::model_choice::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_models::explain::*;
fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}
struct TempRoot(std::path::PathBuf);
impl TempRoot {
    fn new(prefix: &str) -> Self {
        let parent = std::env::temp_dir();
        let pid = std::process::id();
        for suffix in 0..1000 {
            let path = parent.join(format!("{prefix}-{pid}-{suffix}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        panic!(
            "1000 fixture directories already exist for {prefix}-{pid} in {}",
            parent.display()
        )
    }
}
impl std::ops::Deref for TempRoot {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

struct StateFixture {
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    _root: TempRoot,
}
impl std::ops::Deref for StateFixture {
    type Target = wefton_storage::st_store::StorageStatePorts;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

fn refusal(e: WeftonError, reason: &str) {
    assert_eq!(e.code, ErrorCode::Unsupported);
    assert_eq!(e.message, "not supported in this release");
    assert_eq!(
        e.details.get("reason"),
        Some(&JsonValue::String(reason.into()))
    );
}
fn state() -> StateFixture {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    let temp = TempRoot::new("f-models-179");
    let root = temp.0.clone();
    let store = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("f-models-179-unused-audit"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 5000000,
    });
    StateFixture {
        state: Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap(),
            ),
        )),
        _root: temp,
    }
}
fn saved() -> SavedChoice {
    SavedChoice::HeldProposal(Box::new(ProposedChoice {
        version: 1,
        choice_id: "".into(),
        stage: ProposedStage::Proposed,
        project_id: "".into(),
        task_id: None,
        run_id: None,
        requested: RequestedChoice {
            task_type: None,
            tier: None,
            runtime_key: None,
            model: None,
            effort: None,
            require_tier: false,
            task_class: None,
        },
        effective: EffectiveChoice {
            task_type: None,
            tier: None,
            runtime_key: "".into(),
            model: None,
            cli_id: None,
            catalog_identity_reason: None,
            effort: None,
        },
        recommended_tier: None,
        classification_reason: None,
        tier_reason: None,
        selection_source: SelectionSource::Legacy,
        override_ref: None,
        actor: "".into(),
        policy_revision: 0,
        map_version: 0,
        registry_revision: "".into(),
        evidence_refs: vec![],
        gate_outcomes: vec![],
        proposed_at: SystemTime::UNIX_EPOCH,
    }))
}
fn gate(record_id: &str, outcome: GateOutcome) -> Gate {
    Gate {
        gate: GateKind::ModelValidity,
        owner: "owner".into(),
        revision: 1,
        outcome,
        project_id: "p".into(),
        actor: "a".into(),
        runtime_key: "cli".into(),
        canonical_model_id: None,
        binding_id: "b".into(),
        task_id: None,
        request_scope: "s".into(),
        record_id: record_id.into(),
        evaluation_id: "e".into(),
        observed_at: SystemTime::UNIX_EPOCH,
        valid_until: SystemTime::UNIX_EPOCH,
        reason: "r".into(),
        reset_at: None,
    }
}

fn admitted_choice() -> AdmittedChoice {
    AdmittedChoice {
        version: 1,
        choice_id: "choice-1".into(),
        stage: AdmittedStage::Admitted,
        proposed_choice_id: "proposal-1".into(),
        proposed_body_hash: "hash".into(),
        actual_request_id: "".into(),
        request_message_id: "".into(),
        task_id: Some("task-1".into()),
        run_id: "".into(),
        admitted_at: SystemTime::UNIX_EPOCH,
        requested: RequestedChoice {
            task_type: None,
            tier: None,
            runtime_key: Some("openai.codex".into()),
            model: Some("gpt".into()),
            effort: Some("high".into()),
            require_tier: false,
            task_class: None,
        },
        effective: EffectiveChoice {
            task_type: None,
            tier: None,
            runtime_key: "openai.codex".into(),
            model: Some("gpt".into()),
            cli_id: Some("codex".into()),
            catalog_identity_reason: None,
            effort: Some("high".into()),
        },
        recommended_tier: None,
        classification_reason: Some("explicit spawn choice".into()),
        tier_reason: None,
        selection_source: SelectionSource::Legacy,
        override_ref: None,
        actor: "human:operator".into(),
        policy_revision: 3,
        map_version: 0,
        registry_revision: "".into(),
        evidence_refs: vec!["agent:agent-1".into()],
        gate_outcomes: vec![],
        proposed_at: SystemTime::UNIX_EPOCH,
        association: None,
    }
}

#[test]
fn explain_projects_saved_choice() {
    let held = explain(&saved(), None, None, &[], &[]).expect("held explanation");
    assert!(held.why.contains("retained explicit spawn choice"));
    assert!(held.why.contains("保留的明確產生選擇"));
    assert_eq!(
        held.next_action,
        "admit or revise the held proposal / 請核准或修訂暫緩的提案"
    );
    assert!(matches!(
        held.money,
        MoneyProjection::Reason(ref reason) if reason == "no batch check; cost unknown"
    ));
    assert_eq!(
        held.quota.reason.as_deref(),
        Some("no batch check; quota unknown")
    );
    assert_eq!(
        held.digest.reason.as_deref(),
        Some("no frozen batch inputs")
    );
    assert_eq!(
        held.pacing.reason.as_deref(),
        Some("no frozen batch inputs")
    );
    assert_eq!(held.policy_revision, 0);

    let admitted = explain(
        &SavedChoice::Admitted(Box::new(admitted_choice())),
        None,
        None,
        &[Alternative {
            runtime_key: "other.cli".into(),
            model: "other".into(),
            tier: None,
            status: AlternativeStatus::Unknown,
            gate_refs: vec![],
            reason: "not evaluated".into(),
        }],
        &[gate("gate-1", GateOutcome::Pass)],
    )
    .expect("admitted explanation");
    assert_eq!(admitted.choice_id, "choice-1");
    assert!(admitted.why.contains("openai.codex/gpt"));
    assert!(admitted.why.contains("effort high"));
    assert!(admitted.why.contains("no tier recommendation"));
    assert!(admitted.evidence_refs.contains(&"gate:gate-1".to_string()));
    assert_eq!(admitted.alternatives.len(), 1);
    assert_eq!(
        admitted.next_action,
        "proceed with the admitted runtime, model and effort / 請使用已核准的執行環境、模型與努力程度"
    );

    let refused = explain(
        &SavedChoice::Admitted(Box::new(admitted_choice())),
        None,
        None,
        &[],
        &[gate("gate-9", GateOutcome::Refused)],
    )
    .expect("refused-gate explanation");
    assert_eq!(
        refused.next_action,
        "resolve the refused gate before using this choice / 使用此選擇前請先解決被拒的門檻"
    );
}

#[test]
fn models_tiers_validates_input_and_propagates_source() {
    let graph = wefton_feature_ports::compose::service_graph(4).unwrap();
    let handles = wefton_feature_ports::compose::service_handles(&graph);
    let fixture = state();
    let missing_project = models_tiers("", "a", &handles, &handles, &*fixture).unwrap_err();
    assert_eq!(missing_project.code, ErrorCode::InvalidInput);
    assert_eq!(
        missing_project.details.get("reason"),
        Some(&JsonValue::String("invalid_project".into()))
    );
    let missing_actor = models_tiers("p", "", &handles, &handles, &*fixture).unwrap_err();
    assert_eq!(missing_actor.code, ErrorCode::InvalidInput);
    assert_eq!(
        missing_actor.details.get("reason"),
        Some(&JsonValue::String("invalid_actor".into()))
    );
    // The unbound graph has no tier source; the source error propagates.
    assert!(models_tiers("p", "a", &handles, &handles, &*fixture).is_err());
}

fn seed_project_with_agents(fixture: &StateFixture, project: &str) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    let root = fixture.state.store();
    root.insert(
        "projects",
        &InsertRecord {
            id: project.to_string(),
            fields: [(
                "name".to_string(),
                JsonValue::String("retained".to_string()),
            )]
            .into(),
        },
    )
    .expect("seed project");
    let store = fixture.state.project_store(project).expect("project store");
    let agent = |id: &str, model: &str| InsertRecord {
        id: id.to_string(),
        fields: [
            (
                "projectId".to_string(),
                JsonValue::String(project.to_string()),
            ),
            (
                "runtimePluginId".to_string(),
                JsonValue::String("openai.codex".to_string()),
            ),
            ("modelId".to_string(), JsonValue::String(model.to_string())),
            ("effort".to_string(), JsonValue::String("high".to_string())),
            (
                "createdAt".to_string(),
                JsonValue::String("2026-01-01T00:00:00Z".to_string()),
            ),
            ("status".to_string(), JsonValue::String("IDLE".to_string())),
        ]
        .into(),
    };
    store
        .insert("agents", &agent("agent-author", "gpt"))
        .expect("seed author");
    // The author was spawned after choices started being recorded: its
    // explanation must come from this record (the seeded catalog carries
    // no tier evidence, so a catalog read could not produce tier
    // "working"). The reviewer predates the record and has none.
    store
        .update("agents", "agent-author", None, &mut |row| {
            row.fields.insert(
                "choiceRecord".to_string(),
                JsonValue::Object(
                    [
                        (
                            "runtime".to_string(),
                            JsonValue::String("openai.codex".to_string()),
                        ),
                        ("cliId".to_string(), JsonValue::String("codex".to_string())),
                        ("model".to_string(), JsonValue::String("gpt".to_string())),
                        ("effort".to_string(), JsonValue::String("high".to_string())),
                        ("tier".to_string(), JsonValue::String("working".to_string())),
                        (
                            "reason".to_string(),
                            JsonValue::String(
                                "role assignment cell in the spawn catalog".to_string(),
                            ),
                        ),
                        (
                            "catalogHash".to_string(),
                            JsonValue::String("catalog-hash-1".to_string()),
                        ),
                        (
                            "recordedAt".to_string(),
                            JsonValue::String("2026-01-01T00:00:00Z".to_string()),
                        ),
                    ]
                    .into(),
                ),
            );
            Ok(None)
        })
        .expect("seed choice record");
    store
        .insert("agents", &agent("agent-reviewer", "unknown-model"))
        .expect("seed reviewer");
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".to_string(),
                fields: [
                    (
                        "projectId".to_string(),
                        JsonValue::String(project.to_string()),
                    ),
                    (
                        "assignee".to_string(),
                        JsonValue::String("agent-author".to_string()),
                    ),
                    (
                        "reviewerAgentId".to_string(),
                        JsonValue::String("agent-reviewer".to_string()),
                    ),
                    (
                        "state".to_string(),
                        JsonValue::String("REPORTED".to_string()),
                    ),
                ]
                .into(),
            },
        )
        .expect("seed task");
    root.insert(
        "model-policy",
        &InsertRecord {
            id: "policy".to_string(),
            fields: [(
                "catalog".to_string(),
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        (
                            "cli".to_string(),
                            JsonValue::String("openai.codex".to_string()),
                        ),
                        ("cliId".to_string(), JsonValue::String("codex".to_string())),
                        ("model".to_string(), JsonValue::String("gpt".to_string())),
                        (
                            "efforts".to_string(),
                            JsonValue::Array(vec![JsonValue::String("high".to_string())]),
                        ),
                    ]
                    .into(),
                )]),
            )]
            .into(),
        },
    )
    .expect("seed catalog");
}

#[test]
fn models_choice_derives_retained_explanations() {
    let graph = wefton_feature_ports::compose::service_graph(4).unwrap();
    let handles = wefton_feature_ports::compose::service_handles(&graph);
    let fixture = state();
    let project = "proj_0123456789abcdef0123456789abcdef";
    seed_project_with_agents(&fixture, project);
    let service = model_choice_service(fixture.state.clone());
    let view = models_choice(
        project,
        &ChoiceSelector::Task("task-1".into()),
        "human:operator",
        &service,
        &handles,
        &*fixture,
    )
    .expect("retained choices");
    assert_eq!(view.choices.len(), 2);
    assert_eq!(view.explanations.len(), 2);
    assert!(view.coverage.complete);
    for explanation in &view.explanations {
        assert!(explanation.why.contains("openai.codex"));
        assert!(explanation.why.contains("有效的選擇") || explanation.why.contains("有效選擇"));
        assert_eq!(
            explanation.next_action,
            "proceed with the admitted runtime, model and effort / 請使用已核准的執行環境、模型與努力程度"
        );
    }
    let matched = view
        .choices
        .iter()
        .find(|choice| choice.effective.model.as_deref() == Some("gpt"))
        .expect("choice recorded at spawn");
    assert_eq!(
        matched.selection_source,
        SelectionSource::SpawnRecorded,
        "recorded choices carry the spawn-record source"
    );
    assert_eq!(
        matched.classification_reason.as_deref(),
        Some("role assignment cell in the spawn catalog"),
        "the explanation uses the recorded reason"
    );
    assert_eq!(matched.recommended_tier, Some(Tier::Working));
    assert_eq!(
        matched.tier_reason.as_deref(),
        Some("tier recorded at spawn")
    );
    assert_eq!(matched.effective.cli_id.as_deref(), Some("codex"));
    assert_eq!(matched.effective.catalog_identity_reason, None);
    let matched_explanation = view
        .explanations
        .iter()
        .find(|explanation| explanation.why.contains("/gpt"))
        .expect("recorded explanation");
    assert!(
        matched_explanation
            .why
            .contains("the choice recorded at spawn")
            && matched_explanation
                .why
                .contains("role assignment cell in the spawn catalog"),
        "recorded reason must appear in why: {}",
        matched_explanation.why
    );
    assert!(matched_explanation.why.contains("recommended tier working"));
    let unmatched = view
        .choices
        .iter()
        .find(|choice| choice.effective.model.as_deref() == Some("unknown-model"))
        .expect("unrecorded choice");
    assert_eq!(
        unmatched.selection_source,
        SelectionSource::Reconstructed,
        "unrecorded choices carry the reconstructed source"
    );
    assert!(
        unmatched
            .classification_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("was not recorded")),
        "unrecorded choices must say the spawn-time choice was not recorded"
    );
    assert_eq!(unmatched.recommended_tier, None);
    assert_eq!(
        unmatched.effective.catalog_identity_reason.as_deref(),
        Some("choice_not_recorded_at_spawn")
    );
    let unmatched_explanation = view
        .explanations
        .iter()
        .find(|explanation| explanation.why.contains("unknown-model"))
        .expect("unrecorded explanation");
    assert!(
        unmatched_explanation
            .why
            .contains("the choice was not recorded at spawn"),
        "pre-record agents state it plainly, in both languages: {}",
        unmatched_explanation.why
    );
    assert!(unmatched_explanation.why.contains("模型選擇未在產生時記錄"));
    assert!(!unmatched_explanation.why.contains("recommended tier"));

    let invalid = models_choice(
        project,
        &ChoiceSelector::Task("".into()),
        "human:operator",
        &service,
        &handles,
        &*fixture,
    )
    .unwrap_err();
    assert_eq!(invalid.code, ErrorCode::InvalidInput);
    assert_eq!(
        invalid.details.get("reason"),
        Some(&JsonValue::String("invalid_choice_selector".into()))
    );
    let refused = models_choice(
        project,
        &ChoiceSelector::Task("task-1".into()),
        "",
        &service,
        &handles,
        &*fixture,
    )
    .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("models_actor_refused".into()))
    );
    let missing = models_choice(
        project,
        &ChoiceSelector::Task("task-missing".into()),
        "human:operator",
        &service,
        &handles,
        &*fixture,
    )
    .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(
        missing.details.get("reason"),
        Some(&JsonValue::String("choice_not_found".into()))
    );
}
#[test]
fn normalize_plan_not_in_first_release() {
    let fixture = state();
    let service = model_choice_service(fixture.state.clone());
    let plan = BatchPlan {
        version: 1,
        plan_id: "".into(),
        revision: 0,
        project_id: "".into(),
        policy_revision: 0,
        registry_revision: "".into(),
        created_at: SystemTime::UNIX_EPOCH,
        content_hash: "".into(),
        tasks: vec![],
        outside_work_assumption: "".into(),
        assumptions: vec![],
    };
    refusal(
        service.normalize_plan(&plan).unwrap_err(),
        "batch_plan_not_in_first_release",
    );
}

#[path = "../../src/choice/manual_source.rs"]
mod manual_source;
#[path = "../../src/choice/manual_wire.rs"]
mod manual_wire;

use crate::u_n01_manual_choice_common;
use u_n01_manual_choice_common::manual_fixture;

#[test]
fn retained_request_evidence_matches_once() {
    use wefton_feature_ports::model_choice::{routing_snapshot, validate_routing_snapshot};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = manual_fixture();
    assert!(fixture.is_some(), "valid fixture");
    let Some((mut choice, tiers, mut request)) = fixture else {
        return;
    };
    let model = "x".repeat(257);
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.retained.model = Some(model.clone());
    snapshot.retained_request_ref = Some("retained_request:rr-1".into());
    let context = validate_routing_snapshot(snapshot);
    assert!(context.is_ok(), "valid retained snapshot");
    let Ok(context) = context else { return };
    request.routing_context = context;
    request.requested.model = Some(model.clone());
    choice.requested.model = Some(model.clone());
    choice.effective.model = Some(model);
    choice.evidence_refs.push("retained_request:rr-1".into());
    choice.choice_id = "pc_e9bc9d5f5aad2639e3ef2ab0ab40106da3a86340ae98f0f0892c48712ce97bc7".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok(),
        "retained reference accepted"
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let cases = [
        (
            vec!["no_tier_evidence"],
            "pc_c1b81249f1b88235a739ce5ad5dc149a08d1f1d803c8c5e7d37e66fb86e87adf",
        ),
        (
            vec!["no_tier_evidence", "retained_request:wrong"],
            "pc_1dd0aa724ea2eb35f19da80a866537c54a946b6e84f2c312dfd161b44543aced",
        ),
        (
            vec![
                "no_tier_evidence",
                "retained_request:rr-1",
                "retained_request:rr-1",
            ],
            "pc_3b1042ae87a4e79937fd343904b960a1e378dd470b8207bc613772e622b080de",
        ),
    ];
    assert!(cases.len() == 3, "case count");
    for (refs, id) in cases {
        let mut candidate = choice.clone();
        candidate.evidence_refs = refs.into_iter().map(str::to_string).collect();
        candidate.choice_id = id.into();
        let got = wefton_model_rules::choice::validate_proposed_choice(
            &candidate, &tiers, &request, None, None,
        );
        assert!(
            matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
            && error.message == "Invalid routing snapshot"
            && error.details.get("reason") == Some(&JsonValue::String("routing_snapshot_invalid".into()))),
            "missing, mismatched, or duplicate reference refused"
        );
    }
}

fn expect_choice_error(
    result: Result<(), wefton_foundation::core_error::WeftonError>,
    reason: &str,
    message: &str,
) {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    if matches!(reason, "task_class_invalid" | "task_class_conflict") {
        assert!(matches!(&result, Err(error)
            if error.details.get("key") == Some(&JsonValue::String("task_class".into()))));
    }
    assert!(
        matches!(result, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == message
        && error.details.get("reason") == Some(&JsonValue::String(reason.into())))
    );
}

#[test]
fn demanded_task_type_validation() {
    use wefton_feature_ports::model_choice::TaskType;
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, mut request)) = fixture else {
        return;
    };
    choice.requested.require_tier = true;
    choice.requested.task_type = Some(TaskType::Review);
    request.requested = choice.requested.clone();
    choice.choice_id = "pc_48c7bf98f0802fa7186bb9bedebbaf6bde9978e6b5863b2c7ba78e6375d44946".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    choice.requested.task_type = None;
    request.requested = choice.requested.clone();
    choice.choice_id = "pc_c9c485d7a35c9affdc358ad3991ef73d296bf3724fc3380d7ab1b88209baec0f".into();
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "task_type_invalid",
        "Invalid task type",
    );
}

#[test]
fn task_class_validation_and_conflict() {
    use wefton_feature_ports::model_choice::{routing_snapshot, validate_routing_snapshot};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, mut request)) = fixture else {
        return;
    };
    choice.requested.task_class = Some("A".into());
    request.requested = choice.requested.clone();
    choice.choice_id = "pc_b74376c8d57249d017110745a27307f09e89362783fb15b5e60022105c97681e".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.task_class = Some("B".into());
    let context = validate_routing_snapshot(snapshot);
    assert!(context.is_ok());
    let Ok(context) = context else { return };
    let mut conflicting = request.clone();
    conflicting.routing_context = context;
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &conflicting,
            None,
            None,
        ),
        "task_class_conflict",
        "Conflicting task class",
    );
    choice.requested.task_class = Some("E".into());
    request.requested = choice.requested.clone();
    choice.choice_id = "pc_8e517e5b55150ea8136791dbc0f604a45e45c33bbb53dd038da2e80b03b31d67".into();
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "task_class_invalid",
        "Invalid task class",
    );
}

#[test]
fn demanded_tier_reason_errors() {
    use wefton_feature_ports::model_choice::{TaskType, Tier};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    let cases = [
        (
            true,
            "pc_2e96d4ade5405659fb31a7e53564d9b2681a94eac1b043c1a53c5f4f93c8f141",
            "pc_c3f26b1d7e08ee8399f897153e0375b8060ec2a42ab7402afdd81b50c3bc7069",
            "tier_reason_required",
            "Tier reason required",
        ),
        (
            false,
            "pc_6f8f73b30919081dba2f83ac63adeb3e49f21ac26c4399fd97d074edbf01ea1d",
            "pc_6b6f7f2b38d94b6628368860ebbe72c9c00532e202d4a401eba449711b829b72",
            "task_tier_mismatch",
            "Task tier mismatch",
        ),
    ];
    assert!(cases.len() == 2);
    for (with_model, good_id, bad_id, reason, message) in cases {
        let mut choice = base.clone();
        let mut request = request.clone();
        choice.requested.require_tier = true;
        choice.requested.task_type = Some(TaskType::Review);
        if !with_model {
            choice.requested.model = None;
        }
        choice.recommended_tier = Some(Tier::Top);
        choice.tier_reason = Some("because".into());
        request.requested = choice.requested.clone();
        request.tier_reason = choice.tier_reason.clone();
        choice.choice_id = good_id.into();
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None
            )
            .is_ok()
        );
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None
            ),
            Ok(())
        ));
        choice.tier_reason = None;
        request.tier_reason = None;
        choice.choice_id = bad_id.into();
        expect_choice_error(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None,
            ),
            reason,
            message,
        );
    }
}

#[test]
fn matching_nonempty_tier_row_accepted() {
    use wefton_feature_ports::model_choice::{CatalogState, EffectiveTierSource, TierRow};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, mut tiers, request)) = fixture else {
        return;
    };
    choice.effective.cli_id = Some("cli-a".into());
    choice.choice_id = "pc_6c0dc10835ab739e2b316e27740c9754ba0ad619b4592eab6795f50917b1be92".into();
    tiers.rows.push(TierRow {
        runtime_key: "runtime-a".into(),
        canonical_model_id: "model-a".into(),
        cli_id: "cli-a".into(),
        effective_tier: None,
        untiered_reason: None,
        effective_source: EffectiveTierSource::Unknown,
        evidence: None,
        classification_override: None,
        conflicts: vec![],
        catalog_state: CatalogState::Listed,
    });
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let Some(row) = tiers.rows.first_mut() else {
        return;
    };
    row.cli_id = "other".into();
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "choice_identity_invalid",
        "Invalid choice identity",
    );
}

#[test]
fn candidate_effort_allowed_and_refused() {
    use wefton_feature_ports::model_choice::{
        RoutingCandidate, RoutingEffortEvidence, RoutingEffortSource, RoutingIdentity,
        routing_snapshot, validate_routing_snapshot,
    };
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, mut request)) = fixture else {
        return;
    };
    choice.effective.effort = Some("high".into());
    choice.choice_id = "pc_51438046b13903dd9efeca1cdbe56a4f05b926900799689d4d88b67f25c2444d".into();
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.retained = choice.effective.clone();
    snapshot.candidates.push(RoutingCandidate {
        identity: RoutingIdentity {
            runtime_key: "runtime-a".into(),
            model: Some("model-a".into()),
        },
        listing_revision: None,
        available: None,
        channel: None,
        channel_revision: None,
        vendor: None,
        efforts: Some(RoutingEffortEvidence {
            levels: vec!["high".into()],
            source: RoutingEffortSource::Cli,
            observed_at: request.proposed_at,
            current: None,
            role_default: None,
        }),
        effort_required: false,
        tier_provenance: None,
        prices_complete: false,
        sample_only: false,
        rank: 0,
        research_task_id: None,
    });
    let context = validate_routing_snapshot(snapshot.clone());
    assert!(context.is_ok());
    let Ok(context) = context else { return };
    request.routing_context = context;
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let Some(candidate) = snapshot.candidates.first_mut() else {
        return;
    };
    let Some(efforts) = candidate.efforts.as_mut() else {
        return;
    };
    efforts.levels = vec!["low".into()];
    let context = validate_routing_snapshot(snapshot);
    assert!(context.is_ok());
    let Ok(context) = context else { return };
    request.routing_context = context;
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "effort_not_in_model",
        "Effort not in model",
    );
}

#[test]
fn request_field_mismatches_refused() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((choice, tiers, request)) = fixture else {
        return;
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let mut actor = request.clone();
    actor.actor = "agent:other".into();
    let mut task = request.clone();
    task.task_id = Some("task-other".into());
    let mut classification = request.clone();
    classification.classification_reason = Some("other".into());
    let mut reason = request.clone();
    reason.tier_reason = Some("other".into());
    let mut time = request.clone();
    time.proposed_at += std::time::Duration::from_millis(1);
    let cases = [actor, task, classification, reason, time];
    assert_eq!(cases.len(), 5);
    for changed in cases {
        expect_choice_error(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &changed, None, None,
            ),
            "choice_request_mismatch",
            "Choice differs from request",
        );
    }
}

#[test]
fn zero_map_version_refused() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    choice.map_version = 0;
    choice.choice_id = "pc_fbdda3cf4eef07e69d09080d97ab8cc21cadf4b48229db689a44b5d0b29fdc79".into();
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "choice_shape_invalid",
        "Invalid choice shape",
    );
}

#[test]
fn unsafe_revision_refused() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    choice.policy_revision = 9_007_199_254_740_992;
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "choice_shape_invalid",
        "Invalid choice shape",
    );
}

#[test]
fn unrepresentable_proposal_time_refused() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let out_of_range =
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(253_402_300_800));
    assert!(out_of_range.is_some());
    let Some(out_of_range) = out_of_range else {
        return;
    };
    choice.proposed_at = out_of_range;
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "choice_shape_invalid",
        "Invalid choice shape",
    );
}

#[test]
fn choice_field_and_count_bounds() {
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&base, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&base, &tiers, &request, None, None),
        Ok(())
    ));
    let cases = [
        (
            "project_id",
            "boundary",
            "pc_380b50087609384779741fb04f884959f47a963975165e411d67e51c3cbf03df",
        ),
        (
            "project_id",
            "empty",
            "pc_be4381ed231fdda4c6ed696fb181d7d1065f13e3d4deba8b3167fb7da28abf5b",
        ),
        (
            "project_id",
            "long",
            "pc_abd25632cfd06309db6794a16789362da60ba3b9cc9291a1d09cf7cfa1f467c9",
        ),
        (
            "project_id",
            "control",
            "pc_eae2649bd9a36155f30a6b121f157adac60e503e197aea4b6a25b5b1c7cea259",
        ),
        (
            "actor",
            "boundary",
            "pc_8e66dd605fc55784eec5791969c2097bcb35ce674353def65d8b7a73215bff6e",
        ),
        (
            "actor",
            "empty",
            "pc_edb237bb324a1a0145265f3831a5592383b8df3e0ce939a127c586e1cf298859",
        ),
        (
            "actor",
            "long",
            "pc_4674bee068ec660388bc926709680ba3e1019468ef4264bdcdbe74704b1a0115",
        ),
        (
            "actor",
            "control",
            "pc_5f29d7155d694a63411e8f52f18a5887a6667548e323191639af3703b8e682a6",
        ),
        (
            "registry_revision",
            "boundary",
            "pc_800672cee2409a6ab254ef553f433822b8339e7f1cd94a0a95e3875be9c4c43b",
        ),
        (
            "registry_revision",
            "empty",
            "pc_f83f60660c260c5aac9d1314236e97157423dfd0a7b6b4d9b2236c62d7297503",
        ),
        (
            "registry_revision",
            "long",
            "pc_6dc376ba9e3e189956e032ce67e702f4e70182e3b6689027e55a9adb8def90a3",
        ),
        (
            "registry_revision",
            "control",
            "pc_1b7ad0b5a8503d8f0d888abfb6d6bd3487c48cb917271d3d1c7878aa4206b542",
        ),
        (
            "task_id",
            "boundary",
            "pc_201f5ec93b76168fbde6295f6d86fd98884eca504268e3753f9b6beb3cb4351e",
        ),
        (
            "task_id",
            "empty",
            "pc_98d19657bb74e58a3b51fe0b06d6a1a51899ef7f008ddd9d2e4befd627581999",
        ),
        (
            "task_id",
            "long",
            "pc_9baabea2f24c0fdf6fd5b166bb76af789f43ca781d58399943f64cfa0b45c992",
        ),
        (
            "task_id",
            "control",
            "pc_99de3505ba433aa7ed72f81d54edbd68a4da923f56af69549da00ff8c3ef59ab",
        ),
        (
            "override_ref",
            "boundary",
            "pc_98b63886e31f01f82483983dc5b33e66e926d4a336c122c92b9d9ac291904a3d",
        ),
        (
            "override_ref",
            "empty",
            "pc_b9a81e9238e43cb5d2ea1bd49830478d1950bd5f9a479caf8a1b323374a16de9",
        ),
        (
            "override_ref",
            "long",
            "pc_1c18838c65e3a3ae0c5352164d6126fdf875413e9a8dfb01feba69d6c6443fe3",
        ),
        (
            "override_ref",
            "control",
            "pc_dab38484d63cf5c22ec6b0406e7f94f7acd38f98f5a3d3ac8b13e3bf86e29037",
        ),
        (
            "evidence_refs",
            "boundary",
            "pc_f09b5691bf573429697f2002faaf45ca77cf19caafdbcd1a0162cbfa8785797d",
        ),
        (
            "evidence_refs",
            "empty",
            "pc_3fa62bde51ec222512ab356a046239179bdc3d1e93ed59bd54324ff0b7351a84",
        ),
        (
            "evidence_refs",
            "long",
            "pc_75f4abae5de84f0943721ce46ed4c6c3fb8d09ec72d43345e8815246cec12422",
        ),
        (
            "evidence_refs",
            "control",
            "pc_a5a51d28e765d8d0ef9965d3fb8f70419a1456594e1aeb9b17c1dcf554029b66",
        ),
        (
            "classification_reason",
            "boundary",
            "pc_ebb253d5b8eef31247d1341e9642ebb86054252a3dcc8e2f7eea720595d50537",
        ),
        (
            "classification_reason",
            "long",
            "pc_2571714e1b688391598b4fa05039ed4ad68867e73d5da58129cf90ebe153f44c",
        ),
        (
            "tier_reason",
            "boundary",
            "pc_38f450d27308dd0cadadc09a441fd58aac687a5c34c8f01e38fd4bb42cc5623e",
        ),
        (
            "tier_reason",
            "long",
            "pc_54cd36cbc4ea123432cd211fbabdf8722dcdcd206baf4a697b95aec2e14cbe19",
        ),
        (
            "count",
            "999",
            "pc_56c68f4d8195ee7b75bec0ca4dbc800ece7ba91c20e0afe5cfa2426383e69368",
        ),
        (
            "count",
            "1000",
            "pc_49cd35831eda9829921255ac0d233b47dbd6dbb2866f841268a831a77e3f6341",
        ),
        (
            "count",
            "1001",
            "pc_ac7ba57799cad177f883b67503c8d7e88d4746bbe7f9c6e9794d08776430384c",
        ),
        (
            "project_id",
            "control_low",
            "pc_109cd412bfac52c78eb48b8715c0c8378bc10e8c89c1e8c165617ffb3f09a74e",
        ),
        (
            "project_id",
            "control_high",
            "pc_1e49fd4b4bcff2752de039dd6fa9e826a09bb64c83a0c13b26f06dc8ac670686",
        ),
        (
            "actor",
            "control_low",
            "pc_a4abcfafec74e304759bf92c6d3f70382b667fdade189d74f844b8190f9b9fae",
        ),
        (
            "actor",
            "control_high",
            "pc_31eaf8d29bd46a25ef1f99504db73bb31cc6b10757c1fab273b97963eef2f2af",
        ),
        (
            "registry_revision",
            "control_low",
            "pc_15297887b6ff3ee4ed460cb2178053088588f7d207f8b29690a50701cabe99ad",
        ),
        (
            "registry_revision",
            "control_high",
            "pc_294c37b3fea12a80cc0c971698c4d6118f0efe0097fc958c1c33b1450d5b9f52",
        ),
        (
            "task_id",
            "control_low",
            "pc_18a2e7b8cf3b9324d51bdd1c9d85c8c6d9ce51d029d8b1ca90cec437afe269e6",
        ),
        (
            "task_id",
            "control_high",
            "pc_679e371e7b44f1c697c7381f269a7bc35e6bc84257edf553daba052e149f9a72",
        ),
        (
            "override_ref",
            "control_low",
            "pc_48110789bdf2f5bfdad62247daef1b5c3f1397e2e6c28c46512debac42c8d3c8",
        ),
        (
            "override_ref",
            "control_high",
            "pc_7a065f4b676b99aff1c4f3ed27dea2d97e0dcd4f2958364f55f36cb01385dc7b",
        ),
        (
            "evidence_refs",
            "control_low",
            "pc_595810e99b20dc25713f74ca55ffb9a9d2da613ef940f9e419fb5a200c8b2d65",
        ),
        (
            "evidence_refs",
            "control_high",
            "pc_46558f7de6c8843ed903e903318bf9510d29057bf51d4e45b18f81cb7fe9f43c",
        ),
        (
            "classification_reason",
            "near",
            "pc_22e031f0f621d01c5345ef704e0c7572389b9ad209282125b539001544866654",
        ),
        (
            "tier_reason",
            "near",
            "pc_106216cc4ad9d2de025be4c6abf0d56f87275c411ddfcdb5e20174ab04f2bafa",
        ),
    ];
    assert_eq!(cases.len(), 45);
    for (field, kind, id) in cases {
        let mut choice = base.clone();
        let mut request = request.clone();
        let value = match kind {
            "boundary" => "x".repeat(if field.ends_with("reason") { 2048 } else { 256 }),
            "long" => "x".repeat(if field.ends_with("reason") { 2049 } else { 257 }),
            "control" => "\u{007f}".into(),
            "control_low" => "\u{001f}".into(),
            "control_high" => "\u{009f}".into(),
            "near" => "x".repeat(2047),
            _ => String::new(),
        };
        match field {
            "project_id" => {
                choice.project_id = value.clone();
                request.project_id = value;
            }
            "actor" => {
                choice.actor = value.clone();
                request.actor = value;
            }
            "registry_revision" => choice.registry_revision = value,
            "task_id" => {
                choice.task_id = Some(value.clone());
                request.task_id = Some(value);
            }
            "override_ref" => choice.override_ref = Some(value),
            "evidence_refs" => choice.evidence_refs = vec![value],
            "classification_reason" => {
                choice.classification_reason = Some(value.clone());
                request.classification_reason = Some(value);
            }
            "tier_reason" => {
                choice.tier_reason = Some(value.clone());
                request.tier_reason = Some(value);
            }
            "count" => {
                let count = kind.parse::<usize>();
                assert!(count.is_ok());
                let Ok(count) = count else { return };
                choice.evidence_refs = vec!["x".into(); count];
            }
            _ => return,
        }
        choice.choice_id = id.into();
        let result = wefton_model_rules::choice::validate_proposed_choice(
            &choice, &tiers, &request, None, None,
        );
        if kind == "boundary" || kind == "near" || kind == "999" || kind == "1000" {
            assert!(result.is_ok(), "{field} {kind} accepted");
            assert!(matches!(result, Ok(())));
        } else {
            expect_choice_error(result, "choice_limits_invalid", "Invalid choice limits");
        }
    }
    let fields = ["actor", "registry_revision", "task_id", "override_ref"];
    assert_eq!(fields.len(), 4);
    for field in fields {
        let mut choice = base.clone();
        let mut request = request.clone();
        let value = "x".repeat(255);
        match field {
            "actor" => {
                choice.actor = value.clone();
                request.actor = value;
            }
            "registry_revision" => choice.registry_revision = value,
            "task_id" => {
                choice.task_id = Some(value.clone());
                request.task_id = Some(value);
            }
            "override_ref" => choice.override_ref = Some(value),
            _ => unreachable!(),
        }
        let body = manual_wire::body(&choice);
        assert!(body.is_some());
        let Some(body) = body else { return };
        let digest = wefton_foundation::core_error::canonical_body_digest(&body);
        assert!(digest.is_ok());
        let Ok((_, digest)) = digest else { return };
        choice.choice_id = format!("pc_{digest}");
        assert!(
            matches!(
                wefton_model_rules::choice::validate_proposed_choice(
                    &choice, &tiers, &request, None, None
                ),
                Ok(())
            ),
            "{field} 255 bytes"
        );
    }
}

#[test]
fn generated_reason_provenance_alternatives() {
    use wefton_feature_ports::model_choice::{
        ChoiceOrigin, SelectionSource, TaskType, Tier, routing_snapshot, validate_routing_snapshot,
    };
    use wefton_feature_ports::model_tuning::{
        DecisionKind, ObjectiveMode, TuningCell, TuningDecision, TuningRole, TuningSlot,
    };
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    let cases = [
        (
            "classification_unavailable",
            SelectionSource::UntieredFallback,
            ChoiceOrigin::Explicit,
            "pc_cb3d8fd86ca5bd369b4836a626382c2b72c9d6d1ecfbc153484d6e12fa1e9ca8",
            "pc_86d7eab550c7f4465633ff48e08218abb7c3b9dd98f6c414102f40f6382251f0",
        ),
        (
            "retained_review_choice",
            SelectionSource::ProductRetained,
            ChoiceOrigin::Review,
            "pc_6c5a390c2eb9d7ac5ecd6a286c4290298eaa5e6cf0bc5426a760a312b8469aeb",
            "pc_ea2311e0d94e2f2c0411ff7e930c8390c8cf7de2b4d83aec09b03a7ccf105194",
        ),
        (
            "retained_queued_choice",
            SelectionSource::ProductRetained,
            ChoiceOrigin::Queued,
            "pc_046683f4768f483832f310f504cc3174e7b8587437be806a4fc31edc9112cac7",
            "pc_de3bfe2895aebfb59af671e9ea8e941e29860cabde6a6ac959a644a4f7c1b82c",
        ),
        (
            "retained_f3",
            SelectionSource::RetainedF3,
            ChoiceOrigin::F3,
            "pc_b3fd4a6b70eac3b94e984b35c980391298c2d8858c4220149af424baf0dcbeea",
            "pc_0cc28224874ef64cbdafd15638f11c49aa5192f6d40334f16cd10bcfb4e48cb6",
        ),
    ];
    assert!(cases.len() == 4);
    for (reason, source, origin, good_id, bad_id) in cases {
        let mut choice = base.clone();
        choice.tier_reason = Some(reason.into());
        choice.selection_source = source;
        choice.choice_id = good_id.into();
        let mut snapshot = routing_snapshot(&request.routing_context).clone();
        snapshot.origin = origin;
        let context = validate_routing_snapshot(snapshot);
        assert!(context.is_ok());
        let Ok(context) = context else { return };
        let mut current = request.clone();
        current.routing_context = context;
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None
            )
            .is_ok()
        );
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None
            ),
            Ok(())
        ));
        choice.selection_source = SelectionSource::Legacy;
        choice.choice_id = bad_id.into();
        expect_choice_error(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None,
            ),
            "choice_request_mismatch",
            "Choice differs from request",
        );
        if reason != "classification_unavailable" {
            let mut snapshot = routing_snapshot(&current.routing_context).clone();
            snapshot.origin = ChoiceOrigin::Explicit;
            let context = validate_routing_snapshot(snapshot);
            assert!(context.is_ok());
            let Ok(context) = context else { return };
            current.routing_context = context;
            choice.selection_source = match reason {
                "retained_f3" => SelectionSource::RetainedF3,
                _ => SelectionSource::ProductRetained,
            };
            choice.choice_id = good_id.into();
            expect_choice_error(
                wefton_model_rules::choice::validate_proposed_choice(
                    &choice, &tiers, &current, None, None,
                ),
                "choice_request_mismatch",
                "Choice differs from request",
            );
        }
    }
    let decision = TuningDecision {
        version: 1,
        decision_id: "decision-a".into(),
        slot: TuningSlot {
            project_id: "project-a".into(),
            role: TuningRole::Worker,
            tier: Tier::Top,
        },
        task_type: TaskType::Review,
        batch: None,
        low_risk: false,
        automatic: false,
        scope_runtime: None,
        kind: DecisionKind::Keep,
        previous: None,
        chosen: Some(TuningCell {
            role: TuningRole::Worker,
            runtime_key: "runtime-a".into(),
            model: "model-a".into(),
            effort: None,
        }),
        current_changed: false,
        mode: ObjectiveMode::Money,
        compared: vec![],
        step: None,
        seed: 0,
        draws: vec![],
        reason: "reason".into(),
        actor: "agent:agent-a".into(),
        tuning_revision: 0,
        decided_at: request.proposed_at,
        event_id: "event-a".into(),
    };
    let mut choice = base;
    choice.tier_reason = Some("tuned:decision-a".into());
    choice.selection_source = SelectionSource::Tuned;
    choice.evidence_refs.push("decision-a".into());
    choice.choice_id = "pc_0389492a64a13a848f162068adc363aba8a13e81eee10bbd388868bb316f99e5".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&decision)
        )
        .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&decision)
        ),
        Ok(())
    ));
    let mut other = decision.clone();
    other.decision_id = "decision-b".into();
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(
            &choice,
            &tiers,
            &request,
            None,
            Some(&other),
        ),
        "choice_request_mismatch",
        "Choice differs from request",
    );
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        "choice_request_mismatch",
        "Choice differs from request",
    );
}

#[test]
fn task_class_accepting_alternatives() {
    use wefton_feature_ports::model_choice::{routing_snapshot, validate_routing_snapshot};
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((base, tiers, request)) = fixture else {
        return;
    };
    let cases = [
        (
            "B",
            "pc_1ec73dc3dbbdadcaac18076f20393ee71381bbf944047bc87738c9ef92452191",
        ),
        (
            "C",
            "pc_4303829359e8e13403cb752370db035a055eb351fb3c0667645d9ebf3c2b8a71",
        ),
        (
            "D",
            "pc_42cf701df428e2ea1f48a26b3d85185c2ae48977343092cdd38d7d75fd423b33",
        ),
    ];
    assert!(cases.len() == 3);
    for (class, id) in cases {
        let mut choice = base.clone();
        choice.requested.task_class = Some(class.into());
        choice.choice_id = id.into();
        let mut current = request.clone();
        current.requested = choice.requested.clone();
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None
            )
            .is_ok()
        );
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None
            ),
            Ok(())
        ));
        let mut snapshot = routing_snapshot(&current.routing_context).clone();
        snapshot.task_class = Some(class.into());
        let context = validate_routing_snapshot(snapshot.clone());
        assert!(context.is_ok());
        let Ok(context) = context else { return };
        current.routing_context = context;
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None
            )
            .is_ok()
        );
        assert!(matches!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None
            ),
            Ok(())
        ));
        snapshot.task_class = Some("A".into());
        let context = validate_routing_snapshot(snapshot);
        assert!(context.is_ok());
        let Ok(context) = context else { return };
        current.routing_context = context;
        expect_choice_error(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &current, None, None,
            ),
            "task_class_conflict",
            "Conflicting task class",
        );
    }
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.task_class = Some("A".into());
    let context = validate_routing_snapshot(snapshot);
    assert!(context.is_ok());
    let Ok(context) = context else { return };
    let mut current = request;
    current.routing_context = context;
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&base, &tiers, &current, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&base, &tiers, &current, None, None),
        Ok(())
    ));
}

#[test]
fn tier_row_identity_alternatives() {
    use wefton_feature_ports::model_choice::{
        CatalogState, EffectiveTierSource, Tier, TierRow, routing_snapshot,
        validate_routing_snapshot,
    };
    let fixture = manual_fixture();
    assert!(fixture.is_some());
    let Some((mut choice, mut tiers, request)) = fixture else {
        return;
    };
    choice.effective.cli_id = Some("cli-a".into());
    choice.choice_id = "pc_6c0dc10835ab739e2b316e27740c9754ba0ad619b4592eab6795f50917b1be92".into();
    let row = TierRow {
        runtime_key: "runtime-a".into(),
        canonical_model_id: "model-a".into(),
        cli_id: "cli-a".into(),
        effective_tier: None,
        untiered_reason: None,
        effective_source: EffectiveTierSource::Unknown,
        evidence: None,
        classification_override: None,
        conflicts: vec![],
        catalog_state: CatalogState::Listed,
    };
    tiers.rows.push(row.clone());
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    assert!((0..4).len() == 4);
    for change in 0..4 {
        let mut changed = tiers.clone();
        let Some(row) = changed.rows.first_mut() else {
            return;
        };
        match change {
            0 => row.runtime_key = "other".into(),
            1 => row.canonical_model_id = "other".into(),
            2 => row.cli_id = "other".into(),
            _ => row.effective_tier = Some(Tier::Top),
        }
        expect_choice_error(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &changed, &request, None, None,
            ),
            "choice_identity_invalid",
            "Invalid choice identity",
        );
    }
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.retained = choice.effective.clone();
    let context = validate_routing_snapshot(snapshot);
    assert!(context.is_ok());
    let Ok(context) = context else { return };
    let mut current = request;
    current.routing_context = context;
    tiers.rows.clear();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &current, None, None)
            .is_ok()
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &current, None, None),
        Ok(())
    ));
    tiers.rows.push(row);
    let Some(row) = tiers.rows.first_mut() else {
        return;
    };
    row.effective_tier = Some(Tier::Top);
    expect_choice_error(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &current, None, None),
        "choice_identity_invalid",
        "Invalid choice identity",
    );
}

use crate::u_n01_manual_choice_common::manual_fixture;
use wefton_feature_ports::model_choice::Tier;
use wefton_model_rules::choice::tier_reason_required;

#[test]
fn tier_reason_blank_scalars() {
    let blanks = [
        '\u{0009}', '\u{000a}', '\u{000b}', '\u{000c}', '\u{000d}', '\u{0020}', '\u{0085}',
        '\u{00a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}',
        '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}',
    ];
    assert!(blanks.len() == 25, "blank scalar count");
    for blank in blanks {
        let reason = blank.to_string();
        assert!(
            tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some(&reason), true),
            "fixed blank scalar needs reason"
        );
    }
    let all: String = blanks.into_iter().collect();
    assert!(
        tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some(&all), true),
        "all blanks"
    );
    assert!(
        tier_reason_required(None, Some(Tier::Top), None, true),
        "untiered needs reason"
    );
    assert!(
        tier_reason_required(None, Some(Tier::Top), Some(""), true),
        "empty reason"
    );
}

#[test]
fn tier_reason_nondemand_and_nonblank() {
    let reasons = ["mechanical review", "\u{200b}", "\u{feff}", " \u{200b} "];
    assert!(reasons.len() == 4, "nonblank reason count");
    for reason in reasons {
        assert!(
            !tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some(reason), true),
            "nonblank reason satisfies demand"
        );
    }
    assert!(
        !tier_reason_required(Some(Tier::Top), Some(Tier::Top), None, true),
        "same tier"
    );
    assert!(
        !tier_reason_required(None, None, None, true),
        "no recommendation"
    );
    assert!(
        !tier_reason_required(None, Some(Tier::Top), None, false),
        "no demand"
    );
}

#[test]
fn manual_vector_round_trip() {
    let (choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "manual literal digest accepted"
    );
}

#[test]
fn incorrect_choice_id_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.choice_id = "pc_bad".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice id"
        && error.details.get("reason") == Some(&JsonValue::String("choice_id_invalid".into()))),
        "fixed text"
    );
}

#[test]
fn mismatched_request_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.requested.model = Some("model-b".into());
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Choice differs from request"
        && error.details.get("reason")
            == Some(&JsonValue::String("choice_request_mismatch".into()))),
        "fixed text"
    );
}

fn fixed_json(value: serde_json::Value) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(value) => JsonValue::Bool(value),
        serde_json::Value::String(value) => JsonValue::String(value),
        serde_json::Value::Number(value) => match value.as_u64() {
            Some(value) => JsonValue::Number(JsonNumber::Unsigned(value)),
            None => panic!("unexpected fixed test number"),
        },
        serde_json::Value::Array(value) => {
            JsonValue::Array(value.into_iter().map(fixed_json).collect())
        }
        serde_json::Value::Object(value) => JsonValue::Object(
            value
                .into_iter()
                .map(|(key, value)| (key, fixed_json(value)))
                .collect(),
        ),
    }
}

#[test]
fn canonical_vector_exact_bytes_and_digest() {
    let (choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "canonical choice accepted"
    );
    let expected = concat!(
        r#"{"actor":"agent:agent-a","classification_reason":null,"effective":{"catalog_identity"#,
        r#"_reason":"not_in_catalog_legacy","cli_id":null,"effort":null,"model":"model-a","runt"#,
        r#"ime_key":"runtime-a","task_type":null,"tier":null},"evidence_refs":["no_tier_evidenc"#,
        r#"e"],"gate_outcomes":[],"map_version":1,"override_ref":null,"policy_revision":0,"proj"#,
        r#"ect_id":"project-a","proposed_at":"2026-11-14T00:00:00.000Z","recommended_tier":null"#,
        r#","registry_revision":"absent","requested":{"effort":null,"model":"model-a","require_"#,
        r#"tier":false,"runtime_key":"runtime-a","task_class":null,"task_type":null,"tier":null"#,
        r#"},"run_id":null,"selection_source":"legacy","stage":"proposed","task_id":null,"tier_"#,
        r#"reason":null,"version":1}"#,
    );
    let value: serde_json::Value = match serde_json::from_str(expected) {
        Ok(value) => value,
        Err(error) => panic!("invalid literal fixture: {error}"),
    };
    let (bytes, digest) =
        match wefton_foundation::core_error::canonical_body_digest(&fixed_json(value)) {
            Ok(value) => value,
            Err(error) => panic!("invalid canonical fixture: {}", error.message),
        };
    assert!(bytes == expected.as_bytes(), "fixed canonical bytes");
    assert!(
        format!("pc_{digest}")
            == "pc_8b3905df9521537fb6aa5b3ee330ad5837ca7d99fe150f7972c729ead565867e",
        "fixed canonical digest"
    );
}

#[test]
fn snapshot_project_mismatch_refused() {
    use wefton_feature_ports::model_choice::{
        AutomaticScope, RoutingRole, routing_snapshot, validate_routing_snapshot,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.automatic = Some(AutomaticScope {
        project_id: "project-a".into(),
        agent_id: "agent-a".into(),
        runtime_key: "runtime-a".into(),
    });
    snapshot.role = Some(RoutingRole::Author);
    snapshot.decision_revision = Some(1);
    request.routing_context = match validate_routing_snapshot(snapshot.clone()) {
        Ok(value) => value,
        Err(error) => panic!("invalid scope fixture: {}", error.message),
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    if let Some(scope) = &mut snapshot.automatic {
        scope.project_id = "project-b".into();
    }
    request.routing_context = match validate_routing_snapshot(snapshot) {
        Ok(value) => value,
        Err(error) => panic!("invalid scope fixture: {}", error.message),
    };
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid routing snapshot"
        && error.details.get("reason")
            == Some(&JsonValue::String("routing_snapshot_invalid".into()))),
        "fixed text"
    );
}

#[test]
fn structural_refusals() {
    use wefton_feature_ports::model_choice::{ProposedChoice, SelectionSource};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    type Case = (
        &'static str,
        fn(&mut ProposedChoice),
        &'static str,
        &'static str,
    );
    let cases: [Case; 4] = [
        (
            "version",
            |value| value.version = 2,
            "choice_shape_invalid",
            "Invalid choice shape",
        ),
        (
            "run",
            |value| value.run_id = Some("run-a".into()),
            "choice_shape_invalid",
            "Invalid choice shape",
        ),
        (
            "limit",
            |value| value.tier_reason = Some("x".repeat(2049)),
            "choice_limits_invalid",
            "Invalid choice limits",
        ),
        (
            "source",
            |value| value.selection_source = SelectionSource::RetainedF3,
            "choice_source_invalid",
            "Invalid choice source",
        ),
    ];
    assert!(cases.len() == 4, "all structural mutations present");
    for (_name, mutate, reason, message) in cases {
        let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None
            ) == Ok(()),
            "accepted control"
        );
        mutate(&mut choice);
        let got = wefton_model_rules::choice::validate_proposed_choice(
            &choice, &tiers, &request, None, None,
        );
        assert!(
            matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
            && error.message == message
            && error.details.get("reason") == Some(&JsonValue::String(reason.into()))),
            "fixed text"
        );
    }
}

#[test]
fn epoch_floor_vector() {
    let cases = [
        (
            std::time::UNIX_EPOCH - std::time::Duration::from_millis(1),
            "pc_66cedc2e986504eb9e1b4b872a6a3b8afffed1866a4f8f0e7dab37b94e7ae40a",
        ),
        (
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(1),
            "pc_e945e9205e4991d6783f47445ef67dc2e31cf11f512eb3dfd91ac42a70d3e03c",
        ),
    ];
    assert!(cases.len() == 2, "both epoch boundaries");
    for (at, id) in cases {
        let (mut choice, tiers, mut request) = manual_fixture().expect("manual fixture");
        choice.proposed_at = at;
        choice.choice_id = id.into();
        request.proposed_at = at;
        assert!(
            wefton_model_rules::choice::validate_proposed_choice(
                &choice, &tiers, &request, None, None
            ) == Ok(()),
            "millisecond floor"
        );
    }
}

#[test]
fn forged_identity_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.effective.cli_id = Some("other".into());
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice identity"
        && error.details.get("reason")
            == Some(&JsonValue::String("choice_identity_invalid".into()))),
        "fixed text"
    );
}

#[test]
fn snapshot_agent_mismatch_refused() {
    use wefton_feature_ports::model_choice::{
        AutomaticScope, RoutingRole, routing_snapshot, validate_routing_snapshot,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.automatic = Some(AutomaticScope {
        project_id: "project-a".into(),
        agent_id: "agent-a".into(),
        runtime_key: "runtime-a".into(),
    });
    snapshot.role = Some(RoutingRole::Author);
    snapshot.decision_revision = Some(1);
    request.routing_context = match validate_routing_snapshot(snapshot.clone()) {
        Ok(value) => value,
        Err(error) => panic!("invalid scope fixture: {}", error.message),
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    if let Some(scope) = &mut snapshot.automatic {
        scope.agent_id = "agent-b".into();
    }
    request.routing_context = match validate_routing_snapshot(snapshot) {
        Ok(value) => value,
        Err(error) => panic!("invalid scope fixture: {}", error.message),
    };
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid routing snapshot"
        && error.details.get("reason")
            == Some(&JsonValue::String("routing_snapshot_invalid".into()))),
        "fixed text"
    );
}

fn invalid_id_case(
    id: &str,
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    message: &str,
) -> bool {
    use wefton_foundation::core_error::JsonValue;
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    if wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
        != Ok(())
    {
        return false;
    }
    choice.choice_id = id.into();
    let result =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    matches!(result, Err(error) if error.code == code && error.message == message
        && error.details.get("reason") == Some(&JsonValue::String(reason.into())))
}

#[test]
fn invalid_choice_id_cases() {
    for (name, id) in [
        ("empty_choice_id_refused", ""),
        ("whitespace_choice_id_refused", " "),
        ("unicode_choice_id_refused", "\u{00e9}"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            invalid_id_case(
                id,
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "choice_id_invalid",
                "Invalid choice id",
            ),
            "fixed text (case {name})"
        );
    }
}

#[test]
fn zero_choice_version_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.version = 0;
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice shape"
        && error.details.get("reason") == Some(&JsonValue::String("choice_shape_invalid".into()))),
        "fixed text"
    );
}

fn valid_evidence_case(refs: Vec<String>, id: &str) -> bool {
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    if wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
        != Ok(())
    {
        return false;
    }
    choice.evidence_refs = refs;
    choice.choice_id = id.into();
    wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
        == Ok(())
}

#[test]
fn empty_evidence_list_accepted() {
    assert!(
        valid_evidence_case(
            vec![],
            "pc_e39b1e5ea9a41edc1aaec97bb1d935c157aff81bc761f828c01f314da6faeeb5",
        ),
        "empty evidence accepted"
    );
}

#[test]
fn duplicate_evidence_list_accepted() {
    assert!(
        valid_evidence_case(
            vec!["no_tier_evidence".into(), "no_tier_evidence".into()],
            "pc_216dbd5dc125c460a757aa3dc00125eb4aef0399b1cc7557e5412bc3d443dd87",
        ),
        "recorded evidence order accepted"
    );
}

#[test]
fn evidence_id_below_limit_accepted() {
    assert!(
        valid_evidence_case(
            vec!["x".repeat(255)],
            "pc_068c0f955a4fcb7c98be8311338bcc76e80906f1d952ef005c6da1a8f2f9a78d",
        ),
        "255 byte evidence accepted"
    );
}

#[test]
fn evidence_id_at_limit_accepted() {
    assert!(
        valid_evidence_case(
            vec!["x".repeat(256)],
            "pc_f09b5691bf573429697f2002faaf45ca77cf19caafdbcd1a0162cbfa8785797d",
        ),
        "256 byte evidence accepted"
    );
}

#[test]
fn evidence_id_above_limit_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    assert!(
        valid_evidence_case(
            vec!["x".repeat(256)],
            "pc_f09b5691bf573429697f2002faaf45ca77cf19caafdbcd1a0162cbfa8785797d",
        ),
        "accepted boundary control"
    );
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.evidence_refs = vec!["x".repeat(257)];
    choice.choice_id = "pc_75f4abae5de84f0943721ce46ed4c6c3fb8d09ec72d43345e8815246cec12422".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice limits"
        && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))),
        "fixed text"
    );
}

#[test]
fn no_registry_rows_accepted() {
    let (choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(tiers.rows.is_empty(), "no registry rows");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "retained choice accepted"
    );
}

fn request_project_case(
    project: &str,
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    message: &str,
) -> bool {
    use wefton_foundation::core_error::JsonValue;
    let (choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    if wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
        != Ok(())
    {
        return false;
    }
    request.project_id = project.into();
    let result =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    matches!(result, Err(error) if error.code == code && error.message == message
        && error.details.get("reason") == Some(&JsonValue::String(reason.into())))
}

#[test]
fn invalid_request_project_cases() {
    for (name, project) in [
        ("empty_request_project_refused", ""),
        ("blank_request_project_refused", " "),
        ("unicode_request_project_refused", "\u{00e9}"),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            request_project_case(
                project,
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "choice_request_mismatch",
                "Choice differs from request",
            ),
            "fixed text (case {name})"
        );
    }
}

#[test]
fn request_empty_candidates_accepted() {
    let (choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_feature_ports::model_choice::routing_snapshot(&request.routing_context)
            .candidates
            .is_empty(),
        "empty candidates"
    );
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
}

#[test]
fn request_optional_task_absent_accepted() {
    let (choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(request.task_id.is_none(), "no task");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
}

#[test]
fn request_normal_scope_accepted() {
    let (choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(request.project_id == "project-a", "fixture project");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
}

#[test]
fn blank_reason_empty() {
    assert!(
        tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some(""), true),
        "empty is blank"
    );
}

#[test]
fn blank_reason_absent() {
    assert!(
        tier_reason_required(Some(Tier::Working), Some(Tier::Top), None, true),
        "absence is blank"
    );
}

#[test]
fn reason_zero_is_nonblank() {
    assert!(
        !tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some("0"), true),
        "zero is nonblank"
    );
}

#[test]
fn reason_sign_is_nonblank() {
    assert!(
        !tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some("-"), true),
        "sign is nonblank"
    );
}

#[test]
fn repeated_blank_reason() {
    assert!(
        tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some("  "), true),
        "repeated blanks"
    );
}

#[test]
fn ordinary_reason_nonblank() {
    assert!(
        !tier_reason_required(Some(Tier::Working), Some(Tier::Top), Some("reason"), true),
        "nonblank reason"
    );
}

#[test]
fn request_epoch_accepted() {
    let (mut choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    request.proposed_at = std::time::UNIX_EPOCH;
    choice.proposed_at = std::time::UNIX_EPOCH;
    choice.choice_id = "pc_0efd33f4fd3f6b43ac95f34446e1bfca75f9530efefd61bf49f03cd8660b9e02".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "epoch request accepted"
    );
}

fn matching_project_case(
    length: usize,
    id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let (mut choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    let project = "x".repeat(length);
    choice.project_id = project.clone();
    request.project_id = project;
    choice.choice_id = id.into();
    wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
}

#[test]
fn request_project_below_limit_accepted() {
    assert!(
        matching_project_case(
            255,
            "pc_dca961ca8ed1d9b4c89414c99fc2047dab1bd6f931d0ff7e3804857f5b5fd765"
        ) == Ok(()),
        "255 byte project accepted"
    );
}

#[test]
fn request_project_at_limit_accepted() {
    assert!(
        matching_project_case(
            256,
            "pc_380b50087609384779741fb04f884959f47a963975165e411d67e51c3cbf03df"
        ) == Ok(()),
        "256 byte project accepted"
    );
}

#[test]
fn request_project_above_limit_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    assert!(
        matching_project_case(
            256,
            "pc_380b50087609384779741fb04f884959f47a963975165e411d67e51c3cbf03df"
        ) == Ok(()),
        "accepted boundary control"
    );
    let got = matching_project_case(
        257,
        "pc_abd25632cfd06309db6794a16789362da60ba3b9cc9291a1d09cf7cfa1f467c9",
    );
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice limits"
        && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))),
        "fixed text"
    );
}

#[test]
fn automatic_scope_control() {
    use wefton_feature_ports::model_choice::{
        AutomaticScope, RoutingRole, routing_snapshot, validate_routing_snapshot,
    };
    let (choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.automatic = Some(AutomaticScope {
        project_id: "project-a".into(),
        agent_id: "agent-a".into(),
        runtime_key: "runtime-a".into(),
    });
    snapshot.role = Some(RoutingRole::Author);
    snapshot.decision_revision = Some(1);
    request.routing_context = match validate_routing_snapshot(snapshot) {
        Ok(value) => value,
        Err(error) => panic!("invalid scope fixture: {}", error.message),
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "automatic scope control"
    );
}

#[test]
fn human_dispatch_without_human_dimensions_refused() {
    use wefton_feature_ports::model_choice::SelectionSource;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.selection_source = SelectionSource::HumanDispatch;
    choice.choice_id = "pc_f7f63cfc6ed6b4e827ff1a78edad416e8dfb9fe002b6b653e55bd0fba22b6382".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice source"
        && error.details.get("reason") == Some(&JsonValue::String("choice_source_invalid".into()))),
        "human dispatch requires dimensions"
    );
}

#[test]
fn forged_retained_f3_reason_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            == Ok(()),
        "accepted control"
    );
    choice.tier_reason = Some("retained_f3".into());
    choice.choice_id = "pc_0cc28224874ef64cbdafd15638f11c49aa5192f6d40334f16cd10bcfb4e48cb6".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Choice differs from request"
        && error.details.get("reason")
            == Some(&JsonValue::String("choice_request_mismatch".into()))),
        "retained reason requires matching source and origin"
    );
}

#[test]
fn retained_reference_required_once() {
    use wefton_feature_ports::model_choice::{routing_snapshot, validate_routing_snapshot};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, mut request) = manual_fixture().expect("manual fixture");
    let mut snapshot = routing_snapshot(&request.routing_context).clone();
    snapshot.retained_request_ref = Some("retained_request:rr-1".into());
    let result = validate_routing_snapshot(snapshot);
    assert!(result.is_ok(), "valid snapshot");
    let Ok(context) = result else { return };
    request.routing_context = context;
    choice.evidence_refs.push("retained_request:rr-1".into());
    choice.choice_id = "pc_7a97784aeb39e16ba002182c64a0078f291e392cfb384ed86de2c98fe81abe91".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok(),
        "accepted control"
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let mut absent = choice.clone();
    absent.evidence_refs.pop();
    absent.choice_id = "pc_8b3905df9521537fb6aa5b3ee330ad5837ca7d99fe150f7972c729ead565867e".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&absent, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput && error.message == "Invalid routing snapshot" && error.details.get("reason") == Some(&JsonValue::String("routing_snapshot_invalid".into()))),
        "missing reference"
    );
    choice.evidence_refs.push("retained_request:rr-1".into());
    choice.choice_id = "pc_dd677e1808971efac4a4fe65c6326b47328a8c1ce549daaad8d6f769939a6b40".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput && error.message == "Invalid routing snapshot" && error.details.get("reason") == Some(&JsonValue::String("routing_snapshot_invalid".into()))),
        "duplicate reference"
    );
}

#[test]
fn gate_record_id_and_reason_limits() {
    use wefton_feature_ports::model_choice::{Gate, GateKind, GateOutcome};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let (mut choice, tiers, request) = manual_fixture().expect("manual fixture");
    choice.gate_outcomes.push(Gate {
        gate: GateKind::Authority,
        owner: "owner".into(),
        revision: 1,
        outcome: GateOutcome::Pass,
        project_id: "project-a".into(),
        actor: "agent:agent-a".into(),
        runtime_key: "runtime-a".into(),
        canonical_model_id: Some("model-a".into()),
        binding_id: "binding".into(),
        task_id: None,
        request_scope: "scope".into(),
        record_id: "record".into(),
        evaluation_id: "evaluation".into(),
        observed_at: request.proposed_at,
        valid_until: request.proposed_at,
        reason: "ok".into(),
        reset_at: None,
    });
    choice.choice_id = "pc_f5c956ff8065b4a4861e08abdbd3a2dd88877641e2c77d7dcad7b71c22eee376".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok(),
        "accepted control"
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let mut empty = choice.clone();
    let Some(gate) = empty.gate_outcomes.first_mut() else {
        return;
    };
    gate.record_id.clear();
    empty.choice_id = "pc_c13613f0b462ce7643c0ee9698b47357f525943a6a071ddbc02fd98372bd3c53".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&empty, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice limits" && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))),
        "empty record ID"
    );
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.reason = "x".repeat(2049);
    choice.choice_id = "pc_cb95fda58918b03256f458555fe7c8a5ff54edc8bcdaf7623eb339ff61c3d84b".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput && error.message == "Invalid choice limits" && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))),
        "oversized gate reason"
    );
}

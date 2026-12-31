//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use wefton_agents::agent_lifecycle::validate_spawn_model;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::{ErrorCode, JsonValue as J};
use wefton_model_rules::model_policy::{
    self, CatalogEntry, ModelAssignment, ModelAssignments, ModelPolicy, RoleAssignments,
};
use wefton_sessions::session_command::parse_session_command;
use wefton_transports::session_oneshot::{OneShotSessionOptions, map_one_shot_launch};

const SECRET: &str = "__SYNTHETICSECRET__";

fn assert_absent(error: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        !error.message.contains(SECRET),
        "supplied value echoed in error message"
    );
    assert!(
        !format!("{error:?}").contains(SECRET),
        "supplied value echoed in error debug"
    );
}

fn strings(values: &[&str]) -> J {
    J::Array(values.iter().map(|s| J::String((*s).into())).collect())
}

fn pi_manifest() -> J {
    J::Object(BTreeMap::from([
        ("driver".into(), J::String("structured-cli".into())),
        ("executable".into(), J::String("pi".into())),
        ("adapter".into(), J::String("pi".into())),
        ("args".into(), strings(&["-p", "{prompt}"])),
        (
            "output".into(),
            J::Object(BTreeMap::from([(
                "format".into(),
                J::String("events".into()),
            )])),
        ),
    ]))
}

fn oneshot_options() -> OneShotSessionOptions {
    OneShotSessionOptions {
        cwd: "/tmp".into(),
        model: Some("m1".into()),
        effort: Some("high".into()),
        options: BTreeMap::new(),
        placeholders: BTreeMap::new(),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

fn spawn_request() -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: "/".into(),
        environment: BTreeMap::new(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

fn catalog_row(model: &str) -> CatalogEntry {
    CatalogEntry {
        cli: "tool".into(),
        model: model.into(),
        efforts: vec!["high".into()],
        cli_id: None,
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

fn spawn_policy(catalog: Vec<CatalogEntry>) -> ModelPolicy {
    ModelPolicy {
        catalog,
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::from([(
                "tool".into(),
                RoleAssignments {
                    leader: None,
                    worker: None,
                    reviewer: None,
                },
            )]),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::new(),
        task_tier_map: None,
        revision: 1,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}

fn assignment(model: &str, effort: Option<&str>) -> ModelAssignment {
    ModelAssignment {
        model: model.into(),
        effort: effort.map(str::to_string),
    }
}

fn policy_fixture() -> ModelPolicy {
    ModelPolicy {
        catalog: vec![CatalogEntry {
            cli: "cli".into(),
            model: "Model A".into(),
            efforts: vec!["high".into()],
            cli_id: None,
            price: None,
            effort_multipliers: None,
            tier_evidence: None,
            tier_override: None,
            available: None,
            discovery_source: None,
            raw_ids: Vec::new(),
            tier_provenance: None,
            price_provenance: None,
            usage_provenance: None,
            research_state: None,
            alias_for: None,
            probed_at: None,
            probed_binary_hash: None,
            probed_sign_in: None,
        }],
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::from([(
                "cli".into(),
                RoleAssignments {
                    leader: None,
                    worker: None,
                    reviewer: None,
                },
            )]),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::new(),
        task_tier_map: None,
        revision: 1,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}

#[test]
fn rt6a_f1_mapper_supplied_model_redacted() {
    let mut opts = oneshot_options();
    opts.model = Some(SECRET.into());
    let error = map_one_shot_launch(&pi_manifest(), &opts, "hello", spawn_request())
        .expect_err("expected InvalidInput");
    assert_absent(&error);
    assert!(
        error.message.contains("model"),
        "refusal names the option field"
    );
}

#[test]
fn rt6a_f1_spawn_supplied_model_redacted() {
    let error = validate_spawn_model(
        &spawn_policy(vec![catalog_row("fixture")]),
        "tool",
        Some(SECRET),
        None,
    )
    .expect_err("expected InvalidInput");
    assert_absent(&error);
}

#[test]
fn rt6a_f1_policy_assignment_model_redacted() {
    let mut p = policy_fixture();
    p.assignments.runtimes.get_mut("cli").unwrap().worker = Some(assignment(SECRET, None));
    let error = model_policy::validate_model_policy(&p).expect_err("expected InvalidInput");
    assert_absent(&error);
}

#[test]
fn rt6a_f1_session_flag_value_redacted() {
    let args = vec![
        "run".to_string(),
        "--agent".to_string(),
        "a".to_string(),
        "--poll-ms".to_string(),
        SECRET.to_string(),
    ];
    let error = parse_session_command(&args).unwrap_err();
    assert_absent(&error);
    assert!(
        error.message.contains("invalid --poll-ms"),
        "refusal names the flag"
    );
}

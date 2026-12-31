//! ACCEPTANCE:
#![cfg(target_os = "linux")]
#![allow(dead_code)]

use crate::harness;

const PROJECT: &str = "project_4123456789abcdef0123456789abcdef";

fn pass_request(
    h: &harness::Prod,
) -> wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest {
    wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest {
        data_dir: h.data_dir().to_path_buf(),
        project_id: Some(PROJECT.into()),
        actor: "human:operator".into(),
        apply_models: false,
        dry_run: false,
        kinds: Vec::new(),
        agent_ids: None,
        force: false,
        only: Vec::new(),
        now: std::time::SystemTime::now(),
    }
}

#[test]
#[rustfmt::skip]
fn maintenance_example_reports_pass_parts() {
    let h = harness::Prod::new();
    h.seed_project("project_4123456789abcdef0123456789abcdef");
    let request = wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest { data_dir: h.data_dir().to_path_buf(), project_id: Some("project_4123456789abcdef0123456789abcdef".into()), actor: "human:operator".into(), apply_models: false, dry_run: false, kinds: Vec::new(), agent_ids: None, force: false, only: Vec::new(), now: std::time::SystemTime::now() };
    let result = h.run_maintenance(&request, &harness::maintenance::default_steps()).expect("production run_maintenance runs");
    assert!(!result.parts.is_empty(), "production steps reported");
}

#[test]
fn maintenance_run_writes_pass_audit() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let request = wefton_maintenance::ops_maintenance_steps::MaintenanceRunRequest {
        data_dir: h.data_dir().to_path_buf(),
        project_id: Some(PROJECT.into()),
        actor: "human:operator".into(),
        apply_models: false,
        dry_run: false,
        kinds: Vec::new(),
        agent_ids: None,
        force: false,
        only: Vec::new(),
        now: std::time::SystemTime::now(),
    };
    let steps = harness::maintenance::default_steps();
    let result = h
        .run_maintenance(&request, &steps)
        .expect("production run_maintenance runs");
    assert!(!result.parts.is_empty(), "production steps reported");

    let audit =
        std::fs::read_to_string(h.data_dir().join("audit.log")).expect("real audit log exists");
    let pass = audit
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("audit line is JSON"))
        .find(|event| event["action"] == "maintenance.pass");
    let pass = pass.expect("production maintenance.pass audit event");
    assert_eq!(pass["actor"], "human:operator");
}

#[test]
fn maintenance_pass_runs_through_production() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let request = wefton_maintenance::ops_maintenance::MaintenancePassRequest {
        data_dir: h.data_dir().to_path_buf(),
        project_id: PROJECT.into(),
        actor: "human:operator".into(),
        apply_models: false,
        now: std::time::SystemTime::now(),
    };
    let result = h
        .run_maintenance_pass(&request)
        .expect("production run_maintenance_pass runs");
    assert!(
        result.retention.is_some(),
        "production retention computed: {result:?}"
    );
}

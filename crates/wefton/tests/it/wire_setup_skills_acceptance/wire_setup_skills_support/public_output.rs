use super as harness;
use super::super::{machine_input, rig};
use std::path::Path;
use std::sync::Arc;
use wefton_setup::operations::run_setup_operation;
use wefton_setup_rules::front_args::SetupOperation;

const MARKER: &str = "ghp_fixture";

fn assert_parser_diagnostic(scenario: &str, message: &str) {
    let tmp = harness::fixture_root("parser");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    harness::sandbox_done(&data);
    let out = harness::spawn_child(scenario, &data, Path::new(MARKER), &[]);
    assert!(!out.contains(MARKER), "setup diagnostic exposed its input");
    assert!(
        out.contains(message),
        "expected a fixed bilingual diagnostic"
    );
}

#[test]
fn wire_unknown_operation_is_private() {
    assert_parser_diagnostic("operation_name", "unknown setup operation / 未知的設定操作");
}

#[test]
fn wire_unknown_operation_flag_is_private() {
    assert_parser_diagnostic("operation_flag", "unknown setup flag / 未知的設定旗標");
}

#[test]
fn wire_skills_omits_private_choices() {
    let rig = rig("private-choice");
    let private = rig._tmp.path().join(MARKER);
    let override_dir = format!("{}:{}", rig.target.display(), private.display());
    let overridden = harness::spawn_child(
        "skills_list",
        &rig.data,
        &rig.target,
        &[("WEFTON_SKILLS_DIR", &override_dir)],
    );
    std::fs::create_dir_all(rig.home.join(format!(".{MARKER}")).join("skills")).unwrap();
    let discovered = harness::spawn_child(
        "skills_list",
        &rig.data,
        &rig.target,
        &[("HOME", rig.home.to_str().unwrap())],
    );
    assert!(
        [&overridden, &discovered]
            .iter()
            .all(|out| !out.contains(MARKER)),
        "skills choices exposed a credential-shaped path"
    );
    for out in [&overridden, &discovered] {
        assert!(out.contains(r#""choices":["skip","#), "expected a list");
    }
    assert!(overridden.contains(rig.target.to_str().unwrap()));
    assert!(discovered.contains("/.claude/skills"));
}

#[test]
fn wire_skills_copy_refuses_private_source() {
    use wefton_setup::front::{SetupExitCode, route_setup_front, setup_fronts};

    let rig = rig("private-source");
    let source = rig._tmp.path().join(MARKER);
    std::fs::rename(&rig.source, &source).unwrap();
    let fronts = setup_fronts(
        rig.state.clone(),
        Arc::new(rig.ops.clone().with_skill_source(Some(source))),
        "test".into(),
    );
    let args = harness::copy_args(&rig.target, true, false);
    let input = machine_input(&rig, None, false, false);
    let mut exits = Vec::new();
    let mut lines = Vec::new();
    let destination = rig.target.join("wefton");
    let mut created = false;
    for exists in [false, true] {
        if exists {
            std::fs::create_dir_all(&destination).unwrap();
        }
        exits.push(
            route_setup_front(
                &fronts,
                &args,
                &[],
                &harness::package(),
                &input,
                &mut |_| panic!("the operation does not prompt"),
                &mut |line| lines.push(line.to_owned()),
            )
            .unwrap(),
        );
        if !exists {
            created = destination.exists();
        }
    }
    assert!(
        lines.iter().all(|line| !line.contains(MARKER)),
        "the operation front exposed a credential-shaped source path"
    );
    assert_eq!(exits, [SetupExitCode::Invalid; 2]);
    assert_eq!(lines, [r#"{"available":false}"#; 2]);
    assert!(!created, "copy created the destination");
    assert_eq!(std::fs::read_dir(destination).unwrap().count(), 0);
}

#[test]
fn wire_skills_copy_refuses_private_destination() {
    let rig = rig("private-destination");
    let target = rig._tmp.path().join("password=");
    std::fs::create_dir(&target).unwrap();
    let ops = harness::real_operations(
        rig.state.clone(),
        &Arc::new(wefton_feature_ports::compose::service_handles(&rig.graph)),
        rig.home.clone(),
        Some(target.to_string_lossy().into_owned()),
        Some(rig.source.clone()),
    );
    let result = run_setup_operation(
        &ops,
        SetupOperation::SkillsCopy,
        &harness::copy_args(&target, true, false),
        None,
    )
    .unwrap();
    assert!(
        harness::is_unavailable(&result),
        "a derived private path was accepted"
    );
    assert!(!target.join("wefton").exists(), "copy mutated the target");
}

//! Space limit acceptance tests (Linux). Every test here must fail
//! when its change is reverted; the revert check is documented per test.

use super::*;
use crate::n01_commands::imp::{self, agents_of, inputs_of, with_services};
use std::io::Write;
use std::path::PathBuf;
use wefton_feature_ports::commands::GlobalContext;
use wefton_isolation_rules::space_budget::{HostCaps, SpaceBudget};

const SANDBOX: &str = r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn rig() -> (tempfile::TempDir, GlobalContext, String) {
    use std::sync::Arc;
    use wefton_projects::project_store::{OpenProjectRequest, open_project, project_store};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("sandbox.json"), SANDBOX).unwrap();
    let mut context = GlobalContext {
        data_dir: root,
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let project = with_services(&context, None, |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let store = project_store(
            state.state.clone(),
            agents_of(handles)?,
            execution.clock.clone(),
            execution.status_exclusion.clone(),
            (handles.clone(), handles.clone()),
            (handles.clone(), execution.backend.clone()),
            (
                execution.process.clone(),
                (
                    Arc::new(crate::app_entry::n01_project::FsPathProbe {
                        filesystem: state.filesystem.clone(),
                    }),
                    execution.child_environment.clone(),
                    "linux".into(),
                    execution.git_run.clone(),
                ),
            ),
        );
        Ok(open_project(
            &store,
            &OpenProjectRequest {
                checks_source: None,
                name: "inv".into(),
                repo: None,
                policy: None,
                actor: "human:test".into(),
                now: std::time::SystemTime::now(),
                main_ref: None,
                verified_git_folder: None,
            },
        )?
        .id)
    })
    .unwrap();
    context.project = Some(project.clone());
    (temp, context, project)
}

pub(crate) fn insert_agent(
    context: &GlobalContext,
    project: &str,
    id: &str,
    role: &str,
    worktree: Option<&str>,
) {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        let mut fields = BTreeMap::new();
        fields.insert("projectId".to_string(), text(project));
        fields.insert("role".to_string(), text(role));
        fields.insert("runtimePluginId".to_string(), text("codex"));
        fields.insert("status".to_string(), text("IDLE"));
        fields.insert(
            "worktree".to_string(),
            worktree.map(text).unwrap_or(JsonValue::Null),
        );
        let row = wefton_state_ports::store::InsertRecord {
            id: id.to_string(),
            fields,
        };
        if state
            .state
            .project_store(project)?
            .insert("agents", &row)
            .is_err()
        {
            state.state.store().insert("agents", &row)?;
        }
        Ok(())
    })
    .unwrap();
}

fn run_spaces(context: &GlobalContext, extra: &[&str]) -> (String, String) {
    let mut argv: Vec<String> = vec!["project".into(), "limits".into(), "spaces".into()];
    argv.extend(extra.iter().map(|word| word.to_string()));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    match imp::project(&argv, context, &mut stdout) {
        Ok(_) => {}
        Err(error) => {
            let _ = writeln!(
                stderr,
                "error: {}{}",
                error.message,
                wefton_cli::cli_output::refusal_detail_suffix(&error)
            );
        }
    }
    (
        String::from_utf8(stdout).unwrap(),
        String::from_utf8(stderr).unwrap(),
    )
}

fn stored_limits_of(context: &GlobalContext, project: &str) -> JsonValue {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        let record = state.state.store().get("projects", project)?.unwrap();
        let JsonValue::Object(policy) = &record.fields["policy"] else {
            panic!("no policy");
        };
        Ok(policy.get("limits").cloned().unwrap_or(JsonValue::Null))
    })
    .unwrap()
}

fn audit_len(context: &GlobalContext, project: &str) -> usize {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok(state.state.audit().read_since(0, &mut |_| {})?.len())
    })
    .unwrap()
}

fn launch_count(context: &GlobalContext, project: &str, space: &str) -> usize {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok(launch_rows_for_space(state.state.as_ref(), project, space)?.len())
    })
    .unwrap()
}

fn linux_budget() -> SpaceBudget {
    // The synthetic scope samples below describe a fixed standalone helper.
    wefton_isolation_rules::space_budget::resolve_leader_check(
        &JsonValue::Null,
        None,
        &HostCaps {
            logical_cpus: 8,
            windows: false,
        },
    )
    .unwrap()
}

fn sample_full() -> wefton_process::space_observe::CgroupSample {
    wefton_process::space_observe::CgroupSample {
        memory_current: Some(100),
        memory_peak: Some(200),
        memory_max: Some(6 * 1024 * 1024 * 1024),
        cpu_used_usec: Some(300),
        cpu_throttled_usec: Some(0),
        cpu_periods: Some(100),
        cpu_throttled_periods: Some(0),
        cpu_quota: Some(20000),
        cpu_period: Some(100000),
        cpu_weight: Some(25),
        pids_current: Some(7),
        pids_peak: Some(9),
        pids_max: Some(256),
        oom_kill: Some(0),
        pids_max_events: Some(0),
    }
}

#[test]
fn inv_two_spaces_text_json_equal() {
    let (_temp, context, project) = rig();
    // One space with limits set by command, one on defaults.
    let mut out = Vec::new();
    let argv: Vec<String> = [
        "project",
        "limits",
        "set",
        "memory.worker=4g",
        "disk.worker=16g",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    imp::project(&argv, &context, &mut out).unwrap();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    insert_agent(&context, &project, "agent_r1", "reviewer", None);
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.starts_with(&format!("project {project} spaces 2\n")),
        "{text_out}"
    );
    assert!(
        text_out.contains("agent_w1 worker memory 4g project_limits"),
        "{text_out}"
    );
    assert!(
        text_out.contains("agent_w1 worker disk 16g project_limits"),
        "{text_out}"
    );
    assert!(
        text_out.contains("agent_r1 reviewer memory 2g role_default"),
        "{text_out}"
    );
    assert!(
        text_out.contains("agent_r1 reviewer disk 8g role_default"),
        "{text_out}"
    );
    assert!(text_out.contains("tasks"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let spaces = parsed["spaces"].as_array().unwrap();
    assert_eq!(spaces.len(), 2);
    let worker = spaces.iter().find(|s| s["spaceId"] == "agent_w1").unwrap();
    assert_eq!(worker["configured"]["memory"]["value"], "4g");
    assert_eq!(worker["configured"]["memory"]["source"], "project_limits");
    assert_eq!(worker["configured"]["disk"]["value"], "16g");
    assert_eq!(worker["configured"]["processes"]["unit"], "tasks");
    let reviewer = spaces.iter().find(|s| s["spaceId"] == "agent_r1").unwrap();
    assert_eq!(reviewer["configured"]["memory"]["value"], "2g");
    assert_eq!(reviewer["configured"]["memory"]["source"], "role_default");
    assert_eq!(reviewer["applied"]["status"], "not_applied");
    assert_eq!(reviewer["applied"]["fallback"], "launch_refused");
    // Revert check: without the disk section the set fails; without the
    // resolver the sources collapse to one value.
}

#[test]
fn inv_read_changes_nothing() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let before_limits = stored_limits_of(&context, &project);
    let before_audit = audit_len(&context, &project);
    let (text_out, _) = run_spaces(&context, &[]);
    let (json_out, _) = run_spaces(&context, &["--json"]);
    assert!(!text_out.is_empty() && !json_out.is_empty());
    assert_eq!(stored_limits_of(&context, &project), before_limits);
    assert_eq!(audit_len(&context, &project), before_audit);
    assert_eq!(launch_count(&context, &project, "agent_w1"), 0);
    // Revert check: any store write or audit append in the read path moves
    // one of the three counters.
}

#[test]
fn inv_unknown_space_refuses() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let before_audit = audit_len(&context, &project);
    let (stdout, stderr) = run_spaces(&context, &["--space", "agent_nope"]);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("reason=space_unknown"), "{stderr}");
    assert!(stderr.contains("沒有這個空間"), "{stderr}");
    let (_, stderr_json) = run_spaces(&context, &["--space", "agent_nope", "--json"]);
    assert!(
        stderr_json.contains("reason=space_unknown"),
        "{stderr_json}"
    );
    assert!(stderr_json.contains("沒有這個空間"), "{stderr_json}");
    assert_eq!(audit_len(&context, &project), before_audit);
    // Revert check: without the membership check the command prints an empty
    // inventory with exit success instead of refusing.
}

#[test]
fn inv_unenforceable_never_enforced() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    // The scope answers with usage counters, but neither `memory.max` nor
    // `cpu.max` reads back: both limits are unenforceable here, and only
    // the pids cap (which did read back) may show as a hard cap.
    let mut sample = sample_full();
    sample.memory_max = None;
    sample.cpu_quota = None;
    sample.cpu_period = None;
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_w1",
            &linux_budget(),
            None,
            now_ms(),
            "agent:agent_w1",
        )?;
        Ok(())
    })
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    // CPU usage alone carries no evidence of a quota or weight.
    assert!(text_out.contains("applied sampled"), "{text_out}");
    assert!(
        text_out.contains("applied 6g sampled cgroup_scope"),
        "{text_out}"
    );
    assert!(
        text_out.contains("applied 256 tasks hard_cap"),
        "{text_out}"
    );
    assert!(!text_out.contains("applied 6g hard_cap"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let space = &parsed["spaces"][0];
    assert_eq!(space["applied"]["cpuEnforcement"], "sampled");
    assert_eq!(space["applied"]["cpuReason"], "cpu_controller_missing");
    assert_eq!(space["applied"]["memory"]["enforcement"], "sampled");
    assert_eq!(
        space["applied"]["memory"]["reason"],
        "memory_controller_missing"
    );
    assert_eq!(space["applied"]["processes"]["enforcement"], "hard_cap");
    // Revert check: deriving enforcement from configuration prints hard_cap
    // for every resource instead.
}

#[test]
fn missing_cpu_controller_downgrades_through_reconcile() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_capped", "worker", None);
    insert_agent(&context, &project, "agent_uncapped", "worker", None);
    let at = now_ms();
    for space in ["agent_capped", "agent_uncapped"] {
        with_services(&context, Some(&project), |set, _| {
            let (state, _) = inputs_of(set)?;
            record_applied(
                state.state.as_ref(),
                &project,
                space,
                "tree_1",
                "cgroup_scope",
                "whole_space",
                &linux_budget(),
                &LaunchBaseline::default(),
                &format!("agent:{space}"),
                at,
            )?;
            Ok(())
        })
        .unwrap();
    }
    // Both samples carry `cpu.stat` usage (present in every cgroup); only
    // the capped tree has a numeric `cpu.max` quota.
    for (space, quota) in [("agent_capped", true), ("agent_uncapped", false)] {
        let mut sample = sample_full();
        if !quota {
            sample.cpu_quota = None;
            sample.cpu_period = None;
        }
        wefton_process::space_observe::write_observation(
            &context.data_dir,
            space,
            "tree_1",
            now_ms(),
            &sample,
            0,
            None,
            false,
            Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
        )
        .unwrap();
    }
    // Views compute the state; no stored downgrade is needed.
    let (text_out, _) = run_spaces(&context, &[]);
    // The worker default follows the machine, so the expected figure is
    // resolved the same way the display resolves it; the formula itself
    // is pinned with fixed inputs by the policy unit tests.
    let host = HostCaps::linux();
    let display = wefton_isolation_rules::space_budget::resolve_with(
        &JsonValue::Null,
        None,
        "worker",
        &host,
        &wefton_isolation_rules::space_budget::ResolveOpts {
            review_builds: false,
            is_check: false,
        },
    )
    .unwrap();
    assert!(
        text_out.contains(&format!(
            "agent_capped worker cpu {:.1} cores",
            display.cpu_cores
        )),
        "{text_out}"
    );
    // The scope without a CPU controller reports only sampled usage.
    assert!(text_out.contains("applied sampled"), "{text_out}");
    assert!(text_out.contains("applied 2000bp hard_cap"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let spaces = parsed["spaces"].as_array().unwrap();
    let capped = spaces
        .iter()
        .find(|s| s["spaceId"] == "agent_capped")
        .unwrap();
    let uncapped = spaces
        .iter()
        .find(|s| s["spaceId"] == "agent_uncapped")
        .unwrap();
    assert_eq!(capped["applied"]["cpuEnforcement"], "hard_cap");
    assert_eq!(capped["applied"]["cpuReason"], "scope_limit_confirmed");
    assert_eq!(uncapped["applied"]["cpuEnforcement"], "sampled");
    assert_eq!(uncapped["applied"]["cpuReason"], "cpu_controller_missing");
    // Revert check: keying the downgrade off `cpu.stat` leaves the uncapped
    // tree at `hard_cap`, since `usage_usec` is present either way.
}

#[test]
fn memory_at_cap_no_breach() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    // At both caps, but no kernel counter fired: atCap, never a breach.
    let mut sample = sample_full();
    sample.memory_current = Some(6 * 1024 * 1024 * 1024);
    sample.pids_current = Some(256);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_w1",
            &linux_budget(),
            None,
            now_ms(),
            "agent:agent_w1",
        )
    })
    .unwrap();
    assert!(outcome.breaches.is_empty(), "{outcome:?}");
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("atCap"), "{text_out}");
    // Revert check: comparing usage against the cap instead of the counters
    // records memory and processes breaches here.
}

#[test]
fn restart_mid_breach_records_once() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    let mut sample = sample_full();
    sample.oom_kill = Some(1);
    sample.memory_peak = Some(7 * 1024 * 1024 * 1024);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    for _ in 0..3 {
        final_read(&context, &project, "agent_w1", "tree_1", &sample);
    }
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_w1")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].id,
        breach_id(&project, "agent_w1", "tree_1", 1, "memory")
    );
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("breach memory 6g"), "{text_out}");
    assert!(text_out.contains("action stopped"), "{text_out}");
    // Revert check: random ids (or missing dedupe) leave three rows.
}

#[test]
fn processes_value_renders_in_applied_and_breach() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    // The kernel refused a fork: the breach bills the numeric 256, and the
    // applied view shows it too.
    let mut sample = sample_full();
    sample.pids_max_events = Some(1);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    final_read(&context, &project, "agent_w1", "tree_1", &sample);
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_w1")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields["resource"],
        JsonValue::String("processes".into())
    );
    assert_eq!(
        rows[0].fields["limitValue"],
        JsonValue::String("256".into())
    );
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.contains("applied 256 tasks hard_cap"),
        "{text_out}"
    );
    assert!(text_out.contains("breach processes 256"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["applied"]["processes"]["value"], "256");
    assert_eq!(parsed["spaces"][0]["breaches"][0]["limitValue"], "256");
    // Revert check: reading the numeric field as text renders "" in both.
}

#[test]
fn breach_billed_to_own_space_only() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_a", "worker", None);
    insert_agent(&context, &project, "agent_b", "worker", None);
    let at = now_ms();
    for space in ["agent_a", "agent_b"] {
        with_services(&context, Some(&project), |set, _| {
            let (state, _) = inputs_of(set)?;
            record_applied(
                state.state.as_ref(),
                &project,
                space,
                "tree_1",
                "cgroup_scope",
                "whole_space",
                &linux_budget(),
                &LaunchBaseline::default(),
                &format!("agent:{space}"),
                at,
            )?;
            Ok(())
        })
        .unwrap();
    }
    // Only A's tree OOMed.
    let mut sample = sample_full();
    sample.oom_kill = Some(2);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_a",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    final_read(&context, &project, "agent_a", "tree_1", &sample);
    let counts = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok((
            breach_rows_for_space(state.state.as_ref(), &project, "agent_a")?.len(),
            breach_rows_for_space(state.state.as_ref(), &project, "agent_b")?.len(),
        ))
    })
    .unwrap();
    assert_eq!(counts, (1, 0));
    // Revert check: billing the breach to every open row gives (1, 1).
}

#[test]
fn dead_launch_closes_and_next_turn_shows_own_limits() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let first_at = now_ms().saturating_sub(60_000);
    // Turn 1 launched a minute ago and is confirmed open; its scope is gone
    // (the manager removed the empty scope) and the last sample is stale.
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            first_at,
        )?;
        Ok(())
    })
    .unwrap();
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        first_at + 1000,
        &sample_full(),
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-gone.scope"),
    )
    .unwrap();
    // Turn 2 binds: reconcile closes the dead Turn 1 first...
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_w1",
            &linux_budget(),
            None,
            now_ms(),
            "agent:agent_w1",
        )
    })
    .unwrap();
    assert_eq!(outcome.closed.len(), 1);
    // ...then Turn 2 launches with 6g and confirms; the limit is raised to
    // 12g mid-turn.
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_2",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            now_ms(),
        )?;
        Ok(())
    })
    .unwrap();
    let mut out = Vec::new();
    let argv: Vec<String> = ["project", "limits", "set", "memory.worker=12g"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    imp::project(&argv, &context, &mut out).unwrap();
    // The inventory shows Turn 2 as applied: Turn 1's 6g never reads as
    // the current cap during Turn 2.
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let space = &parsed["spaces"][0];
    assert_eq!(space["applied"]["status"], "unknown");
    assert_eq!(space["applied"]["treeId"], "tree_2");
    assert_eq!(space["applied"]["memory"]["value"], "6g");
    assert_eq!(space["pendingNextLaunch"], true);
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        launch_rows_for_space(state.state.as_ref(), &project, "agent_w1")
    })
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].fields.contains_key("closedAtMs"));
    assert!(!rows[1].fields.contains_key("closedAtMs"));
    // Revert check: without the close, Turn 1 stays open and the inventory
    // reports Turn 1's limits as applied throughout Turn 2.
}

#[test]
fn stale_sample_from_old_tree_never_bills_the_new_launch() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    // Turn 1 ran and OOMed; Turn 2 is recorded while Turn 1's row is still
    // open (its close has not run yet).
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_2",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            now_ms(),
        )?;
        Ok(())
    })
    .unwrap();
    let mut sample = sample_full();
    sample.oom_kill = Some(1);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    final_read(&context, &project, "agent_w1", "tree_1", &sample);
    // Turn 2 is untouched, with no breach billed to it.
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        launch_rows_for_space(state.state.as_ref(), &project, "agent_w1")
    })
    .unwrap();
    assert!(!rows[1].fields.contains_key("closedAtMs"));
    let breaches = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_w1")
    })
    .unwrap();
    assert_eq!(breaches.len(), 1);
    assert_eq!(
        breaches[0].id,
        breach_id(&project, "agent_w1", "tree_1", 1, "memory")
    );
    // Revert check: correlating by time alone promotes Turn 2 and bills
    // Turn 1's OOM to Turn 2.
}

#[test]
fn inv_change_during_turn_pending() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    // The turn runs with 6g; the owner raises the limit mid-turn.
    let mut out = Vec::new();
    let argv: Vec<String> = ["project", "limits", "set", "memory.worker=12g"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    imp::project(&argv, &context, &mut out).unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("memory 12g project_limits"), "{text_out}");
    // No sample was ever read back, so the open row honestly reads
    // unavailable: an unproven cap is never shown as a hard cap.
    assert!(text_out.contains("applied 6g unavailable"), "{text_out}");
    assert!(!text_out.contains("hard_cap"), "{text_out}");
    assert!(text_out.contains("pendingNextLaunch"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["pendingNextLaunch"], true);
    // Revert check: without the comparison the note never prints.
}

#[test]
fn stale_observation_not_live() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms().saturating_sub(60_000),
        &sample_full(),
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.contains("live stale, values withheld"),
        "{text_out}"
    );
    assert!(
        text_out.contains("ran before, but no launch was recorded"),
        "{text_out}"
    );
    assert!(!text_out.contains("live 100 B"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let live = &parsed["spaces"][0]["live"];
    assert_eq!(live["status"], "stale");
    assert!(live["memoryCurrent"].is_null(), "{live}");
    assert!(live["pidsCurrent"].is_null(), "{live}");
    // The values are withheld, but the sample time and age still show.
    assert!(live["sampledAtMs"].is_number(), "{live}");
    assert!(live["ageMs"].as_u64().unwrap() > 30_000, "{live}");
    assert!(text_out.contains("1 min ago"), "{text_out}");
    // Revert check: a missing staleness check shows the minute-old values
    // as live.
}

#[test]
fn crash_mid_write_reads_old_or_new() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample_full(),
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    // A torn write: the final path holds half a body, the temp file lingers.
    let path = wefton_process::space_observe::usage_path(&context.data_dir, "agent_w1").unwrap();
    std::fs::write(&path, "{\"schema\":1,\"spaceId\":\"age").unwrap();
    std::fs::write(path.with_extension("json.tmp.1"), "{\"schema\":1").unwrap();
    assert!(read_usage(&context.data_dir, "agent_w1").is_none());
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("live unconfirmed"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["live"]["status"], "unconfirmed");
    // Revert check: parsing the temp file, or defaulting torn bodies to
    // zero, shows measured values instead of unconfirmed.
}

#[test]
fn limits_survive_restart_text_json() {
    let (temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    let (before_text, _) = run_spaces(&context, &[]);
    let (before_json, _) = run_spaces(&context, &["--json"]);
    // Reopen the same data dir: rows are durable, the inventory is equal.
    let reopened = GlobalContext {
        data_dir: temp.path().join("root"),
        data_source: "flag".into(),
        actor: Some("human:test".into()),
        project: Some(project.clone()),
        json_output: false,
        platform: "linux".into(),
    };
    let (after_text, _) = run_spaces(&reopened, &[]);
    let (after_json, _) = run_spaces(&reopened, &["--json"]);
    assert_eq!(before_text, after_text);
    assert_eq!(before_json, after_json);
    // The pending row survives and still reads unknown, never enforced and
    // never refused: nothing was ever read back from its scope.
    assert!(
        after_text.contains("applied 6g unavailable cgroup_scope"),
        "{after_text}"
    );
    assert!(!after_text.contains("hard_cap"), "{after_text}");
    let parsed: serde_json::Value = serde_json::from_str(&after_json).unwrap();
    assert_eq!(parsed["spaces"][0]["applied"]["status"], "unknown");
    // Revert check: rows held only in memory vanish and the pending launch
    // reads as never-recorded... and any clock-dependent render drifts.
}

#[test]
fn at_cap_uses_the_applied_cap_not_the_configured_value() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        Ok(())
    })
    .unwrap();
    // The turn runs with 6g; the owner raises the limit mid-turn, and the
    // tree sits at the largest counter the kernel can report.
    let mut out = Vec::new();
    let argv: Vec<String> = ["project", "limits", "set", "memory.worker=12g"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    imp::project(&argv, &context, &mut out).unwrap();
    let mut sample = sample_full();
    sample.memory_current = Some(u64::MAX);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("memory 12g project_limits"), "{text_out}");
    assert!(text_out.contains("applied 6g hard_cap"), "{text_out}");
    assert!(text_out.contains("atCap"), "{text_out}");
    // Revert check: comparing against the configured 12g (in u64) misses
    // the cap and overflows on the way there.
}

#[test]
fn closed_launch_renders_closed_in_text_and_json() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    // A full turn through the owner: record unknown, prove the limits with
    // a capped sample, then close. The closed row keeps its history.
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            now_ms().saturating_sub(60_000),
        )?;
        Ok(())
    })
    .unwrap();
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample_full(),
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        assert!(close_launch_row(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "turn_closed",
            now_ms(),
            &FinalFacts {
                cgroup: "/sys/fs/cgroup/wefton-bwrap-1-2-003.scope".into(),
                sample: Some(sample_full()),
                read_ok: true
            }
        )?);
        Ok(())
    })
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.contains("applied 6g hard_cap cgroup_scope"),
        "{text_out}"
    );
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["applied"]["status"], "closed");
    assert_eq!(
        parsed["spaces"][0]["applied"]["memory"]["enforcement"],
        "hard_cap"
    );
    // Revert check: without the status word the text reads exactly like an
    // applied launch.
}

#[test]
fn limit_refusals_and_breach_messages_are_bilingual() {
    let shared = container_shared("agent_w1");
    assert!(
        shared.message.contains("already bound to another space"),
        "{}",
        shared.message
    );
    assert!(
        shared.message.contains("已綁定另一個空間"),
        "{}",
        shared.message
    );
    assert_eq!(
        shared.details.get("reason"),
        Some(&JsonValue::String("space_limits_container_shared".into()))
    );
    let unenforceable = limits_unenforceable("memory");
    assert!(
        unenforceable.message.contains("cannot hard-cap memory"),
        "{}",
        unenforceable.message
    );
    assert!(
        unenforceable.message.contains("無法對此空間的"),
        "{}",
        unenforceable.message
    );
    assert_eq!(
        unenforceable.details.get("reason"),
        Some(&JsonValue::String("space_limits_unenforceable".into()))
    );
    for (resource, token, english, chinese) in [
        (
            "memory",
            "space_memory_cap",
            "exceeded its memory cap",
            "記憶體上限",
        ),
        (
            "processes",
            "space_process_cap",
            "process cap",
            "處理程序上限",
        ),
        ("disk", "space_disk_budget", "disk budget", "磁碟預算"),
        (
            "launch_timeout",
            "space_launch_timeout",
            "become ready in time",
            "就緒",
        ),
    ] {
        let (got_token, got_english, got_chinese) = breach_turn_message(resource).unwrap();
        assert_eq!(got_token, token);
        assert!(got_english.contains(english), "{got_english}");
        assert!(got_chinese.contains(chinese), "{got_chinese}");
    }
    assert_eq!(breach_turn_message("cpu"), None);
    // Revert check: an English-only message, or a missing token, fails one
    // of the assertions above.
}

#[test]
fn refusals_bilingual_text_json() {
    let (_temp, context, project) = rig();
    let error = unknown_space("agent_nope");
    assert!(
        error.message.contains("wefton project limits spaces"),
        "{}",
        error.message
    );
    assert!(error.message.contains("沒有這個空間"), "{}", error.message);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("space_unknown".into()))
    );
    // Through the command, both modes carry the same token and write nothing.
    let before_audit = audit_len(&context, &project);
    let (_, text_err) = run_spaces(&context, &["--space", "agent_nope"]);
    let (_, json_err) = run_spaces(&context, &["--space", "agent_nope", "--json"]);
    for stderr in [&text_err, &json_err] {
        assert!(stderr.contains("reason=space_unknown"), "{stderr}");
        assert!(stderr.contains("沒有這個空間"), "{stderr}");
    }
    assert_eq!(audit_len(&context, &project), before_audit);
    // Revert check: an English-only message, or a mode without the token,
    // fails one of the four assertions.
}

#[test]
fn process_unit_named_per_system() {
    let linux = HostCaps {
        logical_cpus: 8,
        windows: false,
    };
    let budget =
        wefton_isolation_rules::space_budget::resolve(&JsonValue::Null, None, "worker", &linux)
            .unwrap();
    assert_eq!(budget.processes.unit, "tasks");
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let host = HostCaps::linux();
    let tasks = wefton_isolation_rules::iso_policy::default_task_limit("worker", host.logical_cpus);
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.contains(&format!("processes {tasks} tasks role_default")),
        "{text_out}"
    );
    assert!(text_out.contains("CPUWeight=25"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(
        parsed["spaces"][0]["configured"]["processes"]["unit"],
        "tasks"
    );
    assert_eq!(
        parsed["spaces"][0]["configured"]["processes"]["value"],
        tasks
    );
    let cpu = &parsed["spaces"][0]["configured"]["cpu"];
    assert!(cpu["quotaBp"].is_null(), "{cpu}");
    assert_eq!(cpu["weight"], 25);
    assert_eq!(
        cpu["poolQuotaBp"],
        wefton_isolation_rules::space_budget::cpu_quota_basis_points(
            wefton_isolation_rules::space_budget::cpu_machine_pool_cores(host.logical_cpus)
        )
    );
    // Revert check: a hardcoded "processes" unit fails the text and JSON
    // assertions on Linux.
}

#[test]
fn cpu_clamp_shown_in_both_forms() {
    let windows = HostCaps {
        logical_cpus: 8,
        windows: true,
    };
    let budget =
        wefton_isolation_rules::space_budget::resolve(&JsonValue::Null, None, "worker", &windows)
            .unwrap();
    let space = InventorySpace {
        space_id: "agent_w1".into(),
        role: "worker".into(),
        worktree: None,
        budget,
        state: "never_started".into(),
        applied: AppliedView {
            status: "not_applied".into(),
            tree_id: None,
            epoch: None,
            mechanism: None,
            container_ref: None,
            coverage: None,
            fallback: "launch_refused".into(),
            memory: None,
            cpu_quota_bp: None,
            cpu_weight: None,
            cpu_enforcement: None,
            cpu_reason: None,
            processes: None,
            disk: None,
            entries: None,
            launch_timeout_ms: None,
            turn_deadline_ms: None,
            breaches_known: None,
            final_memory_peak: None,
            final_pids_peak: None,
            final_cpu_used_usec: None,
        },
        last_turn: None,
        live: LiveView {
            status: "not_measured".into(),
            sampled_at_ms: None,
            age_ms: None,
            memory_current: None,
            memory_peak: None,
            cpu_used_usec: None,
            cpu_throttled_usec: None,
            cpu_slowed: false,
            cpu_slowed_pool: false,
            pids_current: None,
            pids_peak: None,
            at_cap_memory: false,
            at_cap_processes: false,
            disk: None,
            disk_status: "not_measured".into(),
            disk_pct: None,
            disk_near_budget: false,
        },
        breaches: Vec::new(),
        breaches_truncated: false,
        pending_next_launch: false,
    };
    let text_out = render_text("p", std::slice::from_ref(&space), false);
    assert!(text_out.contains("clampedFrom 2500bp"), "{text_out}");
    assert!(text_out.contains("host_ceiling_clamp"), "{text_out}");
    assert!(text_out.contains("machine 1250bp"), "{text_out}");
    assert!(
        text_out.contains("processes 32 processes host_ceiling_clamp clampedFrom 256"),
        "{text_out}"
    );
    let json_out = render_json("p", std::slice::from_ref(&space));
    let JsonValue::Object(top) = &json_out else {
        panic!("no top")
    };
    let JsonValue::Array(spaces) = &top["spaces"] else {
        panic!("no spaces")
    };
    let JsonValue::Object(first) = &spaces[0] else {
        panic!("no space")
    };
    let JsonValue::Object(configured) = &first["configured"] else {
        panic!("no configured")
    };
    let JsonValue::Object(cpu) = &configured["cpu"] else {
        panic!("no cpu")
    };
    assert_eq!(
        cpu["source"],
        JsonValue::String("host_ceiling_clamp".into())
    );
    assert_eq!(
        cpu["machineBp"],
        JsonValue::Number(JsonNumber::Unsigned(1250))
    );
    assert_eq!(
        cpu["clampedFromBp"],
        JsonValue::Number(JsonNumber::Unsigned(2500))
    );
    // Revert check: dropping the clamp fields prints the clamped values
    // with no trace of the ceiling.
}

#[test]
fn worker_cannot_read_inventory() {
    for args in [
        vec!["project", "limits", "spaces"],
        vec!["project", "limits", "spaces", "--space=agent_w1"],
        vec!["project", "limits", "spaces", "--json"],
        vec!["project", "limits", "show"],
        vec!["project", "limits", "set", "memory.worker=4g"],
    ] {
        let owned: Vec<String> = args.iter().map(|word| word.to_string()).collect();
        assert!(
            !crate::worker_cli_wire::valid_request(&owned),
            "{args:?} must be refused inside a space"
        );
    }
    // Revert check: widening the worker gate to project limits admits one
    // of these requests.
}

#[test]
fn usage_file_lives_outside_the_space() {
    let data = Path::new("/data");
    let path = wefton_process::space_observe::usage_path(data, "agent_w1").unwrap();
    assert_eq!(path, Path::new("/data/usage/spaces/agent_w1.json"));
    // The worktree the space sees never contains the usage file.
    let worktree = Path::new("/work/agent_w1");
    assert!(!path.starts_with(worktree));
    assert!(!worktree.starts_with(&path));
    assert!(!wefton_process::space_observe::valid_space_id("../escape"));
    assert!(!wefton_process::space_observe::valid_space_id("a/b"));
    // Revert check: a usage path under the worktree, or an unvalidated id,
    // breaks the assertions.
}

#[test]
fn live_disk_sampled_over_worktree() {
    let (_temp, context, project) = rig();
    let work = context.data_dir.join("wt");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::write(work.join("a.bin"), vec![1u8; 3000]).unwrap();
    std::fs::write(work.join("sub").join("b.bin"), vec![2u8; 1000]).unwrap();
    insert_agent(
        &context,
        &project,
        "agent_w1",
        "worker",
        Some(work.to_str().unwrap()),
    );
    let before_audit = audit_len(&context, &project);
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.contains("live ") && text_out.contains("(work "),
        "{text_out}"
    );
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let disk = &parsed["spaces"][0]["live"]["disk"];
    assert_eq!(disk["status"], "recorded");
    assert_eq!(disk["totalLogical"], 4000);
    assert!(disk["totalAllocated"].as_u64().unwrap() > 0);
    // A read-only walk: no row, no audit record.
    assert_eq!(audit_len(&context, &project), before_audit);
    assert_eq!(launch_count(&context, &project, "agent_w1"), 0);
    // Revert check: without the worktree walk the disk reads not_measured.
}

#[cfg(target_os = "linux")]
#[test]
fn held_open_unreadable_process_is_not_an_exact_zero_in_spaces() {
    let (_temp, context, project) = rig();
    let work = context.data_dir.join("work");
    let scope = context.data_dir.join("scope");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&scope).unwrap();
    std::fs::write(work.join("tracked"), b"visible").unwrap();
    insert_agent(
        &context,
        &project,
        "agent_w1",
        "worker",
        Some(work.to_str().unwrap()),
    );
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample_full(),
        0,
        None,
        false,
        &scope,
    )
    .unwrap();
    let disk_view = || {
        let (out, _) = run_spaces(&context, &["--json"]);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        parsed["spaces"][0]["live"]["disk"].clone()
    };
    let procs = scope.join("cgroup.procs");
    // No membership file at all: the count is unknown, never an exact zero.
    // (A listed pid that already exited holds nothing and scans exact.)
    let disk = disk_view();
    assert_eq!(disk["status"], "partial");
    assert_eq!(disk["heldOpenPartial"], true);
    assert!(disk["heldOpenBytes"].is_null());
    assert_eq!(disk["totalLogical"], 7);
    assert!(
        run_spaces(&context, &[])
            .0
            .contains("held open not counted")
    );
    std::fs::write(&procs, "").unwrap();
    let disk = disk_view();
    assert_eq!(disk["status"], "recorded");
    assert_eq!(disk["heldOpenPartial"], false);
    assert_eq!(disk["heldOpenBytes"], 0);
}

#[test]
fn partial_disk_renders_in_text_and_json() {
    use std::os::unix::fs::PermissionsExt;
    let (_temp, context, project) = rig();
    let work = context.data_dir.join("wtp");
    let locked = work.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(work.join("open.bin"), vec![1u8; 1000]).unwrap();
    std::fs::write(locked.join("secret.bin"), vec![2u8; 1000]).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads through permission bits; probe first so the test holds
    // for every user.
    let locked_readable = std::fs::read_dir(&locked).is_ok();
    insert_agent(
        &context,
        &project,
        "agent_w1",
        "worker",
        Some(work.to_str().unwrap()),
    );
    let (text_out, _) = run_spaces(&context, &[]);
    let (json_out, _) = run_spaces(&context, &["--json"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let disk = &parsed["spaces"][0]["live"]["disk"];
    if locked_readable {
        assert_eq!(disk["status"], "recorded");
    } else {
        assert_eq!(disk["status"], "partial");
        assert_eq!(disk["byKind"]["work"]["partial"], true);
        assert!(disk["unreadableEntries"].as_u64().unwrap() > 0);
        assert!(
            text_out.contains("partial") && text_out.contains("unreadable"),
            "{text_out}"
        );
        assert!(!text_out.contains("live 0 B ()"), "{text_out}");
    }
    // Revert check: without kind partial the JSON kind reads complete and
    // the text line shows a bare total with no partial marker.
}

#[test]
fn scope_unavailable_means_not_applied() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    // No launch record: a refused or never-run launch never reads as capped.
    let (text_out, _) = run_spaces(&context, &[]);
    // Plain words in text, machine tokens in JSON.
    assert!(
        text_out.contains("never started since the limits update"),
        "{text_out}"
    );
    assert!(
        !text_out.contains("not_applied") && !text_out.contains("launch_refused"),
        "{text_out}"
    );
    assert!(!text_out.contains("hard_cap"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["state"], "never_started");
    assert_eq!(parsed["spaces"][0]["applied"]["status"], "not_applied");
    assert_eq!(parsed["spaces"][0]["applied"]["fallback"], "launch_refused");
    // Revert check: deriving applied values from configuration prints
    // hard_cap lines for a space that never launched.
}

fn reconcile_now(context: &GlobalContext, project: &str, space: &str) -> ReconcileOutcome {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            project,
            space,
            &linux_budget(),
            None,
            now_ms(),
            &format!("agent:{space}"),
        )
    })
    .unwrap()
}

fn launch_rows(
    context: &GlobalContext,
    project: &str,
    space: &str,
) -> Vec<wefton_state_ports::store::StoredRecord> {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        launch_rows_for_space(state.state.as_ref(), project, space)
    })
    .unwrap()
}

fn breach_rows(
    context: &GlobalContext,
    project: &str,
    space: &str,
) -> Vec<wefton_state_ports::store::StoredRecord> {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), project, space)
    })
    .unwrap()
}

fn record_now(
    context: &GlobalContext,
    project: &str,
    space: &str,
    tree: &str,
    baseline: &LaunchBaseline,
) {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            project,
            space,
            tree,
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            baseline,
            &format!("agent:{space}"),
            now_ms(),
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn reconcile_removes_stop_file_only_once_the_end_is_recorded() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let dir = context.data_dir.join("usage").join("spaces");
    std::fs::create_dir_all(&dir).unwrap();
    let plant = || {
        for name in [
            "agent_w1.stop",
            "agent_w1.stop.lock",
            "agent_w1.stop.pending",
        ] {
            std::fs::write(dir.join(name), "tree_9\ndisk\n3\n2\n").unwrap();
        }
    };
    // No launch row at all: the lock and pending files go with the
    // space, but the stop file stays until its victim's end is recorded
    // with its reason (a victim in another process may still read it).
    plant();
    reconcile_now(&context, &project, "agent_w1");
    assert!(dir.join("agent_w1.stop").exists());
    assert!(!dir.join("agent_w1.stop.lock").exists());
    assert!(!dir.join("agent_w1.stop.pending").exists());
    // A live launch row: its files stay until its row closes.
    plant();
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    reconcile_now(&context, &project, "agent_w1");
    assert!(dir.join("agent_w1.stop").exists());
    assert!(dir.join("agent_w1.stop.lock").exists());
    assert!(dir.join("agent_w1.stop.pending").exists());
    // Row closed and the reason recorded: the stop file goes with them.
    std::fs::write(dir.join("agent_w1.stop"), "tree_1\ndisk\n3\n2\n").unwrap();
    with_services(&context, Some(project.as_str()), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_disk_limit_stop(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "disk",
            3,
            2,
            now_ms(),
        )?;
        close_launch_row(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "tree_gone",
            now_ms(),
            &FinalFacts::default(),
        )?;
        Ok(())
    })
    .unwrap();
    reconcile_now(&context, &project, "agent_w1");
    assert!(!dir.join("agent_w1.stop").exists());
    assert!(!dir.join("agent_w1.stop.lock").exists());
    assert!(!dir.join("agent_w1.stop.pending").exists());
    // Revert check: without the gate the orphan stop file is removed by
    // the first reconcile, and without the removal call the recorded one
    // survives the last.
}

fn final_read(
    context: &GlobalContext,
    project: &str,
    space: &str,
    tree: &str,
    sample: &wefton_process::space_observe::CgroupSample,
) -> Vec<String> {
    with_services(context, Some(project), |set, _| {
        let (state, _) = inputs_of(set)?;
        note_kernel_counters(
            state.state.as_ref(),
            project,
            space,
            tree,
            sample,
            &format!("agent:{space}"),
            now_ms(),
        )
    })
    .unwrap()
}

#[test]
fn limit_state_answers_from_evidence_only() {
    // A numeric limit read back on a fresh sample is a hard cap.
    let answer = limit_state(&LimitEvidence {
        resource: "cpu",
        limit: Some(20000),
        sample_age_ms: Some(500),
        observed: true,
    });
    assert_eq!(
        answer,
        LimitAnswer {
            state: "hard_cap",
            reason: "scope_limit_confirmed",
            confirmed: true,
        }
    );
    // Fresh and observed but uncapped is sampled, with a per-resource gap.
    for (resource, gap) in [
        ("memory", "memory_controller_missing"),
        ("cpu", "cpu_controller_missing"),
        ("processes", "pids_controller_missing"),
        ("disk", "budget_sampled"),
    ] {
        let answer = limit_state(&LimitEvidence {
            resource,
            limit: None,
            sample_age_ms: Some(500),
            observed: true,
        });
        assert_eq!(answer.state, "sampled", "{resource}");
        assert_eq!(answer.reason, gap, "{resource}");
        assert!(!answer.confirmed, "{resource}");
    }
    // No sample yet is unavailable.
    let answer = limit_state(&LimitEvidence {
        resource: "cpu",
        limit: None,
        sample_age_ms: None,
        observed: false,
    });
    assert_eq!(answer.state, "unavailable");
    assert_eq!(answer.reason, "awaiting_first_sample");
    // A stale read-back is no proof, even with a numeric limit in it.
    let answer = limit_state(&LimitEvidence {
        resource: "memory",
        limit: Some(1024),
        sample_age_ms: Some(60_000),
        observed: true,
    });
    assert_eq!(answer.state, "unavailable");
    assert_eq!(answer.reason, "sample_stale");
    // The freshness boundary is three sample periods, inclusive.
    let stale_after = wefton_process::space_observe::SAMPLE_PERIOD_MS
        * wefton_process::space_observe::STALE_PERIODS;
    for (age, state) in [(stale_after, "hard_cap"), (stale_after + 1, "unavailable")] {
        let answer = limit_state(&LimitEvidence {
            resource: "cpu",
            limit: Some(20000),
            sample_age_ms: Some(age),
            observed: true,
        });
        assert_eq!(answer.state, state, "age {age}");
    }
    // Revert check: answering from anything but the evidence (a stored
    // string, a default) fails one of the rows above.
}

#[test]
fn uncapped_cpu_host_shows_true_state_from_first_second_to_close() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    let rows = launch_rows(&context, &project, "agent_w1");
    assert_eq!(rows.len(), 1);
    for key in [
        "status",
        "containerRef",
        "memoryEnforcement",
        "cpuEnforcement",
        "processesEnforcement",
        "diskEnforcement",
    ] {
        assert!(
            !rows[0].fields.contains_key(key),
            "stored {key} must not exist"
        );
    }
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("applied 6g unavailable"), "{text_out}");
    assert!(!text_out.contains("hard_cap"), "{text_out}");
    let mut sample = sample_full();
    sample.cpu_quota = None;
    sample.cpu_period = None;
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    // The file has no evidence of a CPU controller.
    assert!(text_out.contains("applied sampled"), "{text_out}");
    let outcome = reconcile_now(&context, &project, "agent_w1");
    assert!(outcome.breaches.is_empty());
    let rows = launch_rows(&context, &project, "agent_w1");
    assert!(!rows[0].fields.contains_key("cpuEnforcement"));
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        assert!(close_launch_row(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "turn_closed",
            now_ms(),
            &FinalFacts {
                cgroup: "/sys/fs/cgroup/wefton-bwrap-1-2-003.scope".into(),
                sample: Some(sample.clone()),
                read_ok: true
            }
        )?);
        Ok(())
    })
    .unwrap();
    let (text_out, _) = run_spaces(&context, &["--space", "agent_w1"]);
    // The closed row preserves the last measured CPU state.
    assert!(text_out.contains("applied sampled"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--space", "agent_w1", "--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["applied"]["status"], "closed");
    assert_eq!(parsed["spaces"][0]["applied"]["cpuEnforcement"], "sampled");
    assert_eq!(parsed["spaces"][0]["applied"]["breachesKnown"], true);
}

#[test]
fn breach_between_start_and_first_sample_is_kept() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    // No sample ever arrived; the one final read holds the breach.
    let mut sample = sample_full();
    sample.oom_kill = Some(1);
    sample.memory_peak = Some(7 * 1024 * 1024 * 1024);
    let recorded = final_read(&context, &project, "agent_w1", "tree_1", &sample);
    assert_eq!(recorded, vec!["memory:tree_1".to_string()]);
    assert_eq!(breach_rows(&context, &project, "agent_w1").len(), 1);
}

#[test]
fn breach_between_last_sample_and_close_is_kept() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline {
            oom_kill: Some(0),
            pids_max_events: Some(0),
        },
    );
    let mut sample = sample_full();
    sample.oom_kill = Some(0);
    sample.pids_max_events = Some(0);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let outcome = reconcile_now(&context, &project, "agent_w1");
    assert!(outcome.breaches.is_empty());
    // The close reads the counters once before the scope is removed: both
    // moved since the last sample.
    let noted = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        note_kernel_counters(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            &wefton_process::space_observe::CgroupSample {
                oom_kill: Some(1),
                pids_max_events: Some(1),
                memory_peak: Some(7 * 1024 * 1024 * 1024),
                pids_peak: Some(300),
                ..wefton_process::space_observe::CgroupSample::default()
            },
            "agent:agent_w1",
            now_ms(),
        )
    })
    .unwrap();
    assert_eq!(noted.len(), 2);
    assert!(noted.contains(&"memory:tree_1".to_string()));
    assert!(noted.contains(&"processes:tree_1".to_string()));
    // A second hand of the same facts writes nothing: one breach per
    // resource per launch.
    let again = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        note_kernel_counters(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            &wefton_process::space_observe::CgroupSample {
                oom_kill: Some(1),
                pids_max_events: Some(1),
                ..wefton_process::space_observe::CgroupSample::default()
            },
            "agent:agent_w1",
            now_ms(),
        )
    })
    .unwrap();
    assert!(again.is_empty());
    assert_eq!(breach_rows(&context, &project, "agent_w1").len(), 2);
    // Revert check: without the close handoff the two breaches never exist.
}

#[test]
fn stopped_between_steps_leaves_an_unknown_record() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    let rows = launch_rows(&context, &project, "agent_w1");
    assert_eq!(rows.len(), 1);
    for key in [
        "status",
        "containerRef",
        "memoryEnforcement",
        "cpuEnforcement",
        "processesEnforcement",
        "diskEnforcement",
    ] {
        assert!(!rows[0].fields.contains_key(key), "stored {key}");
    }
    let (text_out, _) = run_spaces(&context, &[]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&run_spaces(&context, &["--json"]).0).unwrap()["spaces"]
            [0]["applied"]["status"],
        "unknown"
    );
    assert!(text_out.contains("applied 6g unavailable"), "{text_out}");
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample_full(),
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let rows = launch_rows(&context, &project, "agent_w1");
    assert!(!rows[0].fields.contains_key("cpuEnforcement"));
    let (text_out, _) = run_spaces(&context, &[]);
    // The read-back quota is the per-scope cap (the pool stays on the
    // slice, never on the scope).
    assert!(text_out.contains("applied 2000bp hard_cap"), "{text_out}");
    assert!(!text_out.contains("hard_cap unknown"), "{text_out}");
}

#[test]
fn sample_without_a_row_recovers_an_unknown_row() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    // The program stopped between the spawn and the record: a sample with
    // a breach exists, but no row.
    let mut sample = sample_full();
    sample.oom_kill = Some(1);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_orphan",
        now_ms(),
        &sample,
        0,
        None,
        false,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    assert!(launch_rows(&context, &project, "agent_w1").is_empty());
    let outcome = reconcile_now(&context, &project, "agent_w1");
    assert!(outcome.breaches.is_empty());
    let rows = launch_rows(&context, &project, "agent_w1");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields["treeId"],
        JsonValue::String("tree_orphan".into())
    );
    assert!(!rows[0].fields.contains_key("containerRef"));
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(
        parsed["spaces"][0]["applied"]["containerRef"],
        "/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"
    );
    // Revert check: without orphan recovery the tree's facts (and its
    // breach) are silently dropped.
}

#[test]
fn live_scope_sample_drives_true_states_end_to_end() {
    // Our own cgroup, sampled exactly like a scope: the live-read sample
    // drives the whole flow. The pinned invariant holds on every host: a
    // limit that did not read back never shows as a hard cap.
    let text = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let line = text.lines().next().unwrap();
    let relative = line.strip_prefix("0::").unwrap().trim_start_matches('/');
    let cgroup = Path::new("/sys/fs/cgroup").join(relative);
    let sample = wefton_process::space_observe::sample_cgroup(&cgroup);
    let observed = sample.memory_current.is_some()
        || sample.memory_peak.is_some()
        || sample.memory_max.is_some()
        || sample.cpu_used_usec.is_some()
        || sample.cpu_throttled_usec.is_some()
        || sample.cpu_quota.is_some()
        || sample.cpu_period.is_some()
        || sample.pids_current.is_some()
        || sample.pids_peak.is_some()
        || sample.pids_max.is_some()
        || sample.oom_kill.is_some()
        || sample.pids_max_events.is_some();
    if !observed {
        // The host cgroup answers nothing readable: nothing to prove here.
        eprintln!("SKIP: no readable cgroup metrics");
        return;
    }
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_live",
        &LaunchBaseline::default(),
    );
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_live",
        now_ms(),
        &sample,
        0,
        None,
        false,
        &cgroup,
    )
    .unwrap();
    // Before reconcile: the live view already answers from the read-back.
    let (text_out, _) = run_spaces(&context, &[]);
    match sample.cpu_quota {
        // The live read-back is the per-scope truth: its own quota shows
        // as the hard cap, never the pool.
        Some(quota) => assert!(
            text_out.contains(&format!("applied {quota}bp hard_cap")),
            "{text_out}"
        ),
        None => {
            assert!(!text_out.contains("bp hard_cap"), "{text_out}");
        }
    }
    let outcome = reconcile_now(&context, &project, "agent_w1");
    assert!(outcome.breaches.is_empty());
    let rows = launch_rows(&context, &project, "agent_w1");
    assert!(!rows[0].fields.contains_key("cpuEnforcement"));
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    if sample.cpu_quota.is_none() {
        assert_ne!(parsed["spaces"][0]["applied"]["cpuEnforcement"], "hard_cap");
    }
    // Revert check: on a host without the cpu controller, echoing the
    // record (or a `hard_cap` default) fails the assertions above.
}

#[test]
fn crash_during_turn_next_start_finalises_left_scope() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let old = now_ms().saturating_sub(60_000);
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            old,
        )?;
        Ok(())
    })
    .unwrap();
    // Left scope: a fake cgroup with a breach, no processes, stale sample.
    let cgroup = context.data_dir.join("wefton-bwrap-left.scope");
    std::fs::create_dir(&cgroup).unwrap();
    std::fs::write(cgroup.join("memory.events"), "oom_kill 1\n").unwrap();
    std::fs::write(cgroup.join("pids.events"), "max 0\n").unwrap();
    std::fs::write(cgroup.join("cgroup.procs"), "").unwrap();
    std::fs::write(cgroup.join("memory.current"), "100\n").unwrap();
    let mut sample = sample_full();
    sample.oom_kill = Some(0);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        old + 1000,
        &sample,
        0,
        None,
        false,
        &cgroup,
    )
    .unwrap();
    // Next start: reconcile at bind finalises it.
    let outcome = reconcile_now(&context, &project, "agent_w1");
    // reconcile_now uses now, so stale - do explicit call below if needed
    let _ = outcome;
    let rows = launch_rows(&context, &project, "agent_w1");
    assert!(rows[0].fields.contains_key("closedAtMs"), "{rows:?}");
    assert_eq!(
        rows[0].fields.get("breachesKnown"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(breach_rows(&context, &project, "agent_w1").len(), 1);
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["applied"]["status"], "closed");
}

#[test]
fn format_day_names_utc_days() {
    assert_eq!(format_day(0), "1970-01-01");
    assert_eq!(format_day(1_794_614_400_000), "2026-11-14");
    assert_eq!(format_day(1_794_614_400_000 + 86_399_999), "2026-11-14");
    assert_eq!(format_day(1_794_614_400_000 + 86_400_000), "2026-11-15");
}

#[test]
fn closed_turn_summary_shows_limits_peak_and_no_breach() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    let mut sample = sample_full();
    sample.memory_peak = Some(3u64 * 1024 * 1024 * 1024);
    sample.pids_peak = Some(41);
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        close_launch_row(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "turn_closed",
            now_ms(),
            &FinalFacts {
                cgroup: String::new(),
                read_ok: true,
                sample: Some(sample),
            },
        )?;
        Ok(())
    })
    .unwrap();
    // The last measured peaks are stored at the end of the turn.
    let rows = launch_rows(&context, &project, "agent_w1");
    assert_eq!(
        rows[0].fields.get("finalMemoryPeak"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(
            3u64 * 1024 * 1024 * 1024
        )))
    );
    assert_eq!(
        rows[0].fields.get("finalPidsPeak"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(41)))
    );
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("no sandbox is running now"), "{text_out}");
    assert!(text_out.contains("last turn had limits"), "{text_out}");
    assert!(text_out.contains("used at most"), "{text_out}");
    assert!(text_out.contains("3.0 GiB"), "{text_out}");
    assert!(text_out.contains("last turn: no breach"), "{text_out}");
    assert!(!text_out.contains("values withheld"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let space = &parsed["spaces"][0];
    assert_eq!(space["state"], "idle");
    assert_eq!(space["lastTurn"]["breaches"], 0);
    assert_eq!(space["lastTurn"]["breachesKnown"], true);
    assert_eq!(
        space["applied"]["finalMemoryPeak"],
        3u64 * 1024 * 1024 * 1024
    );
    assert_eq!(space["applied"]["finalPidsPeak"], 41);
}

#[test]
fn closed_turn_summary_shows_breach_on_its_day() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    let mut sample = sample_full();
    sample.oom_kill = Some(1);
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        finalise_launch(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            &FinalFacts {
                cgroup: String::new(),
                read_ok: true,
                sample: Some(sample),
            },
            "turn_closed",
            "agent:agent_w1",
            now_ms(),
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(breach_rows(&context, &project, "agent_w1").len(), 1);
    let (text_out, _) = run_spaces(&context, &[]);
    let today = format_day(now_ms());
    assert!(text_out.contains("1 breach"), "{text_out}");
    assert!(text_out.contains(&today), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["lastTurn"]["breaches"], 1);
}

#[test]
fn launch_dies_at_once_breaches_not_known_text() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree_1",
        &LaunchBaseline::default(),
    );
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        close_launch_row(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "turn_closed",
            now_ms(),
            &FinalFacts::default(),
        )?;
        Ok(())
    })
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(text_out.contains("breaches not known"), "{text_out}");
    assert!(text_out.contains("final read failed"), "{text_out}");
    assert!(text_out.contains("last turn had limits"), "{text_out}");
    assert!(!text_out.contains("hard_cap unknown"), "{text_out}");
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["spaces"][0]["applied"]["breachesKnown"], false);
    assert_eq!(parsed["spaces"][0]["applied"]["status"], "closed");
}

#[cfg(target_os = "linux")]
#[test]
fn scratch_counts_in_the_disk_budget_of_the_space() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    record_now(
        &context,
        &project,
        "agent_w1",
        "tree-1",
        &LaunchBaseline::default(),
    );
    let scratch =
        wefton_host_state::scratch::create(&context.data_dir, &project, "agent_w1").unwrap();
    std::fs::write(scratch.path().join("built"), vec![1u8; 2 << 20]).unwrap();
    let mut budget = linux_budget();
    budget.disk.amount = 1 << 20;
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_w1",
            &budget,
            None,
            now_ms(),
            "agent:agent_w1",
        )
    })
    .unwrap();
    assert_eq!(outcome.breaches, vec!["disk:tree-1".to_string()]);
    let (json_out, _) = run_spaces(&context, &["--json"]);
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let disk = &parsed["spaces"][0]["live"]["disk"];
    assert!(disk["byKind"]["temp"].is_object(), "{disk}");
}

#[cfg(unix)]
#[test]
fn a_part_that_cannot_be_read_shows_as_not_counted_not_as_zero() {
    use std::os::unix::fs::PermissionsExt;
    let (_temp, context, project) = rig();
    let work = context.data_dir.join("wt");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.bin"), vec![1u8; 3000]).unwrap();
    insert_agent(
        &context,
        &project,
        "agent_w1",
        "worker",
        Some(work.to_str().unwrap()),
    );
    let set = |mode| std::fs::set_permissions(&work, std::fs::Permissions::from_mode(mode));
    set(0o000).unwrap();
    // A superuser reads it anyway; then there is nothing to test.
    if std::fs::read_dir(&work).is_ok() {
        eprintln!("SKIP: privileged user bypasses file permissions");
        return;
    }
    let (text_out, _) = run_spaces(&context, &[]);
    let (json_out, _) = run_spaces(&context, &["--json"]);
    set(0o700).unwrap();
    assert!(
        text_out.contains("live not counted (work not counted)"),
        "{text_out}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    let disk = &parsed["spaces"][0]["live"]["disk"];
    assert!(disk["totalAllocated"].is_null(), "{disk}");
    assert!(disk["byKind"]["work"]["allocated"].is_null(), "{disk}");
}

#[test]
fn inv_disk_stop_records_breach_and_names_reason_and_command() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let at = now_ms();
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &linux_budget(),
            &LaunchBaseline::default(),
            "agent:agent_w1",
            at,
        )?;
        let record_stop = || {
            record_disk_limit_stop(
                state.state.as_ref(),
                &project,
                "agent_w1",
                "tree_1",
                "disk",
                9 << 30,
                8 << 30,
                at,
            )
        };
        assert!(record_stop()?.is_some());
        assert!(record_stop()?.is_none());
        close_launch_row(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "turn_closed",
            now_ms(),
            &FinalFacts {
                cgroup: "/sys/fs/cgroup/wefton-bwrap-gone.scope".into(),
                sample: None,
                read_ok: false,
            },
        )?;
        Ok(())
    })
    .unwrap();
    let (text_out, _) = run_spaces(&context, &[]);
    assert!(
        text_out.contains("last turn ended: disk over budget"),
        "{text_out}"
    );
    assert!(text_out.contains("因磁碟超出預算而結束"), "{text_out}");
    let inspect = "wefton project limits spaces --space agent_w1";
    assert!(text_out.contains(inspect), "{text_out}");
    let breach_line = text_out
        .lines()
        .find(|line| line.contains("breach disk"))
        .unwrap_or("")
        .to_string();
    assert!(
        breach_line.contains("observed 9.0 GiB action stopped detectedBy supervisor"),
        "{text_out}"
    );
    assert!(breach_line.contains(inspect), "{text_out}");
    // Revert check: without the stored breach the ended line stays silent.
}

#[test]
fn inv_entries_stop_records_breach_with_own_reason() {
    let (_temp, context, project) = rig();
    // Nine entries (the directory and eight files) against a cap of five:
    // bytes stay far under budget, so only the entry cap trips.
    let worktree = context.data_dir.join("wt_entries");
    std::fs::create_dir(&worktree).unwrap();
    for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        std::fs::write(worktree.join(name), [1u8]).unwrap();
    }
    let worktree_text = worktree.to_str().unwrap().to_string();
    insert_agent(
        &context,
        &project,
        "agent_en",
        "worker",
        Some(&worktree_text),
    );
    let stored = JsonValue::Object(BTreeMap::from([(
        "entries".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "worker".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(5)),
        )])),
    )]));
    let budget = wefton_isolation_rules::space_budget::resolve(
        &stored,
        None,
        "worker",
        &HostCaps {
            logical_cpus: 8,
            windows: false,
        },
    )
    .unwrap();
    assert_eq!(budget.entries.amount, 5);
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_en",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &budget,
            &LaunchBaseline::default(),
            "agent:agent_en",
            now_ms(),
        )?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_en",
            &budget,
            Some(&worktree),
            now_ms(),
            "agent:agent_en",
        )
    })
    .unwrap();
    assert_eq!(outcome.breaches, vec!["disk_entries:tree_1".to_string()]);
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_en")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(row_text(&rows[0], "resource"), "disk_entries");
    assert_eq!(row_text(&rows[0], "unit"), "entries");
    // Revert check: without the entries comparison the walk records nothing.
}

#[test]
fn inv_floor_stops_fastest_grower_and_says_so() {
    let (_temp, context, project) = rig();
    // Two live spaces: A grows past its baseline by more than the floor's
    // least growth, B holds steady. Small growth never stops anyone (see
    // the wait test below); the floor acts only on a real filler.
    let wa = context.data_dir.join("wt_floor_a");
    let wb = context.data_dir.join("wt_floor_b");
    std::fs::create_dir(&wa).unwrap();
    std::fs::create_dir(&wb).unwrap();
    std::fs::write(wa.join("growing.bin"), vec![1u8; 300 * 1024 * 1024]).unwrap();
    std::fs::write(wb.join("steady.bin"), vec![2u8; 1024]).unwrap();
    let wa_text = wa.to_str().unwrap().to_string();
    let wb_text = wb.to_str().unwrap().to_string();
    insert_agent(
        &context,
        &project,
        "agent_floor_a",
        "worker",
        Some(&wa_text),
    );
    insert_agent(
        &context,
        &project,
        "agent_floor_b",
        "worker",
        Some(&wb_text),
    );
    record_now(
        &context,
        &project,
        "agent_floor_a",
        "tree_a",
        &LaunchBaseline::default(),
    );
    record_now(
        &context,
        &project,
        "agent_floor_b",
        "tree_b",
        &LaunchBaseline::default(),
    );
    // Fake live scopes: non-empty procs read as live. The names carry no
    // scope prefix, so the kill refuses immediately and the test judges the
    // floor selection, not the kill wait.
    for (space, tree, scope) in [
        ("agent_floor_a", "tree_a", "fake-scope-aa"),
        ("agent_floor_b", "tree_b", "fake-scope-ab"),
    ] {
        let dir = context.data_dir.join(scope);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("cgroup.procs"), "424242\n").unwrap();
        std::fs::write(dir.join("cgroup.kill"), "").unwrap();
        wefton_process::space_observe::write_observation(
            &context.data_dir,
            space,
            tree,
            now_ms(),
            &sample_full(),
            0,
            None,
            false,
            &dir,
        )
        .unwrap();
    }
    // Baselines: A noted far below its walk, B noted at its walk.
    wefton_process::space_disk::note_look_total("agent_floor_a", 100);
    let steady = wefton_process::space_disk::walk_roots(
        &[wefton_process::space_disk::DiskRoot {
            kind: wefton_process::space_disk::KIND_WORK.to_string(),
            path: wb.clone(),
        }],
        std::time::Instant::now() + std::time::Duration::from_secs(60),
    )
    .total_allocated;
    wefton_process::space_disk::note_look_total("agent_floor_b", steady);
    let spaces = vec![
        (
            "agent_floor_a".to_string(),
            "worker".to_string(),
            Some(wa_text),
        ),
        (
            "agent_floor_b".to_string(),
            "worker".to_string(),
            Some(wb_text),
        ),
    ];
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok::<_, WeftonError>(floor_stop_for_project_with_free(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            &spaces,
            now_ms(),
            "agent:agent_floor_a",
            0,
        ))
    })
    .unwrap();
    let crate::space_inventory::FloorOutcome::Stopped {
        space_id: space,
        tag,
        killed: _killed,
    } = outcome
    else {
        panic!("the floor must stop the grower, got {outcome:?}");
    };
    assert_eq!(space, "agent_floor_a");
    assert!(tag.starts_with("disk_floor:"), "{tag}");
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_floor_a")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(row_text(&rows[0], "resource"), "disk_floor");
    let observed = row_text(&rows[0], "observedValue");
    assert!(observed.contains("below floor"), "{observed}");
    assert!(observed.contains("grew most"), "{observed}");
    let calm = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_floor_b")
    })
    .unwrap();
    assert!(calm.is_empty());
    // Revert check: without the floor pass nothing is recorded or stopped.
}

#[test]
#[cfg(target_os = "linux")]
fn rv_floor_hidden_filler_is_the_one_stopped() {
    use std::os::unix::io::AsFd as _;
    // The reviewer's shape: A holds a deleted file open (the walk cannot
    // see it), B writes a little normal work, free space is gone. The
    // hidden filler is the one stopped, never the small writer. The filler
    // is sized past the floor's least growth (the ruled 256 MiB).
    let (_temp, context, project) = rig();
    let wa = context.data_dir.join("wt_rv_a");
    let wb = context.data_dir.join("wt_rv_b");
    std::fs::create_dir(&wa).unwrap();
    std::fs::create_dir(&wb).unwrap();
    std::fs::write(wb.join("normal.bin"), vec![2u8; 4096]).unwrap();
    let wa_text = wa.to_str().unwrap().to_string();
    let wb_text = wb.to_str().unwrap().to_string();
    for (space, text) in [
        ("agent_rv_a", wa_text.as_str()),
        ("agent_rv_b", wb_text.as_str()),
    ] {
        insert_agent(&context, &project, space, "worker", Some(text));
        record_now(
            &context,
            &project,
            space,
            &format!("tree_{space}"),
            &LaunchBaseline::default(),
        );
    }
    // A deleted file held open by this very process: the walk misses it,
    // the held-open count does not. Sized past the least growth.
    let hidden = std::fs::File::create(wa.join("hidden.bin")).unwrap();
    rustix::fs::fallocate(
        hidden.as_fd(),
        rustix::fs::FallocateFlags::empty(),
        0,
        300 * 1024 * 1024,
    )
    .unwrap();
    std::fs::remove_file(wa.join("hidden.bin")).unwrap();
    // Fake live scopes that list this live process: non-empty procs read as
    // live, and the held-open scan finds the deleted file above. The names
    // carry no scope prefix, so the kill refuses and the test judges the
    // floor selection, not the kill wait.
    let me_pid = std::process::id().to_string();
    for (space, scope) in [
        ("agent_rv_a", "fake-scope-rv-a"),
        ("agent_rv_b", "fake-scope-rv-b"),
    ] {
        let dir = context.data_dir.join(scope);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("cgroup.procs"), format!("{me_pid}\n")).unwrap();
        std::fs::write(dir.join("cgroup.kill"), "").unwrap();
        wefton_process::space_observe::write_observation(
            &context.data_dir,
            space,
            &format!("tree_{space}"),
            now_ms(),
            &sample_full(),
            0,
            None,
            false,
            &dir,
        )
        .unwrap();
    }
    // Baselines: both noted at nothing; A measures its held-open filler.
    wefton_process::space_disk::note_look_total("agent_rv_a", 0);
    wefton_process::space_disk::note_look_total("agent_rv_b", 0);
    let spaces = vec![
        (
            "agent_rv_a".to_string(),
            "worker".to_string(),
            Some(wa_text),
        ),
        (
            "agent_rv_b".to_string(),
            "worker".to_string(),
            Some(wb_text),
        ),
    ];
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok::<_, WeftonError>(floor_stop_for_project_with_free(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            &spaces,
            now_ms(),
            "agent:agent_rv_a",
            0,
        ))
    })
    .unwrap();
    let crate::space_inventory::FloorOutcome::Stopped {
        space_id: space,
        tag,
        killed: _,
    } = outcome
    else {
        panic!("the floor must stop the hidden filler, got {outcome:?}");
    };
    assert_eq!(space, "agent_rv_a");
    assert!(tag.starts_with("disk_floor:tree_agent_rv_a"), "{tag}");
    // The small writer is never stopped, and the breach names the growth.
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_rv_a")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        row_text(&rows[0], "observedValue").contains("grew most"),
        "{rows:?}"
    );
    let calm = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_rv_b")
    })
    .unwrap();
    assert!(calm.is_empty());
    // Revert check: without the held-open count the filler hides and the
    // small writer is stopped instead.
    drop(hidden);
}

#[test]
#[cfg(target_os = "linux")]
fn floor_unseen_size_is_the_one_stopped() {
    // Rule (b): free space is gone, nobody grew enough, but exactly one
    // space's count is incomplete (a folder that cannot be listed). It is
    // stopped, and the reason says that its size cannot be seen.
    let (_temp, context, project) = rig();
    let wa = context.data_dir.join("wt_unseen_a");
    let wb = context.data_dir.join("wt_unseen_b");
    std::fs::create_dir(&wa).unwrap();
    std::fs::create_dir(&wb).unwrap();
    std::fs::write(wa.join("a.bin"), vec![1u8; 4096]).unwrap();
    std::fs::write(wb.join("b.bin"), vec![2u8; 4096]).unwrap();
    // A cannot be listed; B can.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&wa, std::fs::Permissions::from_mode(0o300)).unwrap();
    }
    let wa_text = wa.to_str().unwrap().to_string();
    let wb_text = wb.to_str().unwrap().to_string();
    for (space, text) in [
        ("agent_un_a", wa_text.as_str()),
        ("agent_un_b", wb_text.as_str()),
    ] {
        insert_agent(&context, &project, space, "worker", Some(text));
        record_now(
            &context,
            &project,
            space,
            &format!("tree_{space}"),
            &LaunchBaseline::default(),
        );
    }
    let me_pid = std::process::id().to_string();
    for (space, scope) in [
        ("agent_un_a", "fake-scope-un-a"),
        ("agent_un_b", "fake-scope-un-b"),
    ] {
        let dir = context.data_dir.join(scope);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("cgroup.procs"), format!("{me_pid}\n")).unwrap();
        std::fs::write(dir.join("cgroup.kill"), "").unwrap();
        wefton_process::space_observe::write_observation(
            &context.data_dir,
            space,
            &format!("tree_{space}"),
            now_ms(),
            &sample_full(),
            0,
            None,
            false,
            &dir,
        )
        .unwrap();
    }
    wefton_process::space_disk::note_look_total("agent_un_a", 0);
    wefton_process::space_disk::note_look_total("agent_un_b", 0);
    let spaces = vec![
        (
            "agent_un_a".to_string(),
            "worker".to_string(),
            Some(wa_text),
        ),
        (
            "agent_un_b".to_string(),
            "worker".to_string(),
            Some(wb_text),
        ),
    ];
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok::<_, WeftonError>(floor_stop_for_project_with_free(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            &spaces,
            now_ms(),
            "agent:agent_un_a",
            0,
        ))
    })
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&wa, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let crate::space_inventory::FloorOutcome::Stopped {
        space_id: space,
        tag,
        killed: _,
    } = outcome
    else {
        panic!("the floor must stop the unseen space, got {outcome:?}");
    };
    assert_eq!(space, "agent_un_a");
    assert!(tag.starts_with("disk_floor:tree_agent_un_a"), "{tag}");
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_un_a")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        row_text(&rows[0], "observedValue").contains("cannot be seen"),
        "{rows:?}"
    );
}

#[test]
fn floor_small_growth_stops_nobody_and_launches_wait() {
    // Rule (c): free space is gone, but nobody grew enough to be the
    // filler and no size is unseen. Nobody is stopped; the outcome carries
    // the wait reason, recorded once no matter how many launches queue.
    let (_temp, context, project) = rig();
    let wa = context.data_dir.join("wt_wait_a");
    let wb = context.data_dir.join("wt_wait_b");
    std::fs::create_dir(&wa).unwrap();
    std::fs::create_dir(&wb).unwrap();
    std::fs::write(wa.join("a.bin"), vec![1u8; 4096]).unwrap();
    std::fs::write(wb.join("b.bin"), vec![2u8; 4096]).unwrap();
    let wa_text = wa.to_str().unwrap().to_string();
    let wb_text = wb.to_str().unwrap().to_string();
    for (space, text) in [
        ("agent_wt_a", wa_text.as_str()),
        ("agent_wt_b", wb_text.as_str()),
    ] {
        insert_agent(&context, &project, space, "worker", Some(text));
        record_now(
            &context,
            &project,
            space,
            &format!("tree_{space}"),
            &LaunchBaseline::default(),
        );
    }
    let me_pid = std::process::id().to_string();
    for (space, scope) in [
        ("agent_wt_a", "fake-scope-wt-a"),
        ("agent_wt_b", "fake-scope-wt-b"),
    ] {
        let dir = context.data_dir.join(scope);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("cgroup.procs"), format!("{me_pid}\n")).unwrap();
        std::fs::write(dir.join("cgroup.kill"), "").unwrap();
        wefton_process::space_observe::write_observation(
            &context.data_dir,
            space,
            &format!("tree_{space}"),
            now_ms(),
            &sample_full(),
            0,
            None,
            false,
            &dir,
        )
        .unwrap();
    }
    wefton_process::space_disk::note_look_total("agent_wt_a", 0);
    wefton_process::space_disk::note_look_total("agent_wt_b", 0);
    let spaces = vec![
        (
            "agent_wt_a".to_string(),
            "worker".to_string(),
            Some(wa_text),
        ),
        (
            "agent_wt_b".to_string(),
            "worker".to_string(),
            Some(wb_text),
        ),
    ];
    for _ in 0..2 {
        let outcome = with_services(&context, Some(&project), |set, _| {
            let (state, _) = inputs_of(set)?;
            Ok::<_, WeftonError>(floor_stop_for_project_with_free(
                state.state.as_ref(),
                &context.data_dir,
                &project,
                &spaces,
                now_ms(),
                "agent:agent_wt_a",
                0,
            ))
        })
        .unwrap();
        let crate::space_inventory::FloorOutcome::Wait { reason } = outcome else {
            panic!("small growth must wait, got {outcome:?}");
        };
        assert!(reason.contains("wait"), "{reason}");
        assert!(reason.contains("等待"), "{reason}");
    }
    // One marker row for the launching space, not one per launch: the
    // leader hears the wait reason once.
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_wt_a")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(row_text(&rows[0], "resource"), "disk_floor");
    assert_eq!(row_text(&rows[0], "action"), "waiting");
}

#[test]
fn inv_reviewer_with_checks_resolves_worker_memory() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_rv", "reviewer", None);
    let view = |context: &GlobalContext, project: &str| {
        with_services(context, Some(project), |set, _| {
            let (state, _) = inputs_of(set)?;
            space_view(
                state.state.as_ref(),
                &context.data_dir,
                project,
                "agent_rv",
                "reviewer",
                None,
                &JsonValue::Null,
                None,
                now_ms(),
            )
        })
        .unwrap()
    };
    // Without checks the reviewer keeps the small default.
    let plain = view(&context, &project);
    assert_eq!(plain.budget.memory.value, "2g");
    assert_eq!(plain.budget.memory.source, "role_default");
    // With checks the review may build, so it resolves the worker's default.
    with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        state
            .state
            .store()
            .update("projects", &project, None, &mut |record| {
                record.fields.insert(
                    "policy".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "required_checks".to_string(),
                        JsonValue::Array(vec![JsonValue::String("lint".to_string())]),
                    )])),
                );
                Ok(Some(record.clone()))
            })?;
        Ok(())
    })
    .unwrap();
    let builds = view(&context, &project);
    assert_eq!(builds.budget.memory.value, "6g");
    assert_eq!(builds.budget.memory.source, "review_builds");
    // Revert check: without the builds default both reads stay 2g.
}

#[test]
fn inv_a_running_check_with_a_lower_ask_is_no_pending_change() {
    let (_temp, context, project) = rig();
    let mut lower = linux_budget();
    lower.memory.amount /= 2;
    for (space, tree, pending) in [
        ("agent_ck", "check-run-1", false),
        ("agent_tn", "tree_1", true),
    ] {
        insert_agent(&context, &project, space, "worker", None);
        let view = with_services(&context, Some(&project), |set, _| {
            let (state, _) = inputs_of(set)?;
            record_applied(
                state.state.as_ref(),
                &project,
                space,
                tree,
                "cgroup_scope",
                "whole_space",
                &lower,
                &LaunchBaseline::default(),
                "human:test",
                now_ms(),
            )?;
            space_view(
                state.state.as_ref(),
                &context.data_dir,
                &project,
                space,
                "worker",
                None,
                &JsonValue::Null,
                None,
                now_ms(),
            )
        })
        .unwrap();
        assert_eq!(view.pending_next_launch, pending, "{tree}");
    }
}

#[test]
fn inv_slowed_space_names_the_limit_and_the_raise_command() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_sl", "worker", None);
    let mut sample = sample_full();
    sample.cpu_used_usec = Some(50_000_000);
    sample.cpu_throttled_usec = Some(40_000_000);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_sl",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        true,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let view = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        space_view(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_sl",
            "worker",
            None,
            &JsonValue::Null,
            None,
            now_ms(),
        )
    })
    .unwrap();
    assert!(view.live.cpu_slowed);
    let text_out = render_text(&project, &[view], false);
    assert!(text_out.contains("slowed by its CPU limit"), "{text_out}");
    assert!(
        text_out.contains("`project limits set 'cpu.worker=<cores>'`"),
        "{text_out}"
    );
    assert!(text_out.contains("受 CPU 限額拖慢"), "{text_out}");
    // Revert check: without the slowed flag the line stays silent.
}

#[test]
fn inv_degraded_cpu_names_unverified_weight() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let view = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        space_view(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_w1",
            "worker",
            None,
            &JsonValue::Null,
            None,
            now_ms(),
        )
    })
    .unwrap();
    let text_out = render_text(&project, &[view], true);
    assert!(
        text_out.contains("scope weight unverified on this machine"),
        "{text_out}"
    );
    assert!(!text_out.contains("scope shares by weight"), "{text_out}");
    // Revert check: without the degraded flag the line claims sharing.
}

#[test]
fn inv_removed_cpu_cap_is_a_pending_change() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_w1", "worker", None);
    let host = HostCaps::linux();
    let stored = JsonValue::Object(BTreeMap::from([(
        "cpu".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "worker".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        )])),
    )]));
    let capped =
        wefton_isolation_rules::space_budget::resolve(&stored, None, "worker", &host).unwrap();
    assert_eq!(capped.cpu_scope_cap_bp, Some(10000));
    let mut sample = sample_full();
    sample.cpu_quota = Some(100000);
    sample.cpu_period = Some(100000);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_w1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        true,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let view = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_w1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &capped,
            &LaunchBaseline::default(),
            "human:test",
            now_ms(),
        )?;
        space_view(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_w1",
            "worker",
            None,
            &JsonValue::Null,
            None,
            now_ms(),
        )
    })
    .unwrap();
    assert!(view.pending_next_launch);
    // Revert check: the old Some-only comparison stays silent here.
}

#[test]
fn inv_shown_cpu_defaults_match_enforced_defaults() {
    // What `limits show` prints is what the next launch enforces: the
    // policy formula and the resolve formula agree on every sample.
    use wefton_isolation_rules::space_budget as enforced;
    use wefton_policy_rules::policy_limits as shown;
    for threads in [1, 2, 4, 8, 26, 32, 64, 128] {
        assert_eq!(
            shown::cpu_machine_pool_cores(threads),
            enforced::cpu_machine_pool_cores(threads),
            "pool for {threads} threads"
        );
        for max_concurrent in [1, 2, 5, 8, 100] {
            for role in ["worker", "reviewer", "check"] {
                assert_eq!(
                    shown::cpu_default_cores(threads, max_concurrent, role),
                    enforced::cpu_default_cores(threads, max_concurrent, role),
                    "default for {threads} threads, {max_concurrent} agents, {role}"
                );
            }
        }
    }
}

/// Scratch next to the test binary, on a real disk: the kept build slot
/// refuses tmpfs, and `tempfile` lands there.
fn on_disk_root(label: &str) -> PathBuf {
    let mut base = std::env::current_exe().unwrap();
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let dir = base.join(format!("wefton-inv-disk-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

#[test]
fn inv_disk_roots_count_work_plus_kept_builds() {
    let root = on_disk_root("roots");
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let worktree = root.join("wt");
    std::fs::create_dir(&worktree).unwrap();
    let worktree_text = worktree.to_str().unwrap().to_string();
    // Without a slot only the worktree counts.
    let roots = space_disk_roots(&data, "proj", Some(&worktree_text));
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].kind, wefton_process::space_disk::KIND_WORK);
    // With a slot both count, under their own kinds.
    let slot = wefton_host_state::cargo_targets::prepare(&data, "proj", &worktree).unwrap();
    let roots = space_disk_roots(&data, "proj", Some(&worktree_text));
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0].kind, wefton_process::space_disk::KIND_WORK);
    assert_eq!(roots[1].kind, wefton_process::space_disk::KIND_KEPT_BUILDS);
    assert_eq!(roots[1].path, slot.path());
    drop(slot);
    // A missing worktree counts nothing at all.
    let gone = data.join("gone");
    let roots = space_disk_roots(&data, "proj", Some(gone.to_str().unwrap()));
    assert!(roots.is_empty());
    let _ = std::fs::remove_dir_all(&root);
    // Revert check: without the kept lookup only one root ever returns.
}

#[cfg(target_os = "linux")]
#[test]
fn diskfair_prelaunch_counts_only_the_seat_even_with_a_kept_cache() {
    let root = on_disk_root("diskfair-prelaunch");
    let data = root.join("data");
    let worktree = root.join("work");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&worktree).unwrap();
    let slot = wefton_host_state::cargo_targets::prepare(&data, "proj", &worktree).unwrap();
    std::fs::write(slot.path().join("build"), vec![b'x'; 1 << 20]).unwrap();
    let prelaunch = walk_space(&data, "proj", "seat", Some(&worktree), None, false).unwrap();
    let live = walk_space(&data, "proj", "seat", Some(&worktree), None, true).unwrap();
    assert_eq!(prelaunch.total, live.total);
    assert_eq!(prelaunch.walk.kept_entries, 0);
    assert_eq!(prelaunch.walk.kept_charge, 0);
    assert_eq!(live.walk.kept_entries, 2);
    assert!(live.walk.kept_charge >= 1 << 20);
    drop(slot);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn inv_big_tree_counts_to_the_end_over_several_looks() {
    let (_temp, context, project) = rig();
    // 300,000 files in 300 folders: more than one look's ENTRY_CAP
    // (100,000), so reconcile, the floor and the view must count over
    // several looks to reach the end. The first file of a folder holds
    // 1 MiB, so the walked bytes also pass the floor's least growth
    // (256 MiB), and the tree takes 300 MiB of the test disk, not more.
    let worktree = context.data_dir.join("wt_big");
    std::fs::create_dir(&worktree).unwrap();
    let filler = vec![1u8; 1024 * 1024];
    for dir in 0..300 {
        let sub = worktree.join(format!("d{dir:03}"));
        std::fs::create_dir(&sub).unwrap();
        for file in 0..1000 {
            let held = if file == 0 { &filler[..] } else { &[] };
            std::fs::write(sub.join(format!("f{file:04}")), held).unwrap();
        }
    }
    // 300,000 files + 300 folders + the worktree itself.
    let full = 300_000 + 300 + 1;
    let worktree_text = worktree.to_str().unwrap().to_string();
    insert_agent(
        &context,
        &project,
        "agent_big",
        "worker",
        Some(&worktree_text),
    );
    // An entries cap of 250,000 trips only when the whole tree is
    // counted: one look stops at 100,000.
    let stored = JsonValue::Object(BTreeMap::from([(
        "entries".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "worker".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(250_000)),
        )])),
    )]));
    let budget = wefton_isolation_rules::space_budget::resolve(
        &stored,
        None,
        "worker",
        &HostCaps {
            logical_cpus: 8,
            windows: false,
        },
    )
    .unwrap();
    assert_eq!(budget.entries.amount, 250_000);
    record_now(
        &context,
        &project,
        "agent_big",
        "tree_big",
        &LaunchBaseline::default(),
    );
    // RECONCILE counts to the end: the entries breach trips.
    let outcome = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        reconcile_space(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_big",
            &budget,
            Some(&worktree),
            now_ms(),
            "agent:agent_big",
        )
    })
    .unwrap();
    assert_eq!(outcome.breaches, vec!["disk_entries:tree_big".to_string()]);
    let rows = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        breach_rows_for_space(state.state.as_ref(), &project, "agent_big")
    })
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(row_text(&rows[0], "resource"), "disk_entries");
    assert!(
        row_text(&rows[0], "observedValue").contains("300301 entries"),
        "the breach names the full count: {:?}",
        row_text(&rows[0], "observedValue")
    );
    // FLOOR counts to the end: a fake live scope, free space gone, the
    // baseline far below. Only the full ~300 MiB walk grows past the
    // floor's least growth; one look's ~100 MiB would wait instead.
    let scope = context.data_dir.join("fake-scope-big");
    std::fs::create_dir(&scope).unwrap();
    std::fs::write(scope.join("cgroup.procs"), "424242\n").unwrap();
    std::fs::write(scope.join("cgroup.kill"), "").unwrap();
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_big",
        "tree_big",
        now_ms(),
        &sample_full(),
        0,
        None,
        false,
        &scope,
    )
    .unwrap();
    wefton_process::space_disk::note_look_total("agent_big", 100);
    let spaces = vec![(
        "agent_big".to_string(),
        "worker".to_string(),
        Some(worktree_text.clone()),
    )];
    let floor = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        Ok::<_, WeftonError>(floor_stop_for_project_with_free(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            &spaces,
            now_ms(),
            "agent:agent_big",
            0,
        ))
    })
    .unwrap();
    let crate::space_inventory::FloorOutcome::Stopped { space_id, tag, .. } = floor else {
        panic!("the floor must stop the grown space, got {floor:?}");
    };
    assert_eq!(space_id, "agent_big");
    assert!(tag.starts_with("disk_floor:"), "{tag}");
    // The floor measured the whole tree: what it noted equals an
    // independent full count over the same roots.
    let roots = space_measure_roots(
        &context.data_dir,
        &project,
        "agent_big",
        Some(&worktree_text),
    );
    let mut walker = wefton_process::space_disk::DiskWalker::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let independent = loop {
        let walk = walker.look_capped(&roots, deadline, wefton_process::space_disk::ENTRY_CAP);
        if walk.status != wefton_process::space_disk::DiskStatus::Unconfirmed {
            break walk;
        }
    };
    assert_eq!(independent.entries, full);
    assert_eq!(
        wefton_process::space_disk::last_look_total("agent_big"),
        Some(independent.total_allocated)
    );
    // VIEW counts to the end and says nothing of counting.
    let view = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        space_view(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_big",
            "worker",
            Some(&worktree_text),
            &stored,
            None,
            now_ms(),
        )
    })
    .unwrap();
    let disk = view.live.disk.as_ref().expect("the view walks the disk");
    assert_eq!(disk.status, "recorded", "{disk:?}");
    assert_eq!(disk.entries, full, "{disk:?}");
    let (text, _) = run_spaces(&context, &[]);
    assert!(
        text.contains("300301 entries"),
        "the view names the full count: {text}"
    );
    assert!(!text.contains("counting"), "nothing still counts: {text}");
    // ... and the view says "still counting" while a pass is open: the
    // same view with an unconfirmed walk says it.
    let mut counting = view;
    counting.live.disk.as_mut().unwrap().status = "unconfirmed".into();
    let said = render_text(&project, std::slice::from_ref(&counting), false);
    assert!(
        said.contains("counting, totals are a lower bound"),
        "an unfinished pass says so: {said}"
    );
    // Revert check: with one look per measure the entries breach stays
    // absent (100,000 < 250,000), the floor waits (~100 MiB of growth),
    // and the view shows 100,000 entries with "counting".
}

#[cfg(target_os = "linux")]
#[test]
fn inv_disk_watch_roots_include_the_scratch_folder() {
    let root = on_disk_root("measure-roots");
    let data = root.join("data");
    let scratch = wefton_host_state::scratch::space_root(&data, "proj", "seat");
    std::fs::create_dir_all(&scratch).unwrap();
    let roots = space_measure_roots(&data, "proj", "seat", None);
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].kind, wefton_process::space_disk::KIND_TEMP);
    assert_eq!(roots[0].path, scratch);
    let _ = std::fs::remove_dir_all(&root);
}

// Linux launch semantics (the scope keeps its own hard quota); other
// systems' launches set no cgroup quota and keep the cap comparison.
#[cfg(target_os = "linux")]
#[test]
fn inv_rvq_default_dispatcher_has_nothing_pending() {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_d1", "dispatcher", None);
    let budget = wefton_isolation_rules::space_budget::resolve(
        &JsonValue::Null,
        None,
        "dispatcher",
        &HostCaps::linux(),
    )
    .unwrap();
    assert_eq!(budget.cpu_scope_cap_bp, None);
    assert!(!budget.cpu_shared);
    // What the kernel holds for this unshared role: its own hard quota.
    let mut sample = sample_full();
    sample.cpu_quota = Some(100000);
    sample.cpu_period = Some(100000);
    sample.cpu_weight = Some(100);
    sample.memory_max = None;
    sample.pids_max = Some(budget.processes.amount);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_d1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        true,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let view = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_d1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &budget,
            &LaunchBaseline::default(),
            "human:test",
            now_ms(),
        )?;
        space_view(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_d1",
            "dispatcher",
            None,
            &JsonValue::Null,
            None,
            now_ms(),
        )
    })
    .unwrap();
    println!(
        "RVQ applied quota={:?} cap={:?} pending={}\n{}",
        view.applied.cpu_quota_bp,
        view.budget.cpu_scope_cap_bp,
        view.pending_next_launch,
        render_text(&project, std::slice::from_ref(&view), false)
    );
    assert!(
        !view.pending_next_launch,
        "nothing was changed since the launch"
    );
}

/// One space viewed with `stored` limits and a scope sample carrying
/// `quota`/`period`: the launch row records the same budget, so only a
/// CPU difference can report pending. Returns pending, the budget and
/// the applied quota.
#[cfg(target_os = "linux")]
fn pending_for_cpu(
    role: &str,
    stored: &JsonValue,
    quota: Option<u64>,
    period: Option<u64>,
) -> (bool, SpaceBudget, Option<u64>) {
    let (_temp, context, project) = rig();
    insert_agent(&context, &project, "agent_d1", role, None);
    let budget =
        wefton_isolation_rules::space_budget::resolve(stored, None, role, &HostCaps::linux())
            .unwrap();
    let mut sample = sample_full();
    sample.cpu_quota = quota;
    sample.cpu_period = period;
    sample.cpu_weight = Some(100);
    sample.memory_max = None;
    sample.pids_max = Some(budget.processes.amount);
    wefton_process::space_observe::write_observation(
        &context.data_dir,
        "agent_d1",
        "tree_1",
        now_ms(),
        &sample,
        0,
        None,
        true,
        Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    let view = with_services(&context, Some(&project), |set, _| {
        let (state, _) = inputs_of(set)?;
        record_applied(
            state.state.as_ref(),
            &project,
            "agent_d1",
            "tree_1",
            "cgroup_scope",
            "whole_space",
            &budget,
            &LaunchBaseline::default(),
            "human:test",
            now_ms(),
        )?;
        space_view(
            state.state.as_ref(),
            &context.data_dir,
            &project,
            "agent_d1",
            role,
            None,
            stored,
            None,
            now_ms(),
        )
    })
    .unwrap();
    (view.pending_next_launch, budget, view.applied.cpu_quota_bp)
}

#[cfg(target_os = "linux")]
fn stored_cpu(key: &str, cores: f64) -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    let mut cpu = BTreeMap::new();
    cpu.insert(key.to_string(), JsonValue::Number(JsonNumber::Float(cores)));
    let mut stored = BTreeMap::new();
    stored.insert("cpu".to_string(), JsonValue::Object(cpu));
    JsonValue::Object(stored)
}

/// An unshared role whose person set a value: the scope carries the cap,
/// and the view compares with it.
#[cfg(target_os = "linux")]
#[test]
fn inv_unshared_role_with_a_cap_has_nothing_pending() {
    let stored = stored_cpu("reviewer", 0.5);
    let (pending, budget, applied) =
        pending_for_cpu("dispatcher", &stored, Some(50000), Some(100000));
    assert_eq!(budget.cpu_scope_cap_bp, Some(5000));
    assert!(!budget.cpu_shared);
    assert_eq!(applied, Some(5000));
    assert!(!pending, "the scope carries the person's cap");
}

/// A removed cap: the launch ran with the old hard quota, the budget
/// resolves none, so the next launch changes the scope.
#[cfg(target_os = "linux")]
#[test]
fn inv_removed_cpu_cap_is_pending_for_the_next_launch() {
    let (pending, budget, applied) =
        pending_for_cpu("worker", &JsonValue::Null, Some(50000), Some(100000));
    assert_eq!(budget.cpu_scope_cap_bp, None);
    assert!(budget.cpu_shared);
    assert_eq!(applied, Some(5000));
    assert!(pending, "the old hard quota goes away at the next launch");
    // The same on an unshared role: the old cap differs from the role's
    // own quota, which the next launch restores.
    let (pending, budget, applied) =
        pending_for_cpu("dispatcher", &JsonValue::Null, Some(50000), Some(100000));
    assert_eq!(budget.cpu_scope_cap_bp, None);
    assert_eq!(applied, Some(5000));
    assert!(pending, "the role's own quota returns at the next launch");
}

/// The inventory's expectation is what the launch really sets: the same
/// budget through `from_policy` plus `with_resolved_cpu` carries the
/// same hard quota the view compares with.
#[cfg(target_os = "linux")]
#[test]
fn inv_expected_scope_quota_matches_what_launch_sets() {
    use wefton_isolation_backends::bwrap_launch::ScopeLimits;
    use wefton_isolation_rules::space_budget::{expected_scope_quota_bp, resolve};
    for (role, stored) in [
        ("dispatcher", JsonValue::Null),
        ("dispatcher", stored_cpu("reviewer", 0.5)),
        ("worker", JsonValue::Null),
        ("worker", stored_cpu("worker", 2.0)),
    ] {
        let budget = resolve(&stored, None, role, &HostCaps::linux()).unwrap();
        let launched = ScopeLimits::from_policy(
            &budget.memory.value,
            budget.processes.amount,
            budget.cpu_cores,
        )
        .unwrap()
        .with_resolved_cpu(
            budget.cpu_scope_cap_bp,
            budget.cpu_shared.then_some(budget.cpu_weight),
        )
        .cpu_quota_bp();
        assert_eq!(
            launched,
            expected_scope_quota_bp(&budget),
            "launch and view agree for {role} with {stored:?}"
        );
    }
}

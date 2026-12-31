use super::*;

#[cfg(target_os = "linux")]
#[test]
fn maint_full_pass_runs_all_parts() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    let (_, reply) = retired_with_leftovers(&fixture);
    ready_runtime(root, ONE_MODEL);
    let (code, lines) = maint(root, &["--actor", "human:test", "--project", PROJECT]);
    let parts: Vec<_> = lines
        .iter()
        .filter_map(|line| line["part"].as_str())
        .collect();
    assert_eq!(
        parts,
        [
            "prune",
            "cleanup",
            "models",
            "worktrees",
            "runtime-updates",
            "runtime-install",
            "storage",
            "integration-branches",
            "review-packets",
            "review-copies"
        ],
        "{lines:?}"
    );
    assert_eq!(lines[0]["pruned"], 1, "{lines:?}");
    assert!(!reply.exists());
    let leftovers = lines[1]["removed"].as_u64().unwrap() + lines[1]["skipped"].as_u64().unwrap();
    assert_eq!(leftovers, 1, "{lines:?}");
    assert_eq!(lines[2]["ok"], true, "{lines:?}");
    assert_eq!(lines[2]["applied"], true);
    assert_eq!(lines[2]["catalog"].as_array().unwrap().len(), 1);
    // The install part runs in a manual pass too: with nothing installed it
    // reports each missing runtime and installs none.
    assert_eq!(lines[5]["part"], "runtime-install");
    assert_eq!(lines[5]["ok"], true, "{lines:?}");
    assert_eq!(lines[5]["installed"], 0, "{lines:?}");
    assert_eq!(lines[7]["part"], "integration-branches", "{lines:?}");
    assert_eq!(lines[7]["ok"], true, "{lines:?}");
    assert!(
        fixture
            .state
            .store()
            .get("model-policy", "policy")
            .unwrap()
            .is_some(),
        "catalog applied by default"
    );
    let last = &lines[10];
    assert_eq!(last["ok"], lines[1]["ok"]);
    assert_eq!(last["parts"].as_array().unwrap().len(), 10);
    assert_eq!(code, Some(if last["ok"] == true { 0 } else { 1 }));
    let events = pass_events(&fixture);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].actor, "human:test");
    assert_eq!(data_text(&events[0], "gate").as_deref(), Some("MAINT"));
    assert_eq!(
        data_text(&events[0], "actor").as_deref(),
        Some("human:test")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn maint_no_apply_models_is_dry_run() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    ready_runtime(root, ONE_MODEL);
    let (code, lines) = maint(
        root,
        &[
            "--only",
            "models",
            "--no-apply-models",
            "--actor",
            "human:test",
        ],
    );
    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(lines[0]["part"], "models");
    assert_eq!(lines[0]["ok"], true);
    assert_eq!(lines[0]["applied"], false);
    assert!(lines[0].get("catalog").is_none());
    assert!(
        fixture
            .state
            .store()
            .get("model-policy", "policy")
            .unwrap()
            .is_none()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn maint_only_prune() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    let (_, reply) = retired_with_leftovers(&fixture);
    let (code, lines) = maint(
        root,
        &[
            "--only",
            "prune",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
        ],
    );
    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["part"], "prune");
    assert_eq!(lines[0]["pruned"], 1);
    assert_eq!(
        lines[1]["parts"],
        serde_json::json!([{"part": "prune", "ok": true}])
    );
    assert!(!reply.exists());
    assert_eq!(
        root.join("plugin-state/fixture.cli")
            .read_dir()
            .unwrap()
            .count(),
        1
    );
    let (code, lines) = maint(root, &["--only", "prune", "--actor", "human:test"]);
    assert_eq!(code, Some(0));
    assert_eq!(lines[0]["skipped"], "no_project");
    let (code, _) = maint(root, &["--only", "bogus", "--actor", "human:test"]);
    assert_eq!(code, Some(2));
}

#[cfg(target_os = "linux")]
#[test]
fn maint_kind_filter() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    retired_with_leftovers(&fixture);
    let count = |kind: &str| {
        let (code, lines) = maint(
            root,
            &[
                "--only",
                "cleanup",
                "--kind",
                kind,
                "--actor",
                "human:test",
                "--project",
                PROJECT,
            ],
        );
        assert_eq!(code, Some(0), "{lines:?}");
        assert_eq!(lines[0]["skipped"], 0, "{lines:?}");
        lines[0]["removed"].as_u64().unwrap()
    };
    assert_eq!(count("volume"), 0);
    assert_eq!(count("worktree"), 0);
    assert_eq!(count("state"), 1);
    assert_eq!(count("state"), 0);
    let (code, _) = maint(
        root,
        &[
            "--only",
            "cleanup",
            "--kind",
            "disk",
            "--actor",
            "human:test",
        ],
    );
    assert_eq!(code, Some(2));
}

#[cfg(target_os = "linux")]
#[test]
fn maint_pass_alias_notice() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    for lang in ["en", "zh-TW"] {
        let (code, lines, stderr) = maint_env(
            root,
            &[
                "pass",
                "--only",
                "prune",
                "--actor",
                "human:test",
                "--project",
                PROJECT,
            ],
            lang,
        );
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(lines[0]["part"], "prune");
        assert!(
            stderr.contains("`maintenance pass` is deprecated"),
            "{stderr}"
        );
        assert!(stderr.contains("請改用：wefton maintenance"), "{stderr}");
    }
    let (_, _, stderr) = maint_env(root, &["--only", "prune", "--actor", "human:test"], "en");
    assert!(!stderr.contains("deprecated"));
    assert!(stderr.contains("no project given") && stderr.contains("未指定專案"));
}

#[cfg(target_os = "linux")]
#[test]
fn maint_part_failure_continues() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    ready_runtime(root, "printf 'corrupt'");
    let missing = "project_ffffffffffffffffffffffffffffffff";
    let (code, lines) = maint(root, &["--actor", "human:test", "--project", missing]);
    let parts: Vec<_> = lines
        .iter()
        .filter_map(|line| line["part"].as_str())
        .collect();
    assert_eq!(
        parts,
        [
            "prune",
            "cleanup",
            "models",
            "worktrees",
            "runtime-updates",
            "runtime-install",
            "storage",
            "integration-branches",
            "review-packets",
            "review-copies"
        ],
        "{lines:?}"
    );
    assert_eq!(lines[0]["ok"], false);
    assert!(lines[0]["code"].is_string());
    assert_eq!(lines[2]["ok"], false);
    assert_eq!(lines[3]["ok"], false);
    assert_eq!(lines[4]["ok"], true);
    assert_eq!(lines[4]["part"], "runtime-updates");
    assert_eq!(lines[5]["ok"], true);
    assert_eq!(lines[5]["part"], "runtime-install");
    assert_eq!(lines[6]["ok"], true);
    assert_eq!(lines[6]["part"], "storage");
    assert_eq!(lines[7]["ok"], false);
    assert_eq!(lines[7]["part"], "integration-branches");
    assert_eq!(lines[8]["ok"], false);
    assert_eq!(lines[10]["ok"], false);
    assert_eq!(code, Some(1));
    let (code, lines) = maint(root, &["--only", "models", "--actor", "human:test"]);
    assert_eq!(lines[0]["ok"], false, "{lines:?}");
    assert_eq!(lines[1]["ok"], false, "{lines:?}");
    assert_eq!(code, Some(1));
}

#[cfg(target_os = "linux")]
struct ExtraStep(&'static str);

#[cfg(target_os = "linux")]
impl wefton_maintenance::ops_maintenance_steps::MaintenanceStep for ExtraStep {
    fn name(&self) -> &'static str {
        self.0
    }
    fn scope(&self) -> wefton_maintenance::ops_maintenance_steps::StepScope {
        wefton_maintenance::ops_maintenance_steps::StepScope::Global
    }
    fn run(
        &self,
        ctx: &wefton_maintenance::ops_maintenance_steps::StepContext<'_>,
    ) -> wefton_maintenance::ops_maintenance_steps::StepOutcome {
        wefton_maintenance::ops_maintenance_steps::StepOutcome::success(
            [("actorSeen".into(), V::String(ctx.request.actor.clone()))].into(),
        )
    }
}

#[cfg(target_os = "linux")]
#[test]
fn maint_extra_step_pluggable() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: root.to_path_buf(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let run = |args: &[&str]| {
        let mut steps = wefton_maintenance::ops_maintenance_steps::default_steps();
        steps.push(Box::new(ExtraStep("extra")));
        let argv: Vec<String> = std::iter::once("maintenance")
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect();
        let mut out = Vec::new();
        wefton::maintenance_command::run_with_steps(&argv, &context, steps, &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let only = run(&["--only", "extra", "--actor", "human:test"]);
    assert_eq!(only.len(), 2);
    assert_eq!(only[0]["part"], "extra");
    assert_eq!(only[0]["ok"], true);
    assert_eq!(only[0]["actorSeen"], "human:test");
    let all = run(&["--no-apply-models", "--actor", "human:test"]);
    let parts: Vec<_> = all
        .iter()
        .filter_map(|line| line["part"].as_str())
        .collect();
    assert_eq!(
        parts,
        [
            "prune",
            "cleanup",
            "models",
            "worktrees",
            "runtime-updates",
            "runtime-install",
            "extra",
            "review-packets",
            "review-copies"
        ]
    );
    assert_eq!(all[0]["skipped"], "no_project");
}

#[cfg(target_os = "linux")]
#[test]
fn maint_no_project_worktrees_skip_notice() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    retired_with_leftovers(&fixture);
    ready_runtime(root, ONE_MODEL);
    let keep = root.join("wt-keep");
    git(
        &root.join("repo"),
        &[
            "worktree",
            "add",
            keep.to_str().unwrap(),
            "-b",
            "keep-branch",
        ],
    );
    let probe = keep.join("keep.txt");
    std::fs::write(&probe, "keep\n").unwrap();
    let (code, lines) = maint(root, &["--actor", "human:test"]);
    let worktrees = lines
        .iter()
        .find(|line| line["part"].as_str() == Some("worktrees"))
        .unwrap_or_else(|| panic!("worktrees part line: {lines:?}"));
    assert_eq!(worktrees["skipped"], "no_project", "{lines:?}");
    assert_eq!(
        worktrees["notice"], "worktrees: skipped, no project given / 工作樹：未指定專案，已略過",
        "{lines:?}"
    );
    assert_eq!(worktrees["ok"], true, "{lines:?}");
    assert_eq!(code, Some(0), "{lines:?}");
    assert!(probe.exists(), "skipped worktrees step deletes nothing");
}

#[cfg(target_os = "linux")]
pub(super) fn spawn_role(fixture: &Fixture, role: AgentRole, name: &str) -> String {
    let mut request = fixture.request();
    request.role = role;
    request.name = Some(name.into());
    agent_lifecycle::spawn_agent(&fixture.lifecycle, &request)
        .unwrap()
        .agent
        .id
}

#[cfg(target_os = "linux")]
#[test]
fn maint_agent_leader_passes_and_audits() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    let id = spawn_role(&fixture, AgentRole::Leader, "lead");
    let leader = format!("agent:{id}");
    // The leader role alone is not enough: a live lease must name the agent.
    let leases =
        wefton_agents::lease_store::lease_store(fixture.state.clone(), Duration::from_secs(3600))
            .unwrap();
    wefton_agents::lease_store::acquire_lease(
        &leases,
        PROJECT,
        &id,
        "human:test",
        Duration::from_secs(3600),
        std::time::SystemTime::now(),
    )
    .unwrap();
    let (_, lines, stderr) = maint_env(
        root,
        &["--only", "prune", "--actor", &leader, "--project", PROJECT],
        "en",
    );
    assert!(!stderr.contains("human-only"), "{stderr}");
    assert_eq!(lines[0]["part"], "prune", "{stderr}");
    let events = pass_events(&fixture);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].actor, leader);
    assert_eq!(data_text(&events[0], "gate").as_deref(), Some("MAINT"));
    assert_eq!(
        data_text(&events[0], "actor").as_deref(),
        Some(leader.as_str())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn maint_worker_agent_refused() {
    let fixture = Fixture::new();
    let root = fixture._temp.path();
    let worker = format!("agent:{}", spawn(&fixture));
    for actor in [worker.as_str(), "agent:ghost", "system"] {
        let (code, lines, stderr) =
            maint_env(root, &["--actor", actor, "--project", PROJECT], "en");
        assert_eq!(code, Some(1), "{stderr}");
        assert!(lines.is_empty());
        assert!(stderr.contains("needs the project leader"), "{stderr}");
    }
    assert!(pass_events(&fixture).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn quotaread_status_json_reports_tightest_window_first() {
    use std::time::UNIX_EPOCH;
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
    };
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let f = Fixture::new();
    let id = spawn(&f);
    let binding = UsageBinding {
        project_id: PROJECT.into(),
        runtime_or_route_id: "vendor.cli".into(),
        opaque_source_binding: "source".into(),
        pool_model_associations: vec![],
        selected_at: UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: Some(id),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let read = NormalizedRead {
        windows: [
            ("weekly", 100.0, 86400),
            ("five_hour", 93.0, 3600),
            ("60m", 5.0, 1800),
        ]
        .into_iter()
        .map(|(window, used, reset)| NormalizedWindow {
            quota: QuotaIdentity {
                project_id: PROJECT.into(),
                runtime_or_route_id: "vendor.cli".into(),
                opaque_source_id: "source".into(),
                pool: "main".into(),
                window: window.into(),
                model_scope: None,
            },
            used_percent: Some(used),
            remaining_percent: Some(100.0 - used),
            reset_at_utc: Some(UNIX_EPOCH + Duration::from_secs(reset)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        })
        .collect(),
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(f.state.clone()),
        &binding,
        &read,
        UNIX_EPOCH,
    )
    .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["status", "--json", "--data-dir"])
        .arg(f._temp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        json["quota"],
        "vendor.cli weekly used 100% reset 1970-01-02T00:00:00.000Z\nvendor.cli five_hour used 93% reset 1970-01-01T01:00:00.000Z\nvendor.cli 60m used 5% reset 1970-01-01T00:30:00.000Z"
    );
    let human = crate::harness::ext::wefton_command()
        .args(["status", "--human", "--data-dir"])
        .arg(f._temp.path())
        .output()
        .unwrap();
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("Resources / 資源: cpu "));
    assert!(
        human.contains("Quota / 配額: vendor.cli weekly used 100% reset 1970-01-02T00:00:00.000Z")
    );
}

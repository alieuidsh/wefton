use super::r15::{Model, Project, UnusedPort};
use super::*;
use wefton_foundation::core_error::JsonNumber;
use wefton_maintenance::ops_maintenance::{
    MaintenancePassRequest, MaintenancePassResult, maintenance_coordinator, run_maintenance_pass,
};
use wefton_maintenance::ops_retention_data::{
    DataRetentionResult, ProjectPruneRequest, RetentionSkip, prune_project_data,
};

fn days(count: u64) -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_secs(count * 86_400)
}

fn limits(run_log_days: u64) -> Project {
    let days = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let retention = JsonValue::Object(BTreeMap::from([
        ("run_log_days".into(), days(run_log_days)),
        ("temp_days".into(), days(7)),
        ("reports_days".into(), days(90)),
        ("reports_max_mb".into(), days(200)),
        ("review_copies_retained_days".into(), days(14)),
        ("review_copies_retained_max_mb".into(), days(2048)),
    ]));
    Project(Ok(JsonValue::Object(BTreeMap::from([(
        "retention".into(),
        retention,
    )]))))
}

fn seed(rig: &Rig, relative: &str, agent: char) {
    let path = PathBuf::from("data").join(relative);
    let mut m = rig.0.lock().unwrap();
    for parent in path.ancestors().skip(1) {
        m.directories.insert(parent.to_path_buf());
    }
    m.files.insert(path.clone(), b"x".to_vec());
    m.files.insert(
        path.with_extension("json"),
        format!(
            r#"{{"projectId":"p","agentId":"{}","state":"done"}}"#,
            id(agent)
        )
        .into_bytes(),
    );
    m.retention_owned = true;
}

fn exists(rig: &Rig, relative: &str) -> bool {
    rig.0
        .lock()
        .unwrap()
        .files
        .contains_key(&PathBuf::from("data").join(relative))
}

fn entry(
    rig: &Rig,
    project: &Project,
    actor: &str,
    age: u64,
) -> Result<DataRetentionResult, WeftonError> {
    prune_project_data(
        rig,
        rig,
        project,
        &ProjectPruneRequest {
            data_dir: "data".into(),
            project_id: "p".into(),
            actor: actor.into(),
            now: days(age),
        },
    )
}

fn pass(
    rig: &Rig,
    project: Project,
    sync_fails: bool,
    age: u64,
) -> Result<MaintenancePassResult, WeftonError> {
    let owner = graph_support::owner();
    let coordinator = maintenance_coordinator(
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        (
            owner.clone(),
            Arc::new(Model(sync_fails)),
            Arc::new(UnusedPort),
            owner.clone(),
        ),
        Arc::new(project),
        owner.clone(),
        owner,
        Arc::new(UnusedPort),
    );
    run_maintenance_pass(
        &coordinator,
        &MaintenancePassRequest {
            data_dir: "data".into(),
            project_id: "p".into(),
            actor: "human:owner".into(),
            apply_models: sync_fails,
            now: days(age),
        },
    )
}

fn records(result: &DataRetentionResult, key: &str) -> u64 {
    result.counts[key].records
}

#[test]
fn r17_limits_from_effective_project_limits() {
    let kept = Rig::fixture();
    seed(&kept, "runs/a.log", 'd');
    let result = entry(&kept, &Project::empty(), "human:owner", 2).unwrap();
    assert_eq!(records(&result, "pruned"), 0);
    assert!(exists(&kept, "runs/a.log"));

    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let result = entry(&rig, &limits(1), "human:owner", 2).unwrap();
    assert!(!result.dry_run);
    assert_eq!(records(&result, "runs.pruned"), 1);
    assert_eq!(records(&result, "pruned"), 1);
    assert!(!exists(&rig, "runs/a.log"));
}

#[test]
fn r17_limits_invalid_value_refuses() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let error = entry(&rig, &limits(0), "human:owner", 30).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&string("retention_policy_invalid"))
    );
    assert!(exists(&rig, "runs/a.log"));
}

fn report_limits(reports_days: u64) -> Project {
    let days = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let retention = JsonValue::Object(BTreeMap::from([
        ("run_log_days".into(), days(1)),
        ("temp_days".into(), days(7)),
        ("reports_days".into(), days(reports_days)),
        ("reports_max_mb".into(), days(200)),
        ("review_copies_retained_days".into(), days(14)),
        ("review_copies_retained_max_mb".into(), days(2048)),
    ]));
    Project(Ok(JsonValue::Object(BTreeMap::from([(
        "retention".into(),
        retention,
    )]))))
}

#[test]
fn r17_report_day_bounds_36500_accepted_36501_refused() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let result = entry(&rig, &report_limits(36_500), "human:owner", 2).unwrap();
    assert!(!result.dry_run);
    assert_eq!(result.counts["runs.pruned"].records, 1);
    assert_eq!(result.counts["pruned"].records, 1);
    assert!(!exists(&rig, "runs/a.log"));

    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let error = entry(&rig, &report_limits(36_501), "human:owner", 2).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&string("retention_policy_invalid"))
    );
    assert!(exists(&rig, "runs/a.log"));
}

#[test]
fn r17_per_category_counts() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    seed(&rig, "runs/gate.log", 'd');
    seed(&rig, "replies/b.reply", 'd');
    seed(&rig, "temp/c.tmp", 'd');
    let result = entry(&rig, &Project::empty(), "human:owner", 30).unwrap();
    assert_eq!(result.skipped, None);
    for key in ["runs.pruned", "replies.pruned", "temp.pruned"] {
        assert_eq!(records(&result, key), 1, "{key}");
    }
    assert_eq!(records(&result, "runs.kept"), 3);
    assert_eq!(records(&result, "replies.kept"), 1);
    assert_eq!(records(&result, "temp.kept"), 1);
    assert_eq!(records(&result, "pruned"), 3);
    assert_eq!(records(&result, "kept"), 5);
    assert!(exists(&rig, "runs/gate.log"));
    for removed in ["runs/a.log", "replies/b.reply", "temp/c.tmp"] {
        assert!(!exists(&rig, removed), "{removed}");
    }
}

#[test]
fn r17_prune_entry_refuses_agent_actor() {
    // The gate uses the shared person definition now (`is_human_principal`:
    // any non-blank name after `human:`), like every other gate, so a
    // whitespace name counts as the person; only a bound agent process is
    // stopped from claiming it, at the CLI entry.
    for actor in ["agent:x", "system", "human:"] {
        let rig = Rig::fixture();
        seed(&rig, "runs/a.log", 'd');
        let error = entry(&rig, &Project::empty(), actor, 30).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(
            error.details.get("reason"),
            Some(&string("leader_required")),
            "{actor}"
        );
        assert!(exists(&rig, "runs/a.log"), "{actor}");
        assert_eq!(rig.0.lock().unwrap().writes, 0, "{actor}");
    }
}

#[test]
fn r17_prune_entry_lock_held_no_removal() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    rig.0.lock().unwrap().maintenance_held = true;
    let result = entry(&rig, &Project::empty(), "human:owner", 30).unwrap();
    assert_eq!(result.skipped, Some(RetentionSkip::MaintenanceRunning));
    assert_eq!(result.reason.as_deref(), Some("maintenance_running"));
    assert!(result.counts.is_empty());
    assert!(exists(&rig, "runs/a.log"));
    let m = rig.0.lock().unwrap();
    assert_eq!(m.writes, 0);
    assert!(!m.records.contains_key("retention-intents"));
}

#[test]
fn r17_busy_agent_files_kept() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    {
        let mut m = rig.0.lock().unwrap();
        m.records
            .insert("runs".into(), vec![super::r19::running_run(&id('d'))]);
    }
    let result = entry(&rig, &Project::empty(), "human:owner", 30).unwrap();
    assert_eq!(records(&result, "runs.pruned"), 0);
    assert_eq!(records(&result, "runs.kept"), 2);
    assert!(exists(&rig, "runs/a.log"));
    assert_eq!(rig.0.lock().unwrap().writes, 0);
}

#[test]
fn r17_pass_uses_effective_limits() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let result = pass(&rig, limits(1), false, 2).unwrap();
    let data = result.retention.unwrap().data;
    assert_eq!(records(&data, "runs.pruned"), 1);
    assert!(!exists(&rig, "runs/a.log"));
    assert!(!rig.0.lock().unwrap().maintenance_locked);

    let kept = Rig::fixture();
    seed(&kept, "runs/a.log", 'd');
    let result = pass(&kept, Project::empty(), false, 2).unwrap();
    assert_eq!(records(&result.retention.unwrap().data, "pruned"), 0);
    assert!(exists(&kept, "runs/a.log"));
}

#[test]
fn r17_pass_resolver_error_reported() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let error = pass(&rig, Project(Err(fixture_error())), false, 30).unwrap_err();
    assert_eq!(error, fixture_error());
    assert!(exists(&rig, "runs/a.log"));
    let m = rig.0.lock().unwrap();
    assert_eq!(m.writes, 0);
    assert!(!m.maintenance_locked);
}

#[test]
fn r17_pass_reports_model_sync_error() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let result = pass(&rig, Project::empty(), true, 30).unwrap();
    assert_eq!(result.models, None);
    let [warning] = result.warnings.as_slice() else {
        panic!("one warning")
    };
    assert_eq!(warning.step, "models");
    assert_eq!(warning.code, "UNSUPPORTED");
    assert_eq!(warning.reason, None);
    assert_eq!(warning.message, "unused fixture capability");
    assert_eq!(records(&result.retention.unwrap().data, "pruned"), 1);
    assert!(!exists(&rig, "runs/a.log"));
}

fn reason_of(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

#[test]
fn r17_no_override_project_prunes_with_resolved_defaults() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let result = entry(&rig, &Project::empty(), "human:owner", 13).unwrap();
    assert_eq!(records(&result, "runs.pruned"), 0);
    assert_eq!(records(&result, "runs.kept"), 2);
    assert!(exists(&rig, "runs/a.log"));
    let result = entry(&rig, &Project::empty(), "human:owner", 15).unwrap();
    assert_eq!(records(&result, "runs.pruned"), 1);
    assert_eq!(records(&result, "runs.kept"), 1);
    assert!(!exists(&rig, "runs/a.log"));
}

#[test]
fn r17_resolver_without_retention_limits_refuses() {
    for resolved in [
        JsonValue::Object(BTreeMap::new()),
        limits_without("temp_days"),
        limits_without("run_log_days"),
    ] {
        let rig = Rig::fixture();
        seed(&rig, "runs/a.log", 'd');
        let error = entry(&rig, &Project(Ok(resolved)), "human:owner", 30).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(reason_of(&error), Some(&string("retention_policy_invalid")));
        assert!(exists(&rig, "runs/a.log"));
    }
}

fn limits_without(key: &str) -> JsonValue {
    let JsonValue::Object(mut map) = Project::empty().0.unwrap() else {
        panic!("object")
    };
    let Some(JsonValue::Object(retention)) = map.get_mut("retention") else {
        panic!("retention")
    };
    retention.remove(key);
    JsonValue::Object(map)
}

#[test]
fn r17_validator_retention_invalid_becomes_retention_policy_invalid() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let mut invalid = WeftonError {
        code: ErrorCode::InvalidInput,
        message: "retention.run_log_days is invalid".into(),
        details: BTreeMap::from([
            ("reason".into(), string("retention_invalid")),
            ("key".into(), string("run_log_days")),
        ]),
    };
    let error = entry(&rig, &Project(Err(invalid.clone())), "human:owner", 30).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(reason_of(&error), Some(&string("retention_policy_invalid")));
    assert_eq!(error.details.get("key"), Some(&string("run_log_days")));
    assert!(exists(&rig, "runs/a.log"));
    let error = pass(&rig, Project(Err(invalid.clone())), false, 30).unwrap_err();
    assert_eq!(reason_of(&error), Some(&string("retention_policy_invalid")));
    invalid
        .details
        .insert("reason".into(), string("limits_invalid"));
    let error = entry(&rig, &Project(Err(invalid.clone())), "human:owner", 30).unwrap_err();
    assert_eq!(error, invalid);
}

#[test]
fn r17_recovered_but_now_busy_file_counts_once() {
    let rig = Rig::fixture();
    seed(&rig, "runs/run.log", 'd');
    rig.0.lock().unwrap().retention_crash = true;
    let error = entry(&rig, &limits(1), "human:owner", 30).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    {
        let mut m = rig.0.lock().unwrap();
        assert_eq!(m.records["retention-intents"].len(), 1);
        assert!(!m.maintenance_locked, "a failed prune releases the lock");
        m.retention_crash = false;
        m.records
            .insert("runs".into(), vec![super::r19::running_run(&id('d'))]);
    }
    let result = entry(&rig, &limits(1), "human:owner", 30).unwrap();
    assert_eq!(records(&result, "runs.pruned"), 0);
    assert_eq!(records(&result, "runs.kept"), 2);
    assert_eq!(records(&result, "pruned"), 0);
    assert_eq!(records(&result, "kept"), 2);
    assert!(exists(&rig, "runs/run.log"));
}

#[test]
fn r17_retention_failure_keeps_model_sync_warning() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let error = pass(&rig, Project(Err(fixture_error())), true, 30).unwrap_err();
    assert_eq!(error.message, fixture_error().message);
    let Some(JsonValue::Array(rows)) = error.details.get("warnings") else {
        panic!("warnings ride on the error")
    };
    let [JsonValue::Object(row)] = rows.as_slice() else {
        panic!("one warning")
    };
    assert_eq!(row.get("step"), Some(&string("models")));
    assert_eq!(row.get("code"), Some(&string("UNSUPPORTED")));
    assert_eq!(
        row.get("message"),
        Some(&string("unused fixture capability"))
    );
    let plain = pass(&rig, Project(Err(fixture_error())), false, 30).unwrap_err();
    assert_eq!(plain, fixture_error());
}

fn prune_request(
    policy: JsonValue,
) -> wefton_maintenance::ops_retention_data::DataRetentionRequest {
    wefton_maintenance::ops_retention_data::DataRetentionRequest {
        data_dir: "data".into(),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy,
            created_at: UNIX_EPOCH,
        },
        actor: "human:owner".into(),
        dry_run: false,
        now: days(30),
    }
}

#[test]
fn r17_prune_without_resolved_limit_refuses_with_no_default() {
    use wefton_maintenance::ops_retention_data::prune_data_dir;
    let wrap = |retention: JsonValue| {
        let limits = BTreeMap::from([("retention".to_string(), retention)]);
        JsonValue::Object(BTreeMap::from([(
            "limits".to_string(),
            JsonValue::Object(limits),
        )]))
    };
    let days_only = |key: &str| {
        let value = JsonValue::Number(JsonNumber::Unsigned(1));
        wrap(JsonValue::Object(BTreeMap::from([(
            key.to_string(),
            value,
        )])))
    };
    for policy in [
        JsonValue::Object(BTreeMap::new()),
        wrap(JsonValue::Object(BTreeMap::new())),
        days_only("run_log_days"),
        days_only("temp_days"),
    ] {
        let rig = Rig::fixture();
        seed(&rig, "runs/a.log", 'd');
        let error = prune_data_dir(&rig, &rig, &prune_request(policy)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(reason_of(&error), Some(&string("retention_policy_invalid")));
        assert!(exists(&rig, "runs/a.log"));
        assert_eq!(rig.0.lock().unwrap().faults.open, 0, "boundary closed");
    }
}

#[test]
fn r17_pin_recheck_failure_closes_boundary_and_keeps_first_error() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    rig.0.lock().unwrap().faults.recheck = true;
    let error = entry(&rig, &limits(1), "human:owner", 30).unwrap_err();
    assert_eq!(error, super::r15::recheck_error());
    let memory = rig.0.lock().unwrap();
    assert_eq!(memory.faults.open, 0, "boundary closed");
    assert!(!memory.maintenance_locked);
    assert!(memory.files.contains_key(Path::new("data/runs/a.log")));
}

#[test]
fn r17_lock_acquire_error_closes_boundary_and_keeps_first_error() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    rig.0.lock().unwrap().faults.acquire = true;
    let error = entry(&rig, &limits(1), "human:owner", 30).unwrap_err();
    assert_eq!(error, fixture_error());
    let memory = rig.0.lock().unwrap();
    assert_eq!(memory.faults.open, 0, "boundary closed");
    assert!(memory.files.contains_key(Path::new("data/runs/a.log")));
}

#[test]
fn r17_lock_release_error_closes_boundary_and_is_reported() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    rig.0.lock().unwrap().faults.release = true;
    let error = entry(&rig, &limits(1), "human:owner", 30).unwrap_err();
    assert_eq!(error, fixture_error());
    let memory = rig.0.lock().unwrap();
    assert_eq!(memory.faults.open, 0, "boundary closed");
    assert!(
        !memory.maintenance_locked,
        "the failed release still frees the lock"
    );
}

#[test]
fn r17_release_failure_after_successful_run_keeps_model_sync_warning() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    rig.0.lock().unwrap().faults.release = true;
    let error = pass(&rig, Project::empty(), true, 30).unwrap_err();
    assert_eq!(error.message, fixture_error().message);
    let Some(JsonValue::Array(rows)) = error.details.get("warnings") else {
        panic!("warnings ride on the release error")
    };
    let [JsonValue::Object(row)] = rows.as_slice() else {
        panic!("one warning")
    };
    assert_eq!(row.get("step"), Some(&string("models")));
    let plain = pass(&rig, Project::empty(), false, 30).unwrap_err();
    assert_eq!(plain, fixture_error());
}

struct ListRefresh {
    warning: Option<wefton_maintenance::ops_maintenance::MaintenanceWarning>,
    seen: Mutex<Vec<PathBuf>>,
}

impl wefton_maintenance::ops_maintenance::RuntimeListRefresh for ListRefresh {
    fn refresh(
        &self,
        data_dir: &Path,
    ) -> Option<wefton_maintenance::ops_maintenance::MaintenanceWarning> {
        self.seen.lock().unwrap().push(data_dir.to_path_buf());
        self.warning.clone()
    }
}

fn pass_refreshing(rig: &Rig, refresh: Arc<ListRefresh>) -> MaintenancePassResult {
    let owner = graph_support::owner();
    let coordinator = maintenance_coordinator(
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        (
            owner.clone(),
            Arc::new(Model(false)),
            Arc::new(UnusedPort),
            owner.clone(),
        ),
        Arc::new(Project::empty()),
        owner.clone(),
        owner,
        Arc::new(UnusedPort),
    )
    .with_runtime_list_refresh(refresh);
    run_maintenance_pass(
        &coordinator,
        &MaintenancePassRequest {
            data_dir: "data".into(),
            project_id: "p".into(),
            actor: "human:owner".into(),
            apply_models: false,
            now: days(30),
        },
    )
    .unwrap()
}

#[test]
fn a12_pass_list_refresh_warning_is_not_a_failed_pass() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let warning = wefton_maintenance::ops_maintenance::MaintenanceWarning {
        step: "runtime_list".into(),
        code: "runtime_list_rejected".into(),
        reason: Some("runtime_list_rejected".into()),
        message: "the list envelope signature does not verify".into(),
    };
    let refresh = Arc::new(ListRefresh {
        warning: Some(warning.clone()),
        seen: Mutex::new(Vec::new()),
    });
    let result = pass_refreshing(&rig, refresh.clone());
    assert_eq!(result.skipped, None);
    assert!(result.models.is_some());
    assert_eq!(result.warnings, vec![warning]);
    assert_eq!(records(&result.retention.unwrap().data, "pruned"), 1);
    assert_eq!(*refresh.seen.lock().unwrap(), vec![PathBuf::from("data")]);
    assert!(!rig.0.lock().unwrap().maintenance_locked);

    let clean = Rig::fixture();
    let quiet = Arc::new(ListRefresh {
        warning: None,
        seen: Mutex::new(Vec::new()),
    });
    let result = pass_refreshing(&clean, quiet.clone());
    assert!(result.warnings.is_empty());
    assert_eq!(quiet.seen.lock().unwrap().len(), 1);
}

#[test]
fn scheduled_pass_accepts_only_system_and_reports_human_only_steps() {
    use wefton_maintenance::ops_maintenance::run_scheduled_maintenance_pass;
    let rig = Rig::fixture();
    let owner = graph_support::owner();
    let coordinator = maintenance_coordinator(
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        (
            owner.clone(),
            Arc::new(Model(false)),
            Arc::new(UnusedPort),
            owner.clone(),
        ),
        Arc::new(Project::empty()),
        owner.clone(),
        owner,
        Arc::new(UnusedPort),
    );
    let mut request = MaintenancePassRequest {
        data_dir: "data".into(),
        project_id: "p".into(),
        actor: "system:maintenance".into(),
        apply_models: true,
        now: days(2),
    };
    assert_eq!(
        run_maintenance_pass(&coordinator, &request)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    let result = run_scheduled_maintenance_pass(&coordinator, &request).unwrap();
    assert!(result.models.is_some());
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(
        result
            .warnings
            .iter()
            .filter(|w| w.reason.as_deref() == Some("leader_required"))
            .map(|w| w.step.as_str())
            .collect::<Vec<_>>(),
        ["runtime_reprobe"]
    );
    request.actor = "human:owner".into();
    assert_eq!(
        run_scheduled_maintenance_pass(&coordinator, &request)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
}

use wefton_feature_ports::models as sched_models;
use wefton_maintenance::ops_maintenance::RuntimeUpdatesPort;

struct Installing {
    calls: Mutex<Vec<(Option<String>, bool)>>,
    rows: Vec<JsonValue>,
}

impl RuntimeUpdatesPort for Installing {
    fn check_updates(
        &self,
        _: &dyn wefton_feature_ports::plugins::PluginService,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(Vec::new())
    }
    fn install_updates(
        &self,
        _: &dyn wefton_feature_ports::plugins::PluginService,
        project: Option<&str>,
        dry_run: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((project.map(str::to_owned), dry_run));
        Ok(self.rows.clone())
    }
}

struct RecordingModels {
    scheduled: Mutex<Vec<String>>,
}

impl sched_models::ModelService for RecordingModels {
    fn catalog(&self) -> Result<Vec<sched_models::CatalogEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn provider_identity(&self, _: &str) -> Result<sched_models::CatalogEntry, WeftonError> {
        Err(fixture_error())
    }
    fn route(&self, _: &str) -> Result<sched_models::RoutePolicy, WeftonError> {
        Err(fixture_error())
    }
    fn cost_policy(&self) -> Result<sched_models::CostPolicy, WeftonError> {
        Err(fixture_error())
    }
    fn sync(
        &self,
        _: &sched_models::SyncRequest,
    ) -> Result<sched_models::ModelSyncSummary, WeftonError> {
        Ok(sched_models::ModelSyncSummary {
            counts: sched_models::SyncCounts {
                added: 0,
                updated: 0,
                unchanged: 0,
                not_supported: 0,
                failed: 0,
            },
            applied: false,
            error: None,
            runtimes: Vec::new(),
            missing: vec![],
        })
    }
    fn sync_scheduled(
        &self,
        project_id: &str,
    ) -> Result<sched_models::ModelSyncSummary, WeftonError> {
        self.scheduled.lock().unwrap().push(project_id.to_owned());
        self.sync(&sched_models::SyncRequest {
            project_id: String::new(),
            actor: "system:maintenance".into(),
            apply: true,
            dry_run: false,
            now: UNIX_EPOCH,
            mark_reminded: false,
            verbose: false,
            automatic_trigger: None,
            per_runtime_discovery: false,
        })
    }
    fn model_policy(&self, _: Option<&str>) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
}

fn limits_no_auto_update() -> Project {
    let days = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    Project(Ok(JsonValue::Object(BTreeMap::from([
        (
            "retention".into(),
            JsonValue::Object(BTreeMap::from([
                ("run_log_days".into(), days(14)),
                ("temp_days".into(), days(7)),
                ("reports_days".into(), days(90)),
                ("reports_max_mb".into(), days(200)),
                ("review_copies_retained_days".into(), days(14)),
                ("review_copies_retained_max_mb".into(), days(2048)),
            ])),
        ),
        (
            "runtimes".into(),
            JsonValue::Object(BTreeMap::from([(
                "auto_update".into(),
                JsonValue::Bool(false),
            )])),
        ),
    ]))))
}

fn pass_scheduled_installing(
    rig: &Rig,
    project: Project,
    installing: Arc<Installing>,
    models: Arc<RecordingModels>,
) -> MaintenancePassResult {
    use wefton_maintenance::ops_maintenance::run_scheduled_maintenance_pass;
    let owner = graph_support::owner();
    let coordinator = maintenance_coordinator(
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        Arc::new(rig.clone()),
        (owner.clone(), models, Arc::new(UnusedPort), owner.clone()),
        Arc::new(project),
        owner.clone(),
        owner,
        Arc::new(UnusedPort),
    )
    .with_runtime_updates(installing);
    run_scheduled_maintenance_pass(
        &coordinator,
        &MaintenancePassRequest {
            data_dir: "data".into(),
            project_id: "p".into(),
            actor: "system:maintenance".into(),
            apply_models: false,
            now: days(30),
        },
    )
    .unwrap()
}

fn installed_row() -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("runtime".into(), JsonValue::String("openai.codex".into())),
        ("installed".into(), JsonValue::Bool(true)),
    ]))
}

#[test]
fn scheduled_pass_installs_runtime_updates_and_resyncs_models() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let installing = Arc::new(Installing {
        calls: Mutex::new(Vec::new()),
        rows: vec![installed_row()],
    });
    let models = Arc::new(RecordingModels {
        scheduled: Mutex::new(Vec::new()),
    });
    let result = pass_scheduled_installing(&rig, limits(14), installing.clone(), models.clone());
    assert_eq!(
        *installing.calls.lock().unwrap(),
        vec![(Some("p".to_owned()), false)]
    );
    assert_eq!(result.installed, vec![installed_row()]);
    // The scheduled models stage already synced once; the install
    // resyncs again because something installed.
    assert_eq!(
        *models.scheduled.lock().unwrap(),
        vec!["p".to_owned(), "p".to_owned()]
    );
}

#[test]
fn scheduled_pass_skips_installs_when_auto_update_is_off() {
    let rig = Rig::fixture();
    seed(&rig, "runs/a.log", 'd');
    let installing = Arc::new(Installing {
        calls: Mutex::new(Vec::new()),
        rows: vec![installed_row()],
    });
    let models = Arc::new(RecordingModels {
        scheduled: Mutex::new(Vec::new()),
    });
    let result = pass_scheduled_installing(
        &rig,
        limits_no_auto_update(),
        installing.clone(),
        models.clone(),
    );
    assert!(installing.calls.lock().unwrap().is_empty());
    assert!(result.installed.is_empty());
    // Only the scheduled models stage ran; no install resync.
    assert_eq!(*models.scheduled.lock().unwrap(), vec!["p".to_owned()]);
}

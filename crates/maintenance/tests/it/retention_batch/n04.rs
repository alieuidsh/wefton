//! ACCEPTANCE:
use super::*;
use wefton_maintenance::ops_retention_host::{
    HostRetentionRequest, HostStepOutcome, PruneTarget, prune_host_resources,
};

struct Engine;

impl wefton_execution_ports::isolation_backend::IsolationBackend for Engine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(fixture_error())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(fixture_error())
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        panic!("engine spawn is not used by the data pass")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(fixture_error())
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(fixture_error())
    }
}

fn fixed_now() -> std::time::SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(15 * 86_400))
        .expect("fixture time")
}

fn data_request_with_policy(dry_run: bool, policy: JsonValue) -> HostRetentionRequest {
    HostRetentionRequest {
        data_dir: PathBuf::from("data"),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy,
            created_at: UNIX_EPOCH,
        },
        actor: "system:maintenance".into(),
        dry_run,
        include: vec![PruneTarget::Data],
        host_root: None,
        lock_held: false,
        now: fixed_now(),
    }
}

fn data_request(dry_run: bool) -> HostRetentionRequest {
    data_request_with_policy(dry_run, super::r15::resolved_policy())
}

fn seed_temp(rig: &Rig, name: &str, agent: &str, state: &str) {
    let mut memory = rig.0.lock().unwrap();
    memory.retention_owned = true;
    memory.directories.insert(PathBuf::from("data/temp"));
    memory.files.insert(
        PathBuf::from(format!("data/temp/{name}")),
        b"scratch".to_vec(),
    );
    let sidecar = format!(r#"{{"projectId":"p","agentId":"{agent}","state":"{state}"}}"#);
    let stem = Path::new(name).file_stem().expect("seed name has a stem");
    memory.files.insert(
        PathBuf::from("data/temp").join(format!("{}.json", stem.to_string_lossy())),
        sidecar.into_bytes(),
    );
}

fn seed_busy_agent(rig: &Rig, agent: &str) {
    rig.0.lock().unwrap().records.insert(
        "agents".into(),
        vec![StoredRecord {
            id: agent.into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), string("p")),
                ("status".into(), string("IDLE")),
            ]),
        }],
    );
    rig.0
        .lock()
        .unwrap()
        .records
        .insert("runs".into(), vec![super::r19::running_run(agent)]);
}

fn run_data_with_policy(
    rig: &Rig,
    dry_run: bool,
    policy: JsonValue,
) -> wefton_maintenance::ops_retention_data::DataRetentionResult {
    let request = data_request_with_policy(dry_run, policy);
    let result =
        prune_host_resources(rig, rig, &Engine, rig, &request).expect("due data retention runs");
    assert!(result.dry_run == dry_run, "dry_run echoes the request");
    let Some(HostStepOutcome::Data(data)) = result.counts.get("data") else {
        panic!("data step outcome is present");
    };
    assert!(data.dry_run == dry_run, "data step echoes dry_run");
    data.clone()
}

fn run_data(
    rig: &Rig,
    dry_run: bool,
) -> wefton_maintenance::ops_retention_data::DataRetentionResult {
    let request = data_request(dry_run);
    let result =
        prune_host_resources(rig, rig, &Engine, rig, &request).expect("due data retention runs");
    assert!(result.dry_run == dry_run, "dry_run echoes the request");
    let Some(HostStepOutcome::Data(data)) = result.counts.get("data") else {
        panic!("data step outcome is present");
    };
    assert!(data.dry_run == dry_run, "data step echoes dry_run");
    data.clone()
}

const EXPIRED_AGENT: &str = "agent_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BUSY_AGENT: &str = "agent_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn n04_due_data_prunes_expired_temp() {
    let rig = Rig::fixture();
    seed_temp(
        &rig,
        "tmp_11111111111111111111111111111111.tmp",
        EXPIRED_AGENT,
        "done",
    );
    let data = run_data(&rig, false);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(data.counts["pruned"].records, 1, "one expired file pruned");
    assert_eq!(
        data.counts["kept"].records, 1,
        "its sidecar is not a candidate"
    );
    let memory = rig.0.lock().unwrap();
    assert!(
        !memory.files.contains_key(&PathBuf::from(
            "data/temp/tmp_11111111111111111111111111111111.tmp"
        )),
        "expired file is gone"
    );
}

#[test]
fn n04_due_data_keeps_busy_and_running() {
    let rig = Rig::fixture();
    seed_busy_agent(&rig, BUSY_AGENT);
    seed_temp(
        &rig,
        "tmp_22222222222222222222222222222222.tmp",
        BUSY_AGENT,
        "done",
    );
    seed_temp(
        &rig,
        "tmp_44444444444444444444444444444444.tmp",
        EXPIRED_AGENT,
        "running",
    );
    let data = run_data(&rig, false);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(data.counts["pruned"].records, 0, "nothing pruned");
    assert_eq!(
        data.counts["kept"].records, 4,
        "busy and running files kept"
    );
    let memory = rig.0.lock().unwrap();
    assert!(
        memory.files.contains_key(&PathBuf::from(
            "data/temp/tmp_22222222222222222222222222222222.tmp"
        )),
        "busy agent file is intact"
    );
    assert!(
        memory.files.contains_key(&PathBuf::from(
            "data/temp/tmp_44444444444444444444444444444444.tmp"
        )),
        "running file is intact"
    );
}

#[test]
fn n04_due_data_defaults_resolve_without_stored_limits() {
    let rig = Rig::fixture();
    seed_temp(
        &rig,
        "tmp_11111111111111111111111111111111.tmp",
        EXPIRED_AGENT,
        "done",
    );
    let data = run_data_with_policy(&rig, false, JsonValue::Null);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(
        data.counts["pruned"].records, 1,
        "defaults prune expired files"
    );
    assert!(
        !rig.0.lock().unwrap().files.contains_key(&PathBuf::from(
            "data/temp/tmp_11111111111111111111111111111111.tmp"
        )),
        "expired file is gone"
    );
}

#[test]
fn n04_due_data_dry_run_removes_nothing() {
    let rig = Rig::fixture();
    seed_temp(
        &rig,
        "tmp_11111111111111111111111111111111.tmp",
        EXPIRED_AGENT,
        "done",
    );
    let data = run_data(&rig, true);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(data.counts["pruned"].records, 1, "one file would be pruned");
    assert!(
        rig.0.lock().unwrap().files.contains_key(&PathBuf::from(
            "data/temp/tmp_11111111111111111111111111111111.tmp"
        )),
        "dry run removes nothing"
    );
}

const UNKNOWN_AGENT: &str = "agent_cccccccccccccccccccccccccccccccc";

fn seed_retained(rig: &Rig, relative: &str) {
    let path = PathBuf::from("data").join(relative);
    let mut memory = rig.0.lock().unwrap();
    memory.retention_owned = true;
    for parent in path.ancestors().skip(1) {
        memory.directories.insert(parent.to_path_buf());
    }
    memory.files.insert(path, vec![b'x'; 50]);
}

#[test]
fn n04_scheduled_keeps_unknown_owner() {
    let rig = Rig::fixture();
    seed_temp(
        &rig,
        "tmp_33333333333333333333333333333333.tmp",
        UNKNOWN_AGENT,
        "done",
    );
    let data = run_data(&rig, false);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(
        data.counts["pruned"].records, 0,
        "no scheduled ownership evidence, nothing pruned"
    );
    assert!(
        rig.0.lock().unwrap().files.contains_key(&PathBuf::from(
            "data/temp/tmp_33333333333333333333333333333333.tmp"
        )),
        "unknown-owner file is kept"
    );
}

#[test]
fn n04_scheduled_keeps_protected_filename() {
    let rig = Rig::fixture();
    seed_temp(&rig, "credential-nightly.tmp", &id('d'), "done");
    let data = run_data(&rig, false);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(
        data.counts["pruned"].records, 0,
        "protected filenames are never pruned"
    );
    assert!(
        rig.0
            .lock()
            .unwrap()
            .files
            .contains_key(&PathBuf::from("data/temp/credential-nightly.tmp")),
        "protected file is kept"
    );
}

#[test]
fn n04_scheduled_skips_review_copies_retained() {
    let rig = Rig::fixture();
    seed_retained(&rig, "review-copies-retained/c1/f.bin");
    let data = run_data(&rig, false);
    assert!(data.skipped.is_none(), "data pass is not skipped");
    assert_eq!(
        data.counts["review_copies_retained.pruned"].records, 0,
        "the retained-copies tree is out of scope for the host pass"
    );
    assert!(
        rig.0
            .lock()
            .unwrap()
            .files
            .contains_key(&PathBuf::from("data/review-copies-retained/c1/f.bin")),
        "retained copy is kept"
    );
}

#[test]
fn n04_host_data_lock_held_skips() {
    use wefton_maintenance::ops_retention_data::RetentionSkip;
    let rig = Rig::fixture();
    rig.0.lock().unwrap().maintenance_held = true;
    seed_temp(
        &rig,
        "tmp_11111111111111111111111111111111.tmp",
        EXPIRED_AGENT,
        "done",
    );
    let data = run_data(&rig, false);
    assert_eq!(data.skipped, Some(RetentionSkip::MaintenanceRunning));
    assert!(
        rig.0.lock().unwrap().files.contains_key(&PathBuf::from(
            "data/temp/tmp_11111111111111111111111111111111.tmp"
        )),
        "a skipped pass removes nothing"
    );
}

//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::f_f_maintenance_30_refusals::f_f_maintenance_30_support as support;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const N04_PROJECT: &str = "project_0123456789abcdef0123456789abcdf1";

const OWNER: &str = "agent_dddddddddddddddddddddddddddddddd";
const BUSY: &str = "agent_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const UNKNOWN: &str = "agent_cccccccccccccccccccccccccccccccc";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn n04_project_record(now: SystemTime) -> wefton_feature_ports::projects::ProjectRecord {
    wefton_feature_ports::projects::ProjectRecord {
        id: N04_PROJECT.into(),
        name: "n04".into(),
        repo: None,
        policy: JsonValue::Null,
        created_at: now,
    }
}

fn seed_project(state: &dyn StatePorts, project: &str) {
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: BTreeMap::from([
                    ("name".into(), text(project)),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                ]),
            },
        )
        .expect("N04 seed project row");
}

fn seed_agent(state: &dyn StatePorts, project: &str, id: &str, status: &str) {
    state
        .project_store(project)
        .expect("N04 project store")
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(project)),
                    ("status".into(), text(status)),
                    ("name".into(), text(id)),
                    ("createdAt".into(), text("2026-01-02T00:00:00.000Z")),
                ]),
            },
        )
        .expect("N04 seed agent row");
}

fn seed_due_claim(fx: &support::Fixture, host_root: &std::path::Path, now: SystemTime) {
    let old = now - Duration::from_secs(7 * 3_600);
    let elapsed = old
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("N04 old time after epoch");
    let number = JsonNumber::Unsigned;
    fx.state
        .store()
        .insert(
            wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_COLLECTION,
            &InsertRecord {
                id: support::host_claim_id_for(host_root),
                fields: BTreeMap::from([
                    ("token".into(), text("")),
                    ("pid".into(), JsonValue::Number(number(0))),
                    ("process_started_at_ms".into(), JsonValue::Null),
                    ("claimed_at_secs".into(), JsonValue::Null),
                    ("claimed_at_nanos".into(), JsonValue::Null),
                    (
                        "last_pass_secs".into(),
                        JsonValue::Number(number(elapsed.as_secs())),
                    ),
                    (
                        "last_pass_nanos".into(),
                        JsonValue::Number(number(u64::from(elapsed.subsec_nanos()))),
                    ),
                ]),
            },
        )
        .expect("N04 seed due baseline");
}

fn seed_temp(fx: &support::Fixture, name: &str, agent: &str, state: &str, modified: SystemTime) {
    let dir = fx.root.join("temp");
    std::fs::create_dir_all(&dir).expect("N04 temp dir");
    let path = dir.join(name);
    std::fs::write(&path, b"scratch").expect("N04 seed temp file");
    let stem = std::path::Path::new(name)
        .file_stem()
        .expect("N04 seed name has a stem");
    std::fs::write(
        dir.join(format!("{}.json", stem.to_string_lossy())),
        format!(r#"{{"projectId":"{N04_PROJECT}","agentId":"{agent}","state":"{state}"}}"#),
    )
    .expect("N04 seed sidecar");
    let file = std::fs::File::options()
        .write(true)
        .open(&path)
        .expect("N04 open temp file");
    file.set_modified(modified).expect("N04 backdate temp file");
}

fn due_run(
    fx: &support::Fixture,
    host_root: &std::path::Path,
    now: SystemTime,
) -> (
    wefton_maintenance::ops_schedule::RetentionStart,
    Vec<String>,
) {
    let state: Arc<dyn StatePorts> = fx.state.clone();
    let process = fx.process.clone();
    let engine = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
    let agents = HeldAgents::default();
    let lease = wefton::store_lease::open_store_lease_service(&fx.root);
    let probe = wefton::store_lease::native_owner_probe();
    let request = wefton_maintenance::ops_schedule::RetentionStartRequest {
        data_dir: fx.root.clone(),
        project: n04_project_record(now),
        host_root: host_root.to_path_buf(),
        engine: None,
        now,
    };
    let mut warn = |_: &str| panic!("N04 unexpected warn call");
    let outcome = wefton_maintenance::ops_schedule::start_host_retention_if_due(
        state.as_ref(),
        process.as_ref(),
        &engine,
        &agents,
        &lease,
        probe.as_ref(),
        &request,
        &mut warn,
    )
    .expect("N04 due entry runs");
    let seen = agents.seen.lock().expect("N04 lock log").clone();
    (outcome, seen)
}

fn temp_present(fx: &support::Fixture, name: &str) -> bool {
    fx.root.join("temp").join(name).exists()
}

#[test]
fn n04_due_worker_prunes_owned_and_keeps_rest() {
    let fx = support::setup("n04_due_worker_prunes_owned_and_keeps_rest");
    std::fs::create_dir_all(fx.root.join("projects").join(N04_PROJECT).join("locks"))
        .expect("N04 project locks dir");
    seed_project(fx.state.as_ref(), N04_PROJECT);
    seed_agent(fx.state.as_ref(), N04_PROJECT, OWNER, "IDLE");
    seed_agent(fx.state.as_ref(), N04_PROJECT, BUSY, "IDLE");
    fx.state
        .project_store(N04_PROJECT)
        .unwrap()
        .insert(
            "runs",
            &InsertRecord {
                id: "n04-active".into(),
                fields: [
                    ("projectId".into(), text(N04_PROJECT)),
                    ("agentId".into(), text(BUSY)),
                    ("status".into(), text("running")),
                ]
                .into(),
            },
        )
        .unwrap();
    let now = SystemTime::now();
    let old = now - Duration::from_secs(8 * 86_400);
    seed_temp(
        &fx,
        "tmp_11111111111111111111111111111111.tmp",
        OWNER,
        "done",
        old,
    );
    seed_temp(
        &fx,
        "tmp_22222222222222222222222222222222.tmp",
        BUSY,
        "done",
        old,
    );
    seed_temp(
        &fx,
        "tmp_44444444444444444444444444444444.tmp",
        OWNER,
        "running",
        old,
    );
    seed_temp(&fx, "credential-nightly.tmp", OWNER, "done", old);
    seed_temp(
        &fx,
        "tmp_33333333333333333333333333333333.tmp",
        UNKNOWN,
        "done",
        old,
    );
    let host_root = fx.root.join("host");
    seed_due_claim(&fx, &host_root, now);
    let (outcome, seen) = due_run(&fx, &host_root, now);
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::Started,
        "N04 due worker starts"
    );
    assert!(
        seen.iter().any(|id| id == OWNER),
        "the owned file went through the agent-lock path: {seen:?}"
    );
    assert!(
        !temp_present(&fx, "tmp_11111111111111111111111111111111.tmp"),
        "expired owned file is gone"
    );
    assert!(
        temp_present(&fx, "tmp_22222222222222222222222222222222.tmp"),
        "busy agent file is intact"
    );
    assert!(
        temp_present(&fx, "tmp_44444444444444444444444444444444.tmp"),
        "running file is intact"
    );
    assert!(
        temp_present(&fx, "credential-nightly.tmp"),
        "protected filename is intact"
    );
    assert!(
        temp_present(&fx, "tmp_33333333333333333333333333333333.tmp"),
        "unknown-owner file is intact"
    );
    assert!(
        temp_present(&fx, "tmp_11111111111111111111111111111111.json"),
        "the pruned file's sidecar is preserved"
    );
    assert_eq!(support::host_pass_count(&fx), 1, "one pass recorded");
}

#[derive(Default)]
struct HeldAgents {
    seen: std::sync::Mutex<Vec<String>>,
}

struct HeldHandle;

impl wefton_feature_ports::agents::AgentLockHandle for HeldHandle {
    fn path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from("n04-held")
    }
    fn token(&self) -> String {
        "n04-held".into()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
}

fn unsupported(name: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: format!("N04 fake has no {name}"),
        details: Default::default(),
    }
}

impl wefton_feature_ports::agents::AgentService for HeldAgents {
    fn roster(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("roster"))
    }
    fn current_leader(
        &self,
        _: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Err(unsupported("current_leader"))
    }
    fn admitted_work(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("admitted_work"))
    }
    fn bindings(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("bindings"))
    }
    fn capabilities(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("capabilities"))
    }
    fn wait_agent_lock(
        &self,
        request: &wefton_feature_ports::agents::AgentLockRequest,
        _: Duration,
    ) -> Result<
        Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.seen
            .lock()
            .expect("N04 lock log")
            .push(request.agent_id.clone());
        Ok(Box::new(HeldHandle))
    }
    fn get_agent(
        &self,
        _: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("get_agent"))
    }
    fn resolve_agent_id(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(unsupported("resolve_agent_id"))
    }
    fn list_agent_rows(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Vec::new())
    }
    fn spawn_agent(
        &self,
        _: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("spawn_agent"))
    }
    fn spawn_agent_for_request(
        &self,
        _: &wefton_feature_ports::agents::SpawnRequest,
        _: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("spawn_agent_for_request"))
    }
    fn retire_agent(
        &self,
        _: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("retire_agent"))
    }
    fn get_agent_refs(
        &self,
        _: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("get_agent_refs"))
    }
    fn inspect_agent(
        &self,
        _: &str,
        _: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("inspect_agent"))
    }
    fn leader_status(
        &self,
        _: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("leader_status"))
    }
    fn transfer_leadership(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("transfer_leadership"))
    }
    fn insights_for(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &[String],
        _: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("insights_for"))
    }
    fn say_agent(
        &self,
        _: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("say_agent"))
    }
    fn ask_agent(
        &self,
        _: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("ask_agent"))
    }
    fn begin_ask(
        &self,
        _: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("begin_ask"))
    }
    fn wait_run(
        &self,
        _: &str,
        _: Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("wait_run"))
    }
    fn agent_runs(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unsupported("agent_runs"))
    }
    fn request_status(
        &self,
        _: &str,
        _: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("request_status"))
    }
    fn runner_status(
        &self,
        _: &str,
        _: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unsupported("runner_status"))
    }
    fn active_worktree_count(
        &self,
        _: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        Err(unsupported("active_worktree_count"))
    }
}
#[test]
fn n04_due_worker_skip_records_no_pass() {
    let fx = support::setup("n04_due_worker_skip_records_no_pass");
    seed_project(fx.state.as_ref(), N04_PROJECT);
    seed_agent(fx.state.as_ref(), N04_PROJECT, OWNER, "IDLE");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(8 * 86_400);
    seed_temp(
        &fx,
        "tmp_11111111111111111111111111111111.tmp",
        OWNER,
        "done",
        old,
    );
    let host_root = fx.root.join("host");
    seed_due_claim(&fx, &host_root, now);
    let guard = fx
        .state
        .store()
        .acquire_file_lock(
            &fx.root.join("maintenance.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .expect("N04 hold maintenance lock");
    let (outcome, _) = due_run(&fx, &host_root, now);
    let retry_at = now
        .checked_sub(Duration::from_secs(7 * 3_600))
        .and_then(|last| last.checked_add(Duration::from_secs(6 * 3_600)));
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::Deferred {
            reason: "maintenance_running".into(),
            retry_at,
        },
        "N04 a lock-deferred data step defers the run instead of recording success or failure"
    );
    assert_eq!(support::host_pass_count(&fx), 0, "no pass recorded");
    assert!(
        temp_present(&fx, "tmp_11111111111111111111111111111111.tmp"),
        "a skipped pass removes nothing"
    );
    drop(guard);
}

#[test]
fn n04_due_worker_capped_fails_and_records() {
    // More project rows than the host scan bound is a real failure on the
    // real store too: the run fails closed with its reason, records exactly
    // one host_failure audit event carrying that reason, and records no pass.
    let fx = support::setup("n04_due_worker_capped_fails_and_records");
    seed_project(fx.state.as_ref(), N04_PROJECT);
    seed_agent(fx.state.as_ref(), N04_PROJECT, OWNER, "IDLE");
    for index in 0..=wefton_maintenance::ops_schedule::HOST_RETENTION_MAX_PROJECTS {
        fx.state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: format!("project-capped-{index:04}"),
                    fields: BTreeMap::from([("name".into(), text(&format!("capped-{index:04}")))]),
                },
            )
            .expect("N04 seed project row");
    }
    let now = SystemTime::now();
    let host_root = fx.root.join("host");
    seed_due_claim(&fx, &host_root, now);
    let (outcome, _) = due_run(&fx, &host_root, now);
    assert_eq!(
        outcome,
        wefton_maintenance::ops_schedule::RetentionStart::StartupFailed {
            reason: "host_retention_projects_capped".into(),
        },
        "N04 a capped scan fails closed instead of recording success"
    );
    assert_eq!(
        support::host_failure_count(&fx),
        1,
        "N04 a real failure is recorded exactly once"
    );
    assert_eq!(
        support::host_failure_reasons(&fx),
        vec!["host_retention_projects_capped".to_string()],
        "N04 the recorded failure carries its reason"
    );
    assert_eq!(support::host_pass_count(&fx), 0, "N04 no pass recorded");
}

#[test]
fn n04_listed_projects_always_resolve_a_store() {
    let fx = support::setup("n04_listed_projects_resolve_store");
    seed_project(fx.state.as_ref(), N04_PROJECT);
    let rows = match fx.state.store().list_bounded("projects", &|_| true, 64, 64) {
        Ok(wefton_state_ports::store::Bounded::Complete(rows)) => rows,
        Ok(wefton_state_ports::store::Bounded::Exceeded { .. }) => {
            panic!("N04 project listing fits the bound")
        }
        Err(error) => panic!("N04 project listing works: {error:?}"),
    };
    assert!(
        rows.iter().any(|row| row.id == N04_PROJECT),
        "the seeded project row is listed"
    );
    for row in &rows {
        fx.state
            .project_store(&row.id)
            .expect("N04 every listed project resolves a store");
    }
    assert!(
        fx.state
            .project_store("project_ffffffffffffffffffffffffffffffff")
            .is_err(),
        "an id with no projects row has no store"
    );
}

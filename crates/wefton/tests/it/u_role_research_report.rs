#[path = "../../../messages/tests/it/u_role_auto_review.rs"]
mod auto_fixture;
#[path = "../../../sessions/tests/it/u_role_dispatch_host.rs"]
pub mod host_fixture;
use crate::harness::review_loop::*;
use std::sync::Arc;
use wefton_foundation::core_error::ErrorCode;
use wefton_sessions::session_command::research_report::save_research_report;

fn temp_root() -> Root {
    Root(tempfile::tempdir().unwrap())
}

/// The audit cursor coalesces a task's partial revisions into one current
/// report view; its message notices are checked separately for each revision.
#[cfg(target_os = "linux")]
pub(crate) fn assert_partial_wait_continues(events: &[(String, String)], turn: u64) {
    let reports: Vec<_> = events
        .iter()
        .filter(|(kind, _)| kind == "task_reported")
        .map(|(_, text)| text)
        .collect();
    assert_eq!(
        reports.len(),
        1,
        "one current partial audit event: {events:?}"
    );
    assert_eq!(
        reports[0],
        &format!(
            "task t1 PARTIAL: wefton goes on with turn {turn} of at most 8; nothing to do / wefton 自動接續第 {turn} 回合，最多 8 回合；無需操作; full report / 完整報告：wefton task show t1 --project p1 --actor human:test"
        )
    );
}
#[test]
fn researcher_reply_saved_as_report() {
    let root = temp_root();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let reply = "A full reply\nwith sources: example.test\n";
    let path = save_research_report(&fs, root.path(), "researcher", "p1", "t1", reply)
        .unwrap()
        .unwrap();
    assert_eq!(path, root.path().join("reports/p1/t1.md"));
    assert_eq!(std::fs::read(&path).unwrap(), reply.as_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn researcher_second_reply_new_file() {
    let root = temp_root();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let first = save_research_report(&fs, root.path(), "researcher", "p1", "t1", "first")
        .unwrap()
        .unwrap();
    let second = save_research_report(&fs, root.path(), "researcher", "p1", "t1", "second")
        .unwrap()
        .unwrap();
    assert_eq!(second, root.path().join("reports/p1/t1.r2.md"));
    assert_eq!(std::fs::read(first).unwrap(), b"first");
    assert_eq!(std::fs::read(second).unwrap(), b"second");
}

#[test]
fn bad_task_id_refused() {
    let root = temp_root();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let error =
        save_research_report(&fs, root.path(), "researcher", "p1", "../x", "reply").unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(!root.path().join("reports").exists());
    assert!(!root.path().join("x.md").exists());
}

#[test]
fn non_researcher_reply_not_saved() {
    let root = temp_root();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    assert!(
        save_research_report(&fs, root.path(), "worker", "p1", "t1", "reply")
            .unwrap()
            .is_none()
    );
    assert!(!root.path().join("reports").exists());
}

#[test]
fn settled_researcher_turn_writes_native_report() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let audits = host_fixture::research_turns(fs, root.path().into(), "researcher", "t1", 1);
    assert!(
        !audits
            .iter()
            .any(|action| action == "research.report_failed")
    );
    assert_eq!(
        std::fs::read(root.path().join("reports/p1/t1.md")).unwrap(),
        b"DISPATCH t1: seat w1; tier T2; review full; reviewer any"
    );
}
#[test]
fn settled_bad_task_id_is_audited() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let audits = host_fixture::research_turns(fs, root.path().into(), "researcher", "../x", 1);
    assert!(
        audits
            .iter()
            .any(|action| action == "research.report_failed")
    );
    assert!(!root.path().join("reports").exists());
}

#[test]
fn settled_second_turn_creates_a_new_file() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let audits = host_fixture::research_turns(fs, root.path().into(), "researcher", "t1", 2);
    assert!(
        !audits
            .iter()
            .any(|action| action == "research.report_failed")
    );
    let first = std::fs::read(root.path().join("reports/p1/t1.md")).unwrap();
    let second = std::fs::read(root.path().join("reports/p1/t1.r2.md")).unwrap();
    assert_eq!(
        first,
        b"DISPATCH t1: seat w1; tier T2; review full; reviewer any"
    );
    assert_eq!(second, first);
}

#[test]
fn settled_worker_turn_does_not_write_report() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let audits = host_fixture::research_turns(fs, root.path().into(), "worker", "t1", 1);
    assert!(
        !audits
            .iter()
            .any(|action| action == "research.report_failed")
    );
    assert!(!root.path().join("reports").exists());
}

struct ProductionReviewState {
    inner: Arc<auto_fixture::fixture::FakeState>,
    fs: wefton_host_state::fs_boundary::HostFilesystemAdapter,
}

impl wefton_state_ports::store::StatePorts for ProductionReviewState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(
        &self,
        project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        self.inner.project_store(project_id)
    }
}

struct ProductionFakeModels;

#[rustfmt::skip]
impl wefton_feature_ports::models::ModelService for ProductionFakeModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, wefton_foundation::core_error::WeftonError> { Ok(Vec::new()) }
    fn spawn_model_policy(&self) -> Result<wefton_feature_ports::models::SpawnModelPolicy, wefton_foundation::core_error::WeftonError> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy { catalog: Vec::new(), assignments: std::collections::BTreeMap::new() })
    }
    fn provider_identity(&self, _p: &str) -> Result<wefton_feature_ports::models::CatalogEntry, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
    fn route(&self, _m: &str) -> Result<wefton_feature_ports::models::RoutePolicy, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
    fn sync(&self, _r: &wefton_feature_ports::models::SyncRequest) -> Result<wefton_feature_ports::models::ModelSyncSummary, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
    fn model_policy(&self, _p: Option<&str>) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
}

struct ProductionFakeGitRun;

#[rustfmt::skip]
impl wefton_execution_ports::process::GitRunPort for ProductionFakeGitRun {
    fn run_git(&self, _cwd: &std::path::Path, _args: &[String], _env: &wefton_contracts::child_env::ChildEnvironment, _input: Option<&[u8]>,
_repo: &wefton_foundation::git_repo::GitRepo) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
}

struct ProductionFakePlugins;

#[rustfmt::skip]
impl wefton_feature_ports::plugins::PluginService for ProductionFakePlugins {
    fn manifest_inventory(&self) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, wefton_foundation::core_error::WeftonError> {
        Ok(Vec::new())
    }
    fn approve(&self, _p: &str) -> Result<wefton_feature_ports::plugins::ManifestEntry, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
    fn probe(&self, _p: &str) -> Result<wefton_feature_ports::plugins::ProbeReport, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused".into(), details: Default::default() })
    }
}

fn git(worktree: &std::path::Path, args: &[&str]) {
    let status = wefton_testkit::git::command()
        .current_dir(worktree)
        .args(args)
        .status()
        .expect("git spawn");
    assert!(status.success(), "git {args:?} failed");
}

fn seed_production_review_agents(f: &auto_fixture::fixture::Fx, worktree: &std::path::Path) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    // Agents count by (runtime, modelId): each vendor row carries a
    // model that names its maker, so review diversity can tell the two
    // vendors apart.
    let row = |role: &str, vendor: &str| {
        let value = |v: &str| JsonValue::String(v.into());
        let model = if vendor == "beta" {
            "gpt-6.1-terra"
        } else {
            "claude-opus-5-5"
        };
        std::collections::BTreeMap::from([
            ("projectId".into(), value(auto_fixture::fixture::PROJECT)),
            ("role".into(), value(role)),
            ("status".into(), value("IDLE")),
            ("vendor".into(), value(vendor)),
            ("modelId".into(), value(model)),
            ("runtimePluginId".into(), value(&format!("{vendor}.cli"))),
        ])
    };
    let mut worker = row("researcher", "alpha");
    let mut dispatcher = row("dispatcher", "alpha");
    for fields in [&mut worker, &mut dispatcher] {
        fields.insert(
            "worktree".into(),
            JsonValue::String(worktree.to_str().unwrap().into()),
        );
    }
    for (id, fields) in [
        ("d1", dispatcher),
        ("researcher-1", worker),
        ("r1", row("reviewer", "alpha")),
        ("r2", row("reviewer", "beta")),
    ] {
        f.state
            .store()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
}

#[test]
fn researcher_task_report_triggers_review() {
    use wefton_feature_ports::messages::{DispatchAction, MessageService};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StatePorts;
    let root = temp_root();
    let (f, id, _graph, _handles, _review) = auto_fixture::setup_review("agent:lead-1");
    let worktree = root.path().join("work");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("task.txt"), "work").expect("fixture file");
    git(&worktree, &["init", "-b", "main"]);
    git(&worktree, &["add", "-A"]);
    git(
        &worktree,
        &[
            "-c",
            "user.email=r@example.invalid",
            "-c",
            "user.name=r",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "work",
        ],
    );
    seed_production_review_agents(&f, &worktree);
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(ProductionReviewState {
        inner: f.state.clone(),
        fs: wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    });
    let coordinator = Arc::new(wefton_review::review_assign::review_coordinator(
        state.clone(),
        f.agents.clone(),
        auto_fixture::messages_facade(&f),
        Arc::new(
            wefton_review::review_copy::archive_copy::review_copies_with_git(
                state.clone(),
                auto_fixture::fixture::PROJECT.to_string(),
                f.clock.clone(),
                Arc::new(wefton_process::worktree_git::GitRunAdapter),
            ),
        ),
        Arc::new(ProductionFakeModels),
        Arc::new(ProductionFakePlugins),
        f.clock.clone(),
        Arc::new(ProductionFakeGitRun),
        std::sync::Arc::new(wefton_testkit::sign_in::NobodySignedOut),
    ));
    let (_graph, handles) = auto_fixture::rebuild_with(&f, coordinator);
    handles
        .dispatch_action(
            &id,
            "agent:d1",
            &DispatchAction::Assign {
                seat: "researcher-1".into(),
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
            },
        )
        .unwrap();
    let line = format!("TASK_REPORT {id}: COMPLETE; findings");
    let reply = format!("Findings and sources\n{line}\n");
    let path = save_research_report(
        state.filesystem(),
        root.path(),
        "researcher",
        "proj-demo",
        &id,
        &reply,
    )
    .unwrap()
    .unwrap();
    assert!(
        wefton_sessions::session_command::research_report::report_saved_reply(
            &handles,
            &id,
            "researcher-1",
            &path,
            &crate::said_final(&reply)
        )
        .unwrap()
    );
    assert_eq!(
        auto_fixture::fixture::stored_field(&f, &id, "state"),
        JsonValue::String("REPORTED".into())
    );
    assert_eq!(
        auto_fixture::fixture::stored_field(&f, &id, "summary"),
        JsonValue::String("COMPLETE; findings".into())
    );
    let artifacts = auto_fixture::fixture::stored_field(&f, &id, "reportedArtifacts");
    assert_eq!(
        artifacts,
        JsonValue::Array(vec![JsonValue::Object(
            [(
                "path".into(),
                JsonValue::String(path.to_str().unwrap().into())
            )]
            .into()
        )])
    );

    assert_eq!(
        auto_fixture::fixture::stored_field(&f, &id, "reviewerAgentId"),
        JsonValue::String("r2".into())
    );
    let JsonValue::String(request_id) =
        auto_fixture::fixture::stored_field(&f, &id, "reviewRequestMessageId")
    else {
        panic!("production review must record a review request message id");
    };
    let messages = f.state.store().list("messages", &|_| true).unwrap();
    let request = messages
        .iter()
        .find(|message| message.fields.get("to") == Some(&JsonValue::String("r2".into())))
        .expect("production review must send a review request message to r2");
    let body = format!("{:?}", request.fields);
    assert!(
        body.contains(&request_id),
        "review request carries its message id"
    );
    assert!(
        body.contains(
            "Research review: check that every cited source was opened (URL or file:line given and reachable/readable) and that each claim matches its source; list any claim without a source."
        ),
        "review request carries the full researcher focus"
    );
}
#[test]
fn researcher_blocker_reply_not_reported() {
    use wefton_feature_ports::messages::{DispatchAction, MessageService};
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let (f, id, _graph, handles, review) = auto_fixture::setup_review("agent:lead-1");
    handles
        .dispatch_action(
            &id,
            "agent:d1",
            &DispatchAction::Assign {
                seat: "researcher-1".into(),
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "any".into(),
                skills: Vec::new(),
            },
        )
        .unwrap();
    let reply = format!("BLOCKER: need access\nTASK_REPORT {id}: COMPLETE; wrong\n");
    let path = save_research_report(&fs, root.path(), "researcher", "proj-demo", &id, &reply)
        .unwrap()
        .unwrap();
    assert!(
        !wefton_sessions::session_command::research_report::report_saved_reply(
            &handles,
            &id,
            "researcher-1",
            &path,
            &crate::said_final(&reply)
        )
        .unwrap()
    );
    for nonfinal in [
        format!("**Blocker:** need access\nTASK_REPORT {id}: COMPLETE; wrong"),
        format!("```\nTASK_REPORT {id}: COMPLETE; example"),
        format!("TASK_REPORT {id}: COMPLETE; not final\nmore text"),
        "TASK_REPORT another-task: COMPLETE; wrong task".into(),
    ] {
        assert!(
            !wefton_sessions::session_command::research_report::report_saved_reply(
                &handles,
                &id,
                "researcher-1",
                &path,
                &crate::said_final(&nonfinal)
            )
            .unwrap()
        );
    }
    assert_eq!(
        auto_fixture::fixture::stored_field(&f, &id, "state"),
        JsonValue::String("ASSIGNED".into())
    );
    assert!(review.calls.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(path).unwrap(), reply);
}

pub(super) struct ProductionSinkReview;
impl wefton_feature_ports::review::ReviewService for ProductionSinkReview {
    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewAssignment,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("research report path never assigns review")
    }
    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::review::EvidenceRef>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("research report path never reads review evidence")
    }
    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<
        wefton_feature_ports::review::ReviewPacket,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("research report path never reads review packets")
    }
    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, wefton_foundation::core_error::WeftonError>
    {
        unreachable!("research report path never reads review verdicts")
    }
    fn assign_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _focus: Option<&str>,
        _override_diversity: bool,
        _audit_of: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        unreachable!("research report path never assigns review")
    }
    fn record_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _verdict: &str,
        _summary: Option<&str>,
        _request_message_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        unreachable!("research report path never records review")
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        unreachable!("research report path never runs task checks")
    }
}

pub(super) struct ProductionSinkTokens;
impl wefton_feature_ports::usage_reading::TokenSource for ProductionSinkTokens {
    fn snapshot(
        &self,
        project: &str,
    ) -> Result<
        wefton_contracts::usage_records::TokenSnapshot,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(wefton_contracts::usage_records::TokenSnapshot {
            project_id: project.into(),
            contributions: vec![],
            earliest_retained_cursor: None,
            current_cursor: None,
            coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Complete,
            reasons: vec![],
            observed_at_utc: std::time::UNIX_EPOCH,
        })
    }
}

pub fn production_report_sink(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> std::sync::Arc<dyn wefton_feature_ports::messages::MessageService> {
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        std::sync::Arc::new(ProductionSinkReview),
        clock.clone(),
    );
    let sender = wefton_messages::msg_send::message_sender(
        state.clone(),
        agents.clone(),
        tasks.clone(),
        clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(
        state.clone(),
        agents.clone(),
        std::sync::Arc::new(ProductionSinkTokens),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        state.clone(),
        agents.clone(),
        query.clone(),
        clock.clone(),
    );
    let journal =
        wefton_messages::tasks_messages::recovery_journal::recovery_journal(state.clone());
    let failures =
        wefton_messages::msg_failures::message_failures_store(state.clone(), clock.clone());
    let settlement = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
        state, journal, failures,
    );
    std::sync::Arc::new(wefton_messages::message_service::message_service_facade(
        sender, query, tasks, waiter, settlement, agents,
    ))
}

#[cfg(target_os = "linux")]
#[test]
fn d34_worker_partial_reply_records_report_revision() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "No checks ran.\nTASK_REPORT t1: PARTIAL no toolchain\n  CHECK cargo: exit 127";
    let outcome = host_fixture::research_production_report_turns(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[reply.into()],
        production_report_sink,
    );
    let task = &outcome.tasks[0];
    assert_eq!(
        task.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    assert_eq!(
        task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert!(matches!(
        task.get("partialReport"),
        Some(JsonValue::Object(_))
    ));
    assert_eq!(outcome.settled_replies, [reply]);
    assert!(task.get("reportDeliveries").is_none());
    let [JsonValue::Object(notice)] = &outcome.partial_notices[..] else {
        panic!("expected one message in the leader's inbox");
    };
    let Some(JsonValue::Object(body)) = notice.get("body") else {
        panic!("partial report notice has no body");
    };
    assert!(matches!(body.get("text"), Some(JsonValue::String(text))
        if text.contains("partial report") && text.contains("部分報告")
            && text.contains("wefton task show t1")));
}

// Worker hosts registering reports are Linux-only (the Windows worker files its report with
// `task report` and the native candidate guard); the parser tests run on both platforms.
#[cfg(target_os = "linux")]
#[test]
fn worker_blank_report_preserves_whitespace_when_binding_its_task() {
    use wefton_foundation::core_error::JsonValue;
    const TIP: &str = "54be7531fe51e21bbdd15d2bcb9a40d88044a8e1";
    for spaces in ["", " ", "   ", " \t "] {
        let root = temp_root();
        let fs =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
        let reply = format!(
            "Finished.\nTASK_REPORT{spaces}: COMPLETE all green tip={TIP}\n  CHECK cargo: exit 0"
        );
        let outcome = host_fixture::research_production_report_turns(
            fs,
            root.path().to_path_buf(),
            "worker",
            "t1",
            std::slice::from_ref(&reply),
            production_report_sink,
        );
        let task = &outcome.tasks[0];
        assert_eq!(
            task.get("state"),
            Some(&JsonValue::String("REPORTED".into())),
            "{spaces:?}"
        );
        let Some(JsonValue::String(summary)) = task.get("summary") else {
            panic!("missing report: {task:?}")
        };
        let padding = if spaces.is_empty() { " " } else { spaces };
        let expected = format!(
            "Finished.\nTASK_REPORT{padding}t1: COMPLETE all green tip={TIP}\n  CHECK cargo: exit 0"
        );
        assert_eq!(summary, &expected, "{spaces:?}");
        assert_eq!(outcome.settled_replies, [reply]);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn worker_complete_reply_registers_report_by_task_id_and_row_label() {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    const TIP: &str = "54be7531fe51e21bbdd15d2bcb9a40d88044a8e1";
    for (label, description) in [
        ("t1", "fix the help text"),
        (
            "LNX-D24-UNKNOWN-CMD-HELP",
            "LNX-D24-UNKNOWN-CMD-HELP: fix the help text",
        ),
    ] {
        let root = temp_root();
        let fs =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
        let reply = format!(
            "Finished.\nTASK_REPORT {label}: COMPLETE all green tip={TIP}\n  CHECK cargo: exit 0"
        );
        let outcome = host_fixture::research_production_report_turns_described(
            fs,
            root.path().to_path_buf(),
            "worker",
            "t1",
            description,
            &[reply],
            production_report_sink,
        );
        let task = &outcome.tasks[0];
        assert_eq!(
            task.get("state"),
            Some(&JsonValue::String("REPORTED".into())),
            "{label}"
        );
        assert_eq!(
            task.get("reportRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
        );
        assert_eq!(task.get("partialReport"), Some(&JsonValue::Null));
        assert!(
            outcome.audits.iter().any(|action| action == "task.report"),
            "{:?}",
            outcome.audits
        );
        assert!(
            !outcome
                .audits
                .iter()
                .any(|action| action == "research.report_failed")
        );
        let Some(JsonValue::String(summary)) = task.get("summary") else {
            panic!("report summary missing");
        };
        assert!(summary.contains("TASK_REPORT t1: COMPLETE"), "{summary}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn worker_unregistrable_replies_stay_assigned_and_leave_a_visible_reason() {
    use wefton_foundation::core_error::JsonValue;
    const TIP: &str = "54be7531fe51e21bbdd15d2bcb9a40d88044a8e1";
    for (reply, reason) in [
        (
            "x\nTASK_REPORT t1: COMPLETE all green".to_string(),
            "worker_complete_tip_missing",
        ),
        (
            format!("x\nTASK_REPORT other-row: COMPLETE tip={TIP}"),
            "worker_report_task_mismatch",
        ),
        (
            "QUESTION: Which file?\nNothing to commit\nTASK_REPORT t1: COMPLETE".to_string(),
            "worker_reply_blocker",
        ),
        (
            "I looked.\nBlocker - file missing\nTASK_REPORT t1: COMPLETE".to_string(),
            "worker_reply_blocker",
        ),
        (
            format!("BLOCKER: no key\nTASK_REPORT t1: COMPLETE tip={TIP}"),
            "worker_reply_blocker",
        ),
    ] {
        let root = temp_root();
        let fs =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
        let outcome = host_fixture::research_production_report_turns(
            fs,
            root.path().to_path_buf(),
            "worker",
            "t1",
            std::slice::from_ref(&reply),
            production_report_sink,
        );
        let task = &outcome.tasks[0];
        assert_eq!(
            task.get("state"),
            Some(&JsonValue::String("ASSIGNED".into())),
            "{reply}"
        );
        assert!(task.get("reportRevision").is_none(), "{reply}");
        assert!(!outcome.audits.iter().any(|action| action == "task.report"));
        let Some((_, JsonValue::Object(data))) = outcome
            .audit_data
            .iter()
            .find(|(action, _)| action == "worker.report_unregistered")
        else {
            panic!("no visible record for {reply}: {:?}", outcome.audits);
        };
        assert_eq!(data.get("reason"), Some(&JsonValue::String(reason.into())));
        let Some(JsonValue::String(en)) = data.get("message") else {
            panic!("English text missing");
        };
        let Some(JsonValue::String(zh)) = data.get("messageZh") else {
            panic!("zh-TW text missing");
        };
        assert!(en.contains("no report was registered"), "{en}");
        assert!(zh.contains("沒有登記報告"), "{zh}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn l43_expired_lease_partial_still_notifies_leader_of_record() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "No checks ran.\nTASK_REPORT t1: PARTIAL no toolchain\n  CHECK cargo: exit 127";
    let outcome = host_fixture::research_production_report_turns_with_leader(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[reply.into()],
        production_report_sink,
        host_fixture::PartialLeaderState {
            acquire: true,
            expire_before_first: true,
            reacquire_after_first: false,
        },
    );
    assert_eq!(outcome.settled_replies, [reply]);
    assert!(
        outcome
            .audits
            .iter()
            .any(|action| action == "task.report_partial"),
        "expired lease must still record the partial: {:?}",
        outcome.audits
    );
    let [JsonValue::Object(notice)] = &outcome.partial_notices[..] else {
        panic!(
            "expired lease must still send one notice to the leader of record: {:?}",
            outcome.partial_notices
        );
    };
    assert_eq!(notice.get("to"), Some(&JsonValue::String("lead".into())));
    let Some(JsonValue::Object(body)) = notice.get("body") else {
        panic!("partial report notice has no body");
    };
    assert!(matches!(body.get("text"), Some(JsonValue::String(text))
        if text.contains("partial report") && text.contains("部分報告")
            && text.contains("wefton task show t1")));
    assert_partial_wait_continues(&outcome.wait_first, 2);
    assert!(
        outcome
            .wait_first
            .iter()
            .any(|(kind, text)| kind == "message" && text.contains("partial report")),
        "wait --for any must surface the notice message: {:?}",
        outcome.wait_first
    );
    assert!(
        outcome.wait_second.is_empty(),
        "redelivery happens exactly once: {:?}",
        outcome.wait_second
    );
}

#[cfg(target_os = "linux")]
#[test]
fn worker_malformed_directive_attempts_are_audited_and_chat_is_not() {
    use wefton_foundation::core_error::JsonValue;
    const TIP: &str = "54be7531fe51e21bbdd15d2bcb9a40d88044a8e1";
    let attempts = [
        ("TASK_REPORT", "worker_report_malformed"),
        // A bare TASK_REPORT: says neither task nor status: malformed.
        ("TASK_REPORT:", "worker_report_malformed"),
        ("TASK_REPORT\t", "worker_report_malformed"),
        ("TASK_REPORT   ", "worker_report_malformed"),
        (
            "task_report t1: COMPLETE tip=TIP",
            "worker_report_malformed",
        ),
        (
            "Task_Report t1: COMPLETE tip=TIP",
            "worker_report_malformed",
        ),
        ("TASK_REPORT t1:", "worker_report_status_unsupported"),
        ("TASK_REPORT t1:   ", "worker_report_status_unsupported"),
        ("TASK_REPORT t1 COMPLETE tip=TIP", "worker_report_malformed"),
    ];
    let chats = [
        "I will send a TASK_REPORT when done",
        "see TASK_REPORT: format in the brief",
        "TASK_REPORTS are later",
    ];
    let run = |reply: String| {
        let root = temp_root();
        let fs =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
        host_fixture::research_production_report_turns(
            fs,
            root.path().to_path_buf(),
            "worker",
            "t1",
            std::slice::from_ref(&reply),
            production_report_sink,
        )
    };
    for (line, reason) in attempts {
        for reply in [
            format!("done\n{}", line.replace("TIP", TIP)),
            format!("{}\r\n", line.replace("TIP", TIP)),
        ] {
            let outcome = run(reply.clone());
            assert_eq!(
                outcome.tasks[0].get("state"),
                Some(&JsonValue::String("ASSIGNED".into())),
                "{reply:?}"
            );
            let Some((_, JsonValue::Object(data))) = outcome
                .audit_data
                .iter()
                .find(|(action, _)| action == "worker.report_unregistered")
            else {
                panic!("no visible record for {reply:?}: {:?}", outcome.audits);
            };
            assert_eq!(
                data.get("reason"),
                Some(&JsonValue::String(reason.into())),
                "{reply:?}"
            );
            assert!(
                matches!(data.get("message"), Some(JsonValue::String(en)) if en.contains("no report was registered"))
            );
            assert!(
                matches!(data.get("messageZh"), Some(JsonValue::String(zh)) if zh.contains("沒有登記報告"))
            );
        }
    }
    for chat in chats {
        let outcome = run(chat.to_string());
        assert!(
            !outcome
                .audits
                .iter()
                .any(|action| action == "worker.report_unregistered"),
            "{chat}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn l43_partial_during_expiry_redelivers_once_after_reacquire() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let first = "No checks ran.\nTASK_REPORT t1: PARTIAL no toolchain\n  CHECK cargo: exit 127";
    let second = "Still working.\nTASK_REPORT t1: PARTIAL still blocked\n  CHECK cargo: exit 127";
    let outcome = host_fixture::research_production_report_turns_with_leader(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[first.into(), second.into()],
        production_report_sink,
        host_fixture::PartialLeaderState {
            acquire: true,
            expire_before_first: true,
            reacquire_after_first: true,
        },
    );
    assert_eq!(outcome.settled_replies.len(), 2);
    for reply in [first, second] {
        assert!(outcome.settled_replies.contains(&reply.to_string()));
    }
    assert_eq!(
        outcome.partial_notices.len(),
        2,
        "the expiry-period notice survives re-acquire exactly once, with no duplicate: {:?}",
        outcome.partial_notices
    );
    for notice in &outcome.partial_notices {
        let JsonValue::Object(notice) = notice else {
            panic!("notice must be an object: {notice:?}");
        };
        assert_eq!(notice.get("to"), Some(&JsonValue::String("lead".into())));
    }
    assert_partial_wait_continues(&outcome.wait_first, 3);
    assert!(
        outcome.wait_second.is_empty(),
        "redelivery happens exactly once: {:?}",
        outcome.wait_second
    );
}

#[cfg(target_os = "linux")]
#[test]
fn l43_partial_without_leader_record_stays_visible_and_silent() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "No checks ran.\nTASK_REPORT t1: PARTIAL no toolchain\n  CHECK cargo: exit 127";
    let outcome = host_fixture::research_production_report_turns_with_leader(
        fs,
        root.path().to_path_buf(),
        "worker",
        "t1",
        &[reply.into()],
        production_report_sink,
        host_fixture::PartialLeaderState {
            acquire: false,
            expire_before_first: false,
            reacquire_after_first: false,
        },
    );
    assert_eq!(outcome.settled_replies, [reply]);
    assert!(
        outcome
            .audits
            .iter()
            .any(|action| action == "task.report_partial"),
        "the partial itself is the visible record when no leader exists: {:?}",
        outcome.audits
    );
    assert!(
        outcome.partial_notices.is_empty(),
        "no leader record means no notice to send: {:?}",
        outcome.partial_notices
    );
    assert!(matches!(
        outcome.tasks[0].get("partialReport"),
        Some(JsonValue::Object(_))
    ));
    assert!(
        outcome
            .wait_first
            .iter()
            .any(|(kind, text)| kind == "task_reported"
                && text.contains("t1")
                && text.contains("PARTIAL")),
        "the recorded partial stays visible in wait: {:?}",
        outcome.wait_first
    );
    assert!(
        !outcome
            .wait_first
            .iter()
            .any(|(kind, text)| kind == "message" && text.contains("partial report")),
        "no notice message exists without a leader record: {:?}",
        outcome.wait_first
    );
}

#[test]
fn researcher_partial_blocked_report_keeps_task_assigned() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let reply = format!("Findings so far\nTASK_REPORT {id}: PARTIAL BLOCKED; waiting for access\n");

    let outcome = host_fixture::research_production_report_turns(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        std::slice::from_ref(&reply),
        production_report_sink,
    );
    assert_eq!(outcome.tasks.len(), 1);
    assert!(
        !outcome
            .audits
            .iter()
            .any(|action| action == "research.report_failed"),
        "settlement must save and report, not audit a failure: {:?}",
        outcome.audits
    );
    let partial_task = &outcome.tasks[0];
    assert_eq!(
        partial_task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        partial_task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(partial_task.get("blocked"), Some(&JsonValue::Bool(true)));
    let Some(JsonValue::Object(partial)) = partial_task.get("partialReport") else {
        panic!("partial report must be stored for the task owner");
    };
    assert_eq!(
        partial.get("status"),
        Some(&JsonValue::String("PARTIAL BLOCKED".into()))
    );
    assert_eq!(
        partial.get("summary"),
        Some(&JsonValue::String(
            "PARTIAL BLOCKED; waiting for access".into()
        ))
    );
    assert_eq!(
        std::fs::read(root.path().join("reports/p1/t1.md")).unwrap(),
        reply.as_bytes()
    );
    assert_eq!(outcome.staged_replies, vec![reply.clone()]);
    assert_eq!(outcome.settled_replies, vec![reply.clone()]);
}

#[test]
fn researcher_complete_report_marks_reported_and_persists_settlement() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let done = format!("Findings complete\n`TASK_REPORT {id}: COMPLETE; all findings delivered`\n");

    let outcome = host_fixture::research_production_report_turns(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        std::slice::from_ref(&done),
        production_report_sink,
    );
    assert_eq!(outcome.tasks.len(), 1);
    assert!(
        !outcome
            .audits
            .iter()
            .any(|action| action == "research.report_failed"),
        "settlement must save and report, not audit a failure: {:?}",
        outcome.audits
    );
    let done_task = &outcome.tasks[0];
    assert_eq!(
        done_task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(
        done_task.get("summary"),
        Some(&JsonValue::String(
            "COMPLETE; all findings delivered".into()
        ))
    );
    assert_eq!(done_task.get("blocked"), Some(&JsonValue::Bool(false)));
    assert_eq!(done_task.get("partialReport"), Some(&JsonValue::Null));
    let first = root.path().join("reports/p1/t1.md");
    assert_eq!(
        done_task.get("reportedArtifacts"),
        Some(&JsonValue::Array(vec![JsonValue::Object(
            [(
                "path".into(),
                JsonValue::String(first.to_str().unwrap().into())
            )]
            .into()
        )]))
    );
    assert_eq!(std::fs::read(&first).unwrap(), done.as_bytes());
    assert_eq!(outcome.staged_replies, vec![done.clone()]);
    assert_eq!(outcome.settled_replies, vec![done.clone()]);
}

#[test]
fn researcher_partial_then_complete_sequence_reports() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let partial =
        format!("Findings so far\nTASK_REPORT {id}: PARTIAL BLOCKED; waiting for access\n");
    let blocked = format!("Still waiting\nTASK_REPORT {id}: BLOCKED; still waiting\n");
    let done = format!("Findings complete\nTASK_REPORT {id}: COMPLETE; all findings delivered\n");
    let late = format!("Extra findings\nTASK_REPORT {id}: COMPLETE; extra\n");

    let outcome = host_fixture::research_production_report_turns(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        &[partial.clone(), blocked.clone(), done.clone(), late.clone()],
        production_report_sink,
    );
    assert_eq!(outcome.tasks.len(), 4);
    let first_task = &outcome.tasks[0];
    assert_eq!(
        first_task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        first_task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(first_task.get("blocked"), Some(&JsonValue::Bool(true)));
    let Some(JsonValue::Object(first_partial)) = first_task.get("partialReport") else {
        panic!("partial report must be stored for the task owner");
    };
    assert_eq!(
        first_partial.get("status"),
        Some(&JsonValue::String("PARTIAL BLOCKED".into()))
    );
    assert_eq!(
        first_partial.get("summary"),
        Some(&JsonValue::String(
            "PARTIAL BLOCKED; waiting for access".into()
        ))
    );
    assert_eq!(
        std::fs::read(root.path().join("reports/p1/t1.md")).unwrap(),
        partial.as_bytes()
    );
    let second_task = &outcome.tasks[1];
    assert_eq!(
        second_task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        second_task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(second_task.get("blocked"), Some(&JsonValue::Bool(true)));
    let Some(JsonValue::Object(second_partial)) = second_task.get("partialReport") else {
        panic!("the second partial report must replace the first for the owner");
    };
    assert_eq!(
        second_partial.get("status"),
        Some(&JsonValue::String("PARTIAL BLOCKED".into()))
    );
    assert_eq!(
        second_partial.get("summary"),
        Some(&JsonValue::String("PARTIAL BLOCKED; still waiting".into()))
    );
    assert_eq!(
        std::fs::read(root.path().join("reports/p1/t1.r2.md")).unwrap(),
        blocked.as_bytes()
    );
    let third_task = &outcome.tasks[2];
    assert_eq!(
        third_task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(
        third_task.get("summary"),
        Some(&JsonValue::String(
            "COMPLETE; all findings delivered".into()
        ))
    );
    assert_eq!(third_task.get("blocked"), Some(&JsonValue::Bool(false)));
    assert_eq!(third_task.get("partialReport"), Some(&JsonValue::Null));
    let third_path = root.path().join("reports/p1/t1.r3.md");
    assert_eq!(
        third_task.get("reportedArtifacts"),
        Some(&JsonValue::Array(vec![JsonValue::Object(
            [(
                "path".into(),
                JsonValue::String(third_path.to_str().unwrap().into())
            )]
            .into()
        )]))
    );
    assert_eq!(std::fs::read(&third_path).unwrap(), done.as_bytes());
    assert_eq!(outcome.staged_replies.len(), 4);
    assert_eq!(outcome.settled_replies.len(), 4);
    for reply in [&partial, &blocked, &done, &late] {
        assert!(outcome.staged_replies.contains(reply));
        assert!(outcome.settled_replies.contains(reply));
    }
    let fourth_task = &outcome.tasks[3];
    assert_eq!(
        fourth_task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(
        fourth_task.get("summary"),
        Some(&JsonValue::String(
            "COMPLETE; all findings delivered".into()
        ))
    );
    let failures = outcome
        .audits
        .iter()
        .filter(|action| *action == "research.report_failed")
        .count();
    assert_eq!(
        failures, 1,
        "only the reply after REPORTED may audit a failure: {:?}",
        outcome.audits
    );
}

#[test]
fn researcher_production_settlement_failure_surfaces_and_task_unmoved() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let reply = format!("Findings complete\nTASK_REPORT {id}: COMPLETE; all findings delivered\n");

    let outcome = host_fixture::research_production_settlement_failure(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        &reply,
        production_report_sink,
        host_fixture::run_host_launch_support::RecoveryBinding::Production,
    );
    assert!(
        outcome.error.contains("settlement_write_refused"),
        "run_host must surface the production settlement error, got: {}",
        outcome.error
    );
    assert_eq!(
        outcome.task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        outcome.task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
}

#[test]
fn researcher_unknown_status_stays_assigned_with_owner_notice() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let reply = format!("Findings so far\nTASK_REPORT {id}: UNKNOWN; waiting for access\n");

    let outcome = host_fixture::research_production_report_turns(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        std::slice::from_ref(&reply),
        production_report_sink,
    );
    assert_eq!(outcome.tasks.len(), 1);
    assert!(
        !outcome
            .audits
            .iter()
            .any(|action| action == "research.report_failed"),
        "the unparsed status is parked as a notice, not audited as a failure: {:?}",
        outcome.audits
    );
    let task = &outcome.tasks[0];
    assert_eq!(
        task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(task.get("blocked"), Some(&JsonValue::Bool(true)));
    let Some(JsonValue::Object(partial)) = task.get("partialReport") else {
        panic!("the unparsed status must be stored as an owner notice");
    };
    assert_eq!(
        partial.get("status"),
        Some(&JsonValue::String("PARTIAL BLOCKED".into()))
    );
    let Some(JsonValue::String(summary)) = partial.get("summary") else {
        panic!("the owner notice must carry a summary");
    };
    assert_eq!(
        summary,
        "PARTIAL BLOCKED; unparsed researcher status 'UNKNOWN' from sender 'a1' for task 't1': UNKNOWN; waiting for access"
    );
    for token in ["a1", "t1", "UNKNOWN"] {
        assert!(
            summary.contains(token),
            "the owner notice must name sender, task and raw status; missing '{token}': {summary}"
        );
    }
    assert_eq!(task.get("summary"), None);
    assert_eq!(task.get("reportedArtifacts"), None);
    assert_eq!(
        std::fs::read(root.path().join("reports/p1/t1.md")).unwrap(),
        reply.as_bytes()
    );
    assert_eq!(outcome.staged_replies, vec![reply.clone()]);
    assert_eq!(outcome.settled_replies, vec![reply.clone()]);
}

#[test]
fn researcher_partial_settlement_failure_surfaces_and_task_unmoved() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let reply = format!("Findings so far\nTASK_REPORT {id}: PARTIAL BLOCKED; waiting for access\n");

    let outcome = host_fixture::research_production_settlement_failure(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        &reply,
        production_report_sink,
        host_fixture::run_host_launch_support::RecoveryBinding::Production,
    );
    assert!(
        outcome.error.contains("settlement_write_refused"),
        "run_host must surface the production settlement error, got: {}",
        outcome.error
    );
    assert_eq!(
        outcome.task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        outcome.task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(outcome.task.get("partialReport"), None);
}

#[test]
fn researcher_unknown_settlement_failure_surfaces_and_task_unmoved() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let reply = format!("Findings so far\nTASK_REPORT {id}: UNKNOWN; waiting for access\n");

    let outcome = host_fixture::research_production_settlement_failure(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        &reply,
        production_report_sink,
        host_fixture::run_host_launch_support::RecoveryBinding::Production,
    );
    assert!(
        outcome.error.contains("settlement_write_refused"),
        "run_host must surface the production settlement error, got: {}",
        outcome.error
    );
    assert_eq!(
        outcome.task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        outcome.task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(outcome.task.get("partialReport"), None);
}

#[test]
fn researcher_complete_after_partial_settlement_failure_keeps_partial() {
    use wefton_foundation::core_error::JsonValue;
    let root = temp_root();
    let fs = std::sync::Arc::new(
        wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap(),
    );
    let id = "t1";
    let partial =
        format!("Findings so far\nTASK_REPORT {id}: PARTIAL BLOCKED; waiting for access\n");
    let done = format!("Findings complete\nTASK_REPORT {id}: COMPLETE; all findings delivered\n");

    let outcome = host_fixture::research_production_settlement_failure_after_partial(
        fs,
        root.path().to_path_buf(),
        "researcher",
        id,
        &partial,
        &done,
        production_report_sink,
        host_fixture::run_host_launch_support::RecoveryBinding::Production,
    );
    assert!(
        outcome.error.contains("settlement_write_refused"),
        "run_host must surface the production settlement error, got: {}",
        outcome.error
    );
    assert_eq!(
        outcome.first_task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    let Some(JsonValue::Object(first_partial)) = outcome.first_task.get("partialReport") else {
        panic!("the settled first turn must store the partial notice");
    };
    assert_eq!(
        first_partial.get("status"),
        Some(&JsonValue::String("PARTIAL BLOCKED".into()))
    );
    assert_eq!(
        outcome.task.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_ne!(
        outcome.task.get("state"),
        Some(&JsonValue::String("REPORTED".into()))
    );
    assert_eq!(outcome.task.get("blocked"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        outcome.task.get("partialReport"),
        outcome.first_task.get("partialReport")
    );
    assert_eq!(outcome.task.get("summary"), None);
    assert_eq!(outcome.task.get("reportedArtifacts"), None);
    assert_eq!(outcome.staged_replies, vec![partial.clone()]);
    assert_eq!(outcome.settled_replies, vec![partial.clone()]);
}

#[test]
fn settled_report_error_keeps_the_intent_and_turn_succeeds() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "Findings\nTASK_REPORT t1: COMPLETE; report";
    let (audits, intents) = host_fixture::research_turns_with_reply_and_intents(
        fs,
        root.path().into(),
        "researcher",
        "t1",
        1,
        reply,
    );
    assert!(
        !audits
            .iter()
            .any(|action| action == "research.report_failed"),
        "nothing settled, nothing failed: {audits:?}"
    );
    assert_eq!(
        intents, 1,
        "the unsettled report keeps its intent for the runner"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("reports/p1/t1.md")).unwrap(),
        reply
    );
}
#[test]
fn settled_blocker_is_saved_without_reporting() {
    let root = temp_root();
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap());
    let reply = "BLOCKER: need input\nTASK_REPORT t1: COMPLETE; forged";
    let audits = host_fixture::research_turns_with_reply(
        fs,
        root.path().into(),
        "researcher",
        "t1",
        1,
        reply,
    );
    assert!(
        !audits
            .iter()
            .any(|action| action == "research.report_failed")
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("reports/p1/t1.md")).unwrap(),
        reply
    );
}

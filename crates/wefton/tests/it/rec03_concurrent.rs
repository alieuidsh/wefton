#![cfg(any(target_os = "linux", windows))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Child,
    sync::Arc,
    time::{Duration, Instant},
};
use wefton_contracts::{
    platform_policy_records::OperationClock,
    platform_records::{ClockEvidence, PlatformDeadline, interface_revision, schema_version},
    platform_recovery_records::RecoveryReconcileStatus,
    platform_tree_records::{
        LifecycleClaimStatus, TreeCloseStatus, TreeLivenessStatus, WorkClaimStatus, WorkIdentity,
    },
};
use wefton_execution_ports::{
    clock::ClockPort, owner_process::OwnerProcessStatus, process::ProcessPort,
};
use wefton_feature_ports::{
    lifecycle::LifecycleClaimAcquireRequest,
    messages::{MessageRecovery, ReplySettlement, reply_settlement_audit},
};
use wefton_foundation::core_error::JsonValue;
use wefton_lifecycle::supervisor::{Supervisor, supervisor};
use wefton_messages::tasks_messages::{
    recovery_ops::settle_recovery, recovery_settlement::production_settlement,
};
use wefton_process::{
    clock::NativeClock, owner_process::start_identity, tree_supervision::native_tree_supervisor,
};
use wefton_session_rules::recovery_decision::{
    CapabilityStatus, CompatibilityEvidence, RecoveryEnvironment, RecoveryObservation,
};
use wefton_sessions::sessions::{
    recovery_identity::{claim_work, release_claim, verify_claimed_work},
    recovery_provider::{BoundRecoveryProvider, HOLDS},
};
use wefton_state_ports::store::{
    InsertRecord, StatePorts, StorePort, StoredRecord, project_lock::ProjectLock,
};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const OTHER: &str = "project_0123456789abcdef0123456789abcdee";
const ROOT: &str = "WEFTON_TEST_RECOVERY_CONTENDER";
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const RECOVER_ROOT: &str = "WEFTON_TEST_RECOVERY_CLOCK_ROOT";
const LIMIT: Duration = Duration::from_secs(20);

// Production message ids are 128-bit random, so two projects never share
// one. The shared audit log dedups recovery keys by message id, so each
// project here gets its own id derived from its project id.
fn message_id(project: &str) -> String {
    format!("message-{}", project.rsplit('_').next().unwrap_or(project))
}

struct Pass {
    root: PathBuf,
    state: Arc<dyn StatePorts>,
    work: WorkIdentity,
    message: String,
}

impl Pass {
    fn open(root: &Path, project: &str) -> Self {
        let root = root.canonicalize().unwrap();
        let mut scope = wefton_host_state::platform_scope::platform_scope(&root).unwrap();
        scope.project_id = Some(project.into());
        let state = Arc::new(storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: root.clone(),
                lock_timeout: LIMIT,
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: root.join(wefton_foundation::AUDIT_LOG_FILE),
                lock_timeout: LIMIT,
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            }),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
            Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials),
        ));
        let message = message_id(project);
        let work = WorkIdentity {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: "request".into(),
            scope,
            reason_code: "run".into(),
            project_id: project.into(),
            agent_id: "worker".into(),
            run_id: "run".into(),
            session_id: "session".into(),
            turn_id: Some("turn".into()),
            attempt_id: "first".into(),
            request_message_ids: vec![message.clone()],
            task_ids: vec![],
            runtime_id: "runtime".into(),
            mode: "read".into(),
            context_identity_ref: "context".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        Self {
            root,
            state,
            work,
            message,
        }
    }

    fn stage(root: &Path, project: &str) -> Self {
        fs::create_dir_all(root.join("locks")).unwrap();
        let pass = Self::open(root, project);
        pass.state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        assert_eq!(
            claim_work(&pass.work, pass.store()).unwrap().status,
            WorkClaimStatus::Claimed
        );
        let addressed = vec![pass.message.clone()];
        let reply = ReplySettlement {
            project_id: project.into(),
            agent_id: "worker".into(),
            message_id: pass.message.clone(),
            turn_id: "turn".into(),
            runtime_session_id: "session".into(),
            reply: "result".into(),
            audit: reply_settlement_audit(
                project,
                "worker",
                &pass.message,
                "session",
                "turn",
                &addressed,
            )
            .unwrap(),
            early: false,
            addressed_message_ids: addressed,
        };
        production_settlement(pass.state.clone(), Arc::new(NativeClock))
            .stage_reply(&reply)
            .unwrap();
        pass
    }

    fn store(&self) -> &dyn StorePort {
        self.state.project_store(&self.work.project_id).unwrap()
    }

    fn rows(&self, collection: &str) -> Vec<StoredRecord> {
        self.store().list(collection, &|_| true).unwrap()
    }

    fn snapshot(&self) -> Vec<Vec<StoredRecord>> {
        [
            "reply-settlements",
            "settled-replies",
            "recovery-decisions",
            HOLDS,
            "audit-obligations",
            "recovery_work_scope",
            "recovery_dispatch_claims",
            "lifecycle-claims",
            "leader-inbox",
        ]
        .map(|name| self.rows(name))
        .into()
    }

    fn provider(&self, liveness: TreeLivenessStatus) -> BoundRecoveryProvider {
        let w = &self.work;
        let now = NativeClock.paired_sample().unwrap();
        let evidence = ClockEvidence::VerifiedWithBaseline {
            boot_identity: now.boot_identity.clone(),
            source: now.source,
            sampled_utc: now.wall_utc,
            awake_ms: now.awake_ms,
            suspend_inclusive_ms: now.total_ms_incl_suspend,
        };
        let launch = RecoveryEnvironment {
            scope: w.scope.clone(),
            boot: now.boot_identity.clone(),
            login: w.scope.user_identity.clone(),
            compatibility: CompatibilityEvidence {
                runtime_identity: w.runtime_id.clone(),
                plugin_version: "1".into(),
                model: "model".into(),
                effort: "medium".into(),
                write_access: false,
                cwd: "cwd".into(),
                mode: w.mode.clone(),
                selected_runtime_version: "1".into(),
                probe_date: "today".into(),
                evidence_ref: "probe".into(),
                status: CapabilityStatus::Native,
            },
        };
        let observation = RecoveryObservation {
            current: launch.clone(),
            launch,
            operation: OperationClock {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: "clock".into(),
                scope: w.scope.clone(),
                reason_code: "recover".into(),
                operation_id: "recover".into(),
                boot_identity: now.boot_identity,
                owner_epoch: 1,
                started_utc: now.wall_utc,
                remaining_ms: 5000,
                elapsed_awake_ms: 0,
                elapsed_suspend_ms: 0,
                absolute_not_after_utc: None,
                phase: "recover".into(),
                cancel_revision: 0,
                clock_evidence: evidence.clone(),
            },
            last_wall: now.wall_utc,
            sample: evidence,
            liveness,
            closure: TreeCloseStatus::VerifiedDead,
            replay_safe: true,
        };
        BoundRecoveryProvider::new(Arc::new(production_settlement(
            self.state.clone(),
            Arc::new(NativeClock),
        )))
        .with_state(self.state.clone(), &self.root)
        .with_clock(Arc::new(NativeClock))
        .with_observation(w.attempt_id.clone(), observation)
    }

    fn settle(&self) {
        let results = self
            .provider(TreeLivenessStatus::Dead)
            .recover_project(self.work.scope.clone(), None, false)
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].status,
            RecoveryReconcileStatus::Complete,
            "{results:?}"
        );
        assert_eq!(results[0].items[0].reason_code, "recovery_settled");
    }

    fn claim(&self, expected: u64) -> (Supervisor, LifecycleClaimStatus) {
        use wefton_feature_ports::compose::{service_graph, service_handles};
        let services = Arc::new(service_handles(&service_graph(64).unwrap()));
        #[cfg(target_os = "linux")]
        let backend = wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;
        #[cfg(windows)]
        let backend = wefton_isolation_backends::win_launch::WindowsMxcBackend;
        let owner = supervisor(
            self.state.clone(),
            Arc::new(native_tree_supervisor(false)),
            Arc::new(backend),
            services.clone(),
            services.clone(),
            services,
            Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
                self.state.clone(),
                Arc::new(NativeClock),
            )),
        );
        let pid = std::process::id();
        let scope = &self.work.scope;
        let request = LifecycleClaimAcquireRequest {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: "claim".into(),
            scope: scope.clone(),
            reason_code: "recover".into(),
            operation_id: "claim".into(),
            requester_identity: format!("host:{pid}"),
            owner_identity: format!("host:{pid}"),
            data_dir_identity: scope.data_dir_identity.clone(),
            owner_epoch: expected + 1,
            expected_fencing_revision: expected,
            resource_identity: format!("host-service:{}", self.work.project_id),
            deadline: deadline(),
        };
        let result = owner
            .acquire_host_claim(&request, pid, &start_identity(pid).unwrap())
            .unwrap();
        (owner, result.status)
    }
}

fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "claim".into(),
        phase: "acquire".into(),
        remaining_ms: 5000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

// Each child opens its own store. Readiness and release are explicit so the
// tests never depend on which process the scheduler runs first.
struct Contender(Child);

impl Contender {
    fn start(pass: &Pass, name: &str) -> Self {
        let mut child = Self(
            wefton_testkit::command_from(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("rec03_concurrent::{name}"),
                    "--nocapture",
                ])
                .env(ROOT, &pass.root)
                .spawn()
                .unwrap(),
        );
        wait_until(|| {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "contender exited before readiness"
            );
            pass.root.join("ready").exists()
        });
        child
    }

    fn finish(&mut self) {
        wait_until(|| self.0.try_wait().unwrap().is_some());
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Contender {
    fn drop(&mut self) {
        if self.0.id() > 1 {
            let _ = self.0.kill();
        }
        self.0.wait().unwrap();
    }
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < LIMIT,
            "recovery synchronization timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn contender() -> Option<Pass> {
    std::env::var_os(ROOT).map(|path| Pass::open(Path::new(&path), PROJECT))
}

fn compete(pass: &Pass) -> bool {
    let (_owner, status) = pass.claim(0);
    match status {
        LifecycleClaimStatus::Acquired => {
            pass.settle();
            true
        }
        // Both answers mean "not yours": busy while the winner still holds
        // the claim (the wait for it is bounded), stale once it is done.
        LifecycleClaimStatus::Stale | LifecycleClaimStatus::Busy => false,
        _ => panic!("unexpected claim status {status:?}"),
    }
}

#[test]
fn rec03_concurrent() {
    if let Some(pass) = contender() {
        fs::write(pass.root.join("ready"), []).unwrap();
        wait_until(|| pass.root.join("go").is_file());
        let won = compete(&pass);
        fs::write(pass.root.join("outcome"), [u8::from(won)]).unwrap();
        return;
    }
    for round in 0..5 {
        let dir = tempfile::tempdir().unwrap();
        let pass = Pass::stage(dir.path(), PROJECT);
        let other = Pass::stage(dir.path(), OTHER);
        let untouched = other.snapshot();
        let mut child = Contender::start(&pass, "rec03_concurrent");
        fs::write(pass.root.join("go"), []).unwrap();
        let won = compete(&pass);
        child.finish();
        let result = fs::read(pass.root.join("outcome")).unwrap();
        assert_eq!(
            result,
            [u8::from(!won)],
            "expected exactly one winner in round {round}"
        );
        assert_eq!(pass.rows("lifecycle-claims")[0].version, 1);
        assert_eq!(pass.rows("settled-replies").len(), 1);
        assert_eq!(pass.rows("recovery-decisions").len(), 1);
        assert_eq!(
            pass.rows("reply-settlements")[0].fields["settled"],
            JsonValue::Bool(true)
        );
        assert!(pass.rows(HOLDS).is_empty());
        assert_eq!(other.snapshot(), untouched);
    }
}

#[test]
fn self_stale_epoch_after_fence() {
    if let Some(pass) = contender() {
        assert!(verify_claimed_work(&pass.work, pass.store()).unwrap());
        fs::write(pass.root.join("ready"), []).unwrap();
        wait_until(|| pass.root.join("go").is_file());
        let settlement = production_settlement(pass.state.clone(), Arc::new(NativeClock));
        let err = settle_recovery(&settlement, &pass.work, &pass.message, "turn", "late")
            .expect_err("stale work must not settle");
        assert_eq!(
            err.details["reason"],
            JsonValue::String("claim_lost".into())
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pass = Pass::stage(dir.path(), PROJECT);
    let mut child = Contender::start(&pass, "self_stale_epoch_after_fence");
    assert!(release_claim(&pass.work, pass.store()).unwrap());
    let mut next = pass.work.clone();
    next.owner_epoch += 1;
    next.attempt_id = "next".into();
    assert_eq!(
        claim_work(&next, pass.store()).unwrap().status,
        WorkClaimStatus::Claimed
    );
    let before = pass.snapshot();
    fs::write(pass.root.join("go"), []).unwrap();
    child.finish();
    assert_eq!(before, pass.snapshot());
    assert!(verify_claimed_work(&next, pass.store()).unwrap());
}

fn session(pass: &Pass, verb: &str) -> (wefton_cli::cli_output::ExitCode, serde_json::Value) {
    let entry = wefton::commands::table()
        .into_iter()
        .find(|g| g.group == "session")
        .unwrap();
    let handler = if cfg!(windows) {
        entry.windows
    } else {
        entry.linux
    }
    .unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: pass.root.clone(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: std::env::consts::OS.into(),
    };
    let args = ["session", verb, "--project", PROJECT, "--json"].map(String::from);
    let mut out = Vec::new();
    let exit = handler(&args, &context, &mut out).unwrap();
    (exit, serde_json::from_slice(&out).unwrap())
}

#[test]
fn self_second_project_isolated() {
    use wefton_cli::cli_output::ExitCode;
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(root) = std::env::var_os(RECOVER_ROOT) {
        let pass = Pass::open(Path::new(&root), PROJECT);
        let (exit, busy) = session(&pass, "recover");
        assert_eq!(exit, ExitCode::RefusedTerminal);
        assert_eq!(busy["reason"], "recovery_busy");
        assert!(busy["message"].as_str().unwrap().contains(" / 已拒絕"));
        return;
    }
    if let Some(pass) = contender() {
        let (_owner, status) = pass.claim(0);
        assert_eq!(status, LifecycleClaimStatus::Acquired);
        let _lock = ProjectLock::acquire(pass.state.store(), PROJECT).unwrap();
        fs::write(pass.root.join("ready"), []).unwrap();
        // This contender must keep its lock throughout the other project's
        // operation. The parent owns and ends it when the test finishes.
        let (_held, release) = std::sync::mpsc::channel::<()>();
        let _ = release.recv_timeout(Duration::from_secs(3600));
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pass = Pass::stage(dir.path(), PROJECT);
    let other = Pass::stage(dir.path(), OTHER);
    let path = pass.root.join(format!("locks/project-{PROJECT}.lock"));
    let second = fs::File::create(&path).unwrap();
    let child = Contender::start(&pass, "self_second_project_isolated");
    let before = pass.snapshot();
    let pid = child.0.id();
    let (exit, status) = session(&pass, "holds");
    assert_eq!(exit, ExitCode::Success);
    assert_eq!(status["holder"]["pid"], pid);
    assert_eq!(
        status["holder"]["startIdentity"],
        start_identity(pid).unwrap()
    );
    assert_eq!(status["holder"]["epoch"], 1);
    std::thread::scope(|threads| {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        let (blocked, clock) = {
            let mut command = wefton_testkit::command_from(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "rec03_concurrent::self_second_project_isolated",
                    "--nocapture",
                ])
                .env(RECOVER_ROOT, &pass.root);
            let clock = crate::lock_clock::inject(&mut command, &path);
            (threads.spawn(move || command.output().unwrap()), clock)
        };
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let blocked = threads.spawn(|| session(&pass, "recover"));
        let start = Instant::now();
        other.settle();
        assert!(start.elapsed() < Duration::from_secs(60));
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            let output = blocked.join().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            clock.assert_triggered();
        }
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        {
            let (exit, busy) = blocked.join().unwrap();
            assert_eq!(exit, ExitCode::RefusedTerminal);
            assert_eq!(busy["reason"], "recovery_busy");
            assert!(busy["message"].as_str().unwrap().contains(" / 已拒絕"));
        }
    });
    assert_eq!(before, pass.snapshot());
    assert_eq!(other.rows("settled-replies").len(), 1);
    let untouched = other.snapshot();
    drop(child);
    assert!(session(&pass, "holds").1["holder"].is_null());
    let (_owner, status) = pass.claim(1);
    assert_eq!(status, LifecycleClaimStatus::Acquired);
    pass.settle();
    assert_eq!(other.snapshot(), untouched);
    assert!(path.is_file());
    second.try_lock().unwrap();
    assert!(matches!(
        fs::File::open(path).unwrap().try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
}

#[test]
fn reused_pid_does_not_authorize_resume() {
    let dir = tempfile::tempdir().unwrap();
    let pass = Pass::stage(dir.path(), PROJECT);
    let pid = std::process::id();
    let actual = start_identity(pid).unwrap();
    let (prefix, start) = actual.rsplit_once(':').unwrap();
    let old = format!(
        "{prefix}:{}",
        start.parse::<u64>().unwrap().saturating_sub(1)
    );
    let process = native_tree_supervisor(false);
    let probe = process.probe_owner_process(pid, &old, &deadline()).unwrap();
    assert_eq!(probe, OwnerProcessStatus::IdentityMismatch);
    let result = pass
        .provider(TreeLivenessStatus::IdentityMismatch)
        .recover_project(pass.work.scope.clone(), None, false)
        .unwrap();
    assert_eq!(result[0].status, RecoveryReconcileStatus::Blocked);
    assert_eq!(result[0].items[0].reason_code, "recovery_tree_unconfirmed");
    assert!(result[0].items[0].disposition.is_none());
    assert!(pass.rows("settled-replies").is_empty());
    assert!(pass.rows("recovery-decisions").is_empty());
}

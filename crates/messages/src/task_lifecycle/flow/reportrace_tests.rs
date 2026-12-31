use super::*;
use crate::task_lifecycle::report_guard::native::{
    CandidateCollectionError, CandidateLease, CandidateScope, CandidateWitness, NativeReportGit,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};
use wefton_contracts::usage_records::UsageBinding;
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::{
    AUDIT_SEGMENT_BYTES_DEFAULT,
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_must_exist::pin_data_dir,
    st_store::{FileStoreOptions, open_pinned_file_store, storage_state_ports},
};
use wefton_testkit::{
    agents::FakeAgentService, clock::FakeClock, credentials::FakeCredentialPort,
    filesystem::FakeFilesystemPort, slot_fixture::new_mock,
};

const PROJECT: &str = "proj_11111111111111111111111111111111";
const WORKER: &str = "agent_22222222222222222222222222222222";
const TASK: &str = "task_33333333333333333333333333333333";
const TIP: &str = "cccccccccccccccccccccccccccccccccccccccc";

#[derive(Default)]
struct Collector {
    collects: AtomicUsize,
    moves: AtomicUsize,
    refs: Mutex<BTreeMap<String, String>>,
}

struct StandIn {
    collector: Arc<Collector>,
    competing_revision: u64,
}

struct Lease {
    witness: CandidateWitness,
    collector: Arc<Collector>,
    competing_revision: u64,
    conflict_planted: AtomicBool,
}

impl NativeReportGit for StandIn {
    fn collect(
        &self,
        _: &dyn StatePorts,
        _: &wefton_state_ports::store::StoredRecord,
        scope: &CandidateScope,
        tip: &str,
    ) -> Result<Box<dyn CandidateLease>, CandidateCollectionError> {
        let reference = scope
            .candidate_ref()
            .map_err(CandidateCollectionError::Machine)?;
        let mut refs = self.collector.refs.lock().unwrap();
        if self.collector.collects.fetch_add(1, Relaxed) != 0 || refs.contains_key(&reference) {
            return Err(CandidateCollectionError::Refused(invalid(
                "second candidate creation",
            )));
        }
        refs.insert(reference.clone(), tip.to_owned());
        Ok(Box::new(Lease {
            witness: CandidateWitness {
                scope: scope.clone(),
                reference,
                tip: tip.into(),
                base: "b".repeat(40),
                repo_identity: "integration repo".into(),
                owner_epoch: "1".into(),
            },
            collector: self.collector.clone(),
            competing_revision: self.competing_revision,
            conflict_planted: AtomicBool::new(false),
        }))
    }
}

impl CandidateLease for Lease {
    fn witness(&self) -> &CandidateWitness {
        &self.witness
    }

    fn revalidate(&self, state: &dyn StatePorts) -> Result<(), WeftonError> {
        assert_eq!(
            self.collector
                .refs
                .lock()
                .unwrap()
                .get(&self.witness.reference),
            Some(&self.witness.tip),
        );
        if !self.conflict_planted.swap(true, Relaxed) {
            // A blind writer updates the task after the report read its version.
            state
                .project_store(PROJECT)?
                .update(TASKS, TASK, None, &mut |record| {
                    record.fields.insert(
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(self.competing_revision)),
                    );
                    Ok(Some(record.clone()))
                })?;
        }
        Ok(())
    }

    fn move_to_revision(&mut self, _: &dyn StatePorts, revision: u64) -> Result<(), WeftonError> {
        self.collector.moves.fetch_add(1, Relaxed);
        let mut refs = self.collector.refs.lock().unwrap();
        self.witness.scope.report_revision = revision;
        let destination = self.witness.scope.candidate_ref()?;
        assert!(!refs.contains_key(&destination));
        assert_eq!(
            refs.remove(&self.witness.reference),
            Some(self.witness.tip.clone())
        );
        refs.insert(destination.clone(), self.witness.tip.clone());
        self.witness.reference = destination;
        Ok(())
    }

    fn registered(self: Box<Self>) {}
}

fn run_report(competing_revision: u64) {
    let root = tempfile::tempdir().unwrap();
    let pin = pin_data_dir(root.path()).unwrap();
    pin.create_below(&root.path().join("locks")).unwrap();
    let lock_timeout = std::time::Duration::from_secs(5);
    let state = Arc::new(storage_state_ports(
        open_pinned_file_store(
            &pin,
            FileStoreOptions {
                dir: root.path().into(),
                lock_timeout,
                max_cache_bytes: 0,
            },
        ),
        open_audit_log(AuditLogOptions {
            file: root.path().join("audit.log"),
            lock_timeout,
            max_segment_bytes: AUDIT_SEGMENT_BYTES_DEFAULT,
        }),
        Box::new(FakeFilesystemPort::new()),
        Box::new(FakeCredentialPort::new()),
    ));
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let store = state.project_store(PROJECT).unwrap();
    let seed = |collection, id: &str, fields: &[(&str, &str)]| {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields: fields
                        .iter()
                        .map(|(k, v)| ((*k).into(), JsonValue::String((*v).into())))
                        .collect(),
                },
            )
            .unwrap();
    };
    seed(
        "agents",
        WORKER,
        &[
            ("projectId", PROJECT),
            ("role", "worker"),
            ("worktree", "/worker"),
        ],
    );
    seed(
        TASKS,
        TASK,
        &[
            ("projectId", PROJECT),
            ("assignee", WORKER),
            ("state", "ASSIGNED"),
        ],
    );
    let agents = Arc::new(FakeAgentService::new());
    agents.on_roster(|_| {
        Ok(vec![UsageBinding {
            project_id: PROJECT.into(),
            runtime_or_route_id: String::new(),
            opaque_source_binding: String::new(),
            pool_model_associations: Vec::new(),
            selected_at: UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: Some(WORKER.into()),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        }])
    });
    let collector = Arc::new(Collector::default());
    let tasks = task_lifecycle(
        state.clone(),
        agents,
        new_mock(),
        Arc::new(FakeClock::new(100)),
    )
    .with_native_report_git(Arc::new(StandIn {
        collector: collector.clone(),
        competing_revision,
    }))
    .scoped(PROJECT)
    .unwrap();
    let result = report_task(
        &tasks,
        TASK,
        &TaskReportRequest {
            actor: format!("agent:{WORKER}"),
            summary: Some(format!("TASK_REPORT {TASK}: COMPLETE fix ready tip={TIP}")),
            artifacts: Vec::new(),
            checks: Vec::new(),
            written_label: None,
        },
    )
    .unwrap();
    let revision = competing_revision + 1;
    let expected_ref = format!("refs/wefton/candidates/{PROJECT}/{TASK}/r{revision}");
    assert_eq!(result.state, TaskState::Reported);
    assert_eq!(result.report_revision, revision);
    assert_eq!(collector.collects.load(Relaxed), 1);
    assert_eq!(
        collector.moves.load(Relaxed),
        usize::from(competing_revision > 0)
    );
    assert_eq!(
        *collector.refs.lock().unwrap(),
        BTreeMap::from([(expected_ref.clone(), TIP.into())])
    );
    let row = store.get(TASKS, TASK).unwrap().unwrap();
    let JsonValue::Object(witness) = &row.fields["winCandidate"] else {
        panic!("expected a registered candidate");
    };
    assert_eq!(witness["ref"], JsonValue::String(expected_ref));
    assert_eq!(
        witness["reportRevision"],
        JsonValue::Number(JsonNumber::Unsigned(revision))
    );
    assert_eq!(row.version, 3);
    let events = state.audit().read_tail(8, &mut |_| {}).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.action == "task.report")
            .count(),
        1
    );
}

#[test]
fn reportrace_reuses_the_candidate_after_a_row_conflict() {
    run_report(0);
}

#[test]
fn reportrace_moves_the_candidate_after_a_revision_conflict() {
    run_report(1);
}

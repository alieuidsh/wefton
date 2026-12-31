use super::watch::wait_signature;
use super::*;

#[test]
fn reap_probe_error_keeps_the_row() {
    assert!(!probe_reads_dead(Err(WeftonError {
        code: ErrorCode::IoError,
        message: "probe failed".into(),
        details: BTreeMap::new(),
    })));
    assert!(probe_reads_dead(Ok(false)));
    assert!(!probe_reads_dead(Ok(true)));
}

#[test]
fn refused_request_cannot_starve_a_newer_review() {
    use super::super::daemon::daemon_timer_fakes::MemStore;
    use wefton_foundation::core_error::JsonNumber;
    let store = MemStore::default();
    let s = |value: &str| JsonValue::String(value.into());
    let n = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let record = |id: &str, pairs: &[(&str, JsonValue)]| StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    };
    let seat = record("reviewer", &[("role", s("reviewer"))]);
    for (seq, id) in [(1, "old"), (2, "new")] {
        let body = JsonValue::Object(BTreeMap::from([
            ("kind".into(), s("review_request")),
            ("reportRevision".into(), n(1)),
        ]));
        store.put(
            COLL_MESSAGES,
            record(
                id,
                &[
                    ("body", body),
                    ("task_id", s("t")),
                    ("project_id", s("p")),
                    ("from", s("leader")),
                    ("to", s("reviewer")),
                    ("type", s("REQUEST")),
                    ("delivery_state", s("QUEUED")),
                    ("seq", n(seq)),
                ],
            ),
        );
        store.put(
            "review-outbox",
            record(
                id,
                &[
                    ("task", s("t")),
                    ("projectId", s("p")),
                    ("runId", s(id)),
                    ("part", s("_single")),
                    ("reviewer", s("reviewer")),
                    ("revision", n(1)),
                    ("request", s(id)),
                    ("state", s("ready")),
                ],
            ),
        );
        store.put(
            COLL_RUNS,
            record(
                id,
                &[
                    ("requestMessageId", s(id)),
                    ("agentId", s("reviewer")),
                    ("taskId", s("t")),
                    ("runId", s(id)),
                    ("status", s("queued")),
                ],
            ),
        );
    }
    for current in ["old", "new"] {
        store.put(
            "tasks",
            record(
                "t",
                &[
                    ("reviewRequestMessageId", s(current)),
                    ("reviewerAgentId", s("reviewer")),
                    ("state", s("REPORTED")),
                    ("projectId", s("p")),
                    ("reportRevision", n(1)),
                ],
            ),
        );
        for typed in [false, true] {
            let picked = oldest_candidate(&store, &store, "p", &seat, typed)
                .unwrap()
                .unwrap();
            assert_eq!(picked.message_id, current, "typed={typed}");
        }
    }
}

#[test]
fn unstarted_turn_hint_names_the_repair_per_cause() {
    // T8: the notice for a turn that never started carries a repair hint,
    // except when the cause already says what happens next.
    for (cause, needle) in [
        (
            "selected_launch_unverified field=effort",
            "wefton agent set-model --agent worker-9 --effort <effort> --project p1",
        ),
        (
            "muse-wonder-1.0 cannot launch",
            "wefton agent set-model --agent worker-9 --model <model> --project p1",
        ),
        (
            "selected_launch_unverified field=signed_list",
            "wefton doctor",
        ),
        ("quota held for pool", "wefton usage status --project p1"),
        (
            "Turn context is unavailable (reason=retained_spawn_refused)",
            "wefton runner status --project p1",
        ),
    ] {
        let (en, zh) = not_sent_hint(cause, "worker-9", "p1").expect(cause);
        assert!(en.contains(needle), "{cause}: {en}");
        assert!(zh.contains(needle), "{cause}: {zh}");
    }
    for cause in [
        "agent busy, retrying",
        "wake lock held for a moment",
        "12 MB of memory available, under the floor of 512 MB",
    ] {
        assert!(not_sent_hint(cause, "worker-9", "p1").is_none(), "{cause}");
    }
}

#[test]
fn unstarted_turn_notice_belongs_to_the_waiting_worker() {
    let notice = not_started_notice(
        "worker-9",
        "msg-9",
        7,
        "selected_launch_unverified field=effort",
        true,
        "p1",
        11,
    );
    assert_eq!(notice.agent, "worker-9");
    assert_eq!(notice.kind, "turn_not_started");
    assert!(notice.id.starts_with("turn-not-started:worker-9:msg-9:7:"));
    assert_eq!(notice.at_ms, 11);
    assert!(
        notice.text.contains("msg-9")
            && notice.text.contains("worker-9")
            && notice
                .text
                .contains("wefton agent set-model --agent worker-9"),
        "the notice keeps its text and hint: {}",
        notice.text
    );
}

#[test]
fn identity_only_waiting_reason_round_trips_through_the_shared_token() {
    assert_eq!(
        waiting_reason_text(&WaitingReason::LeaderIdentityOnly),
        wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON
    );
    assert_eq!(
        parse_waiting_reason(wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON),
        WaitingReason::LeaderIdentityOnly
    );
    let human = waiting_reason_human(&WaitingReason::LeaderIdentityOnly);
    assert!(human.contains("user's own agent"), "{human}");
    assert!(human.contains("使用者自己的代理"), "{human}");
}

/// After a `set-model` repair changes the agent's model or effort, the
/// refused wait reads as changed, so the runner retries the waiting
/// work by itself (no resume step).
#[test]
fn set_model_repair_re_arms_the_refused_wait() {
    use crate::runner_svc::daemon::daemon_timer_fakes::{MemState, MemStore};
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let agent = StoredRecord {
        id: "agent_w".into(),
        version: 1,
        fields: BTreeMap::from([
            (
                "runtimePluginId".into(),
                JsonValue::String("openai.codex".into()),
            ),
            ("modelId".into(), JsonValue::String("gpt 6.1 terra".into())),
        ]),
    };
    state.store.put(COLL_AGENTS, agent);
    let before = wait_signature(state.as_ref(), "proj-a", "agent_w");
    assert!(changed_signature(state.as_ref(), "proj-a", "agent_w", Some(&before)).is_none());
    assert!(changed_signature(state.as_ref(), "proj-a", "agent_w", None).is_none());
    // The repair the leader notice named: an effort is set.
    let mut repaired = state
        .store
        .get_rec(COLL_AGENTS, "agent_w")
        .expect("seeded agent");
    repaired
        .fields
        .insert("effort".into(), JsonValue::String("high".into()));
    state.store.put(COLL_AGENTS, repaired);
    assert!(changed_signature(state.as_ref(), "proj-a", "agent_w", Some(&before)).is_some());
}

/// A model-selection repair, a catalog sync and a fresh probe
/// re-arm a refused wait by themselves; the registry bytes join in.
#[test]
fn maintenance_writes_re_arm_the_refused_wait() {
    use crate::runner_svc::daemon::daemon_timer_fakes::{MemState, MemStore};
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let agent = StoredRecord {
        id: "agent_w".into(),
        version: 1,
        fields: BTreeMap::from([(
            "runtimePluginId".into(),
            JsonValue::String("openai.codex".into()),
        )]),
    };
    state.store.put(COLL_AGENTS, agent);
    let before = wait_signature(state.as_ref(), "proj-a", "agent_w");
    // set-model records its choice: the signature moves.
    let mut repaired = state
        .store
        .get_rec(COLL_AGENTS, "agent_w")
        .expect("seeded agent");
    repaired.fields.insert(
        "modelSelection".into(),
        JsonValue::String("gpt 6.1 terra".into()),
    );
    state.store.put(COLL_AGENTS, repaired);
    let after_selection = wait_signature(state.as_ref(), "proj-a", "agent_w");
    assert_ne!(before, after_selection);
    // A catalog sync lands: the signature moves again.
    state.store.put(
        "model-policy",
        StoredRecord {
            id: "policy".into(),
            version: 1,
            fields: BTreeMap::from([(
                "catalog".into(),
                JsonValue::Array(vec![JsonValue::String("row".into())]),
            )]),
        },
    );
    let after_policy = wait_signature(state.as_ref(), "proj-a", "agent_w");
    assert_ne!(after_selection, after_policy);
    // A fresh probe row lands: the signature moves again.
    state.store.put(
        "runtime-probes",
        StoredRecord {
            id: "openai.codex".into(),
            version: 2,
            fields: BTreeMap::new(),
        },
    );
    assert_ne!(
        after_policy,
        wait_signature(state.as_ref(), "proj-a", "agent_w")
    );
}

/// Registry and admission fingerprints join the wait signature,
/// so maintenance rewrites re-arm; missing files flip it when they appear.
#[test]
fn registry_bytes_join_the_wait_signature() {
    use super::watch::registry_seen;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, FilesystemPort,
        PinnedEntry,
    };

    struct ScriptedFs {
        root: PathBuf,
        stats: Mutex<BTreeMap<PathBuf, Option<EntryStat>>>,
    }
    impl ScriptedFs {
        fn missing(path: &Path) -> WeftonError {
            WeftonError {
                code: ErrorCode::NotFound,
                message: format!("missing in fixture: {}", path.display()),
                details: Default::default(),
            }
        }
    }
    impl FilesystemPort for ScriptedFs {
        fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
            Ok(self.root.clone())
        }
        fn entry_stat(&self, path: &Path) -> Result<EntryStat, WeftonError> {
            self.stats
                .lock()
                .unwrap()
                .get(path)
                .and_then(|found| found.as_ref())
                .map(|stat| EntryStat {
                    link_count: stat.link_count,
                    modified: stat.modified,
                })
                .ok_or_else(|| Self::missing(path))
        }
        fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
            Err(Self::missing(path))
        }
        fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
            Ok(false)
        }
        fn checked_path(
            &self,
            path: &Path,
            _allow_missing: bool,
        ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            Err(Self::missing(path))
        }
        fn acquire(
            &self,
            _request: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            Err(Self::missing(Path::new("acquire")))
        }
        fn allocate_disposable_copy(
            &self,
            _source: &AcquisitionRequest,
            _cwd: &Path,
            _parent: &Path,
        ) -> Result<DisposableCopy, WeftonError> {
            Err(Self::missing(Path::new("allocate")))
        }
    }

    fn stat_at(secs: u64) -> EntryStat {
        EntryStat {
            link_count: 1,
            modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs),
        }
    }

    let root = PathBuf::from("bound-data-root");
    let registry = root.join("runtimes/registry.json");
    let fs = ScriptedFs {
        root: root.clone(),
        stats: Mutex::new(BTreeMap::from([(registry.clone(), None)])),
    };
    let missing = registry_seen(&fs);
    assert!(missing.contains("registry.json=missing"), "{missing}");
    // The file appears: the signature moves and no longer says missing.
    fs.stats
        .lock()
        .unwrap()
        .insert(registry.clone(), Some(stat_at(1_700_000_000)));
    let present = registry_seen(&fs);
    assert_ne!(missing, present);
    assert!(!present.contains("registry.json=missing"), "{present}");
    // A rewrite moves the modification time: the signature moves again.
    fs.stats
        .lock()
        .unwrap()
        .insert(registry.clone(), Some(stat_at(1_700_000_001)));
    assert_ne!(present, registry_seen(&fs));
}

#[cfg(feature = "stall-zero-b")]
#[test]
fn typed_liveness_conflict_marks_wake_tree_exited() {
    use super::super::daemon::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
    };
    use std::sync::{Arc, Mutex};

    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let fields = BTreeMap::from([("tree_id".into(), JsonValue::String("other".into()))]);
    state.store.put(
        COLL_RUNNING,
        StoredRecord {
            id: "p:a1".into(),
            version: 1,
            fields,
        },
    );
    let service = crate::runner_svc::runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state,
            always_dead: true,
        }),
        Arc::new(TestHost { available: false }),
        Arc::new(NoProcess),
    )
    .with_dispatch_liveness();
    let candidate = Candidate {
        agent_id: "a1".into(),
        message_id: "m1".into(),
        seq: 1,
        from: "leader".into(),
        runtime: None,
        obligation: None,
        dispatch_id: None,
    };
    let handle = wefton_execution_ports::process::ChildHandle {
        tree: super::super::daemon::review_probe_tests::tree(),
        stdin: Box::new(std::io::sink()),
        stdout: Box::new(std::io::empty()),
        stderr: Box::new(std::io::empty()),
    };
    let out = spawn::watch_started(
        &service,
        "p",
        &candidate,
        "run-1".into(),
        1_000,
        handle,
        std::path::Path::new("data"),
    )
    .expect("conflict returns Ok");
    assert!(matches!(out, (false, None, None)));
    assert!(service.wake_trees.lock().unwrap()[0].1);
}

struct ExitedPort;
impl wefton_execution_ports::process::ProcessPort for ExitedPort {
    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Ok(Some(wefton_execution_ports::process::ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        unimplemented!()
    }
    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        unimplemented!()
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        unimplemented!()
    }
    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        unimplemented!()
    }
    fn close_tree(
        &self,
        r: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead,
            tree_id: r.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

#[test]
fn daemon_review_probe_held_pipe_does_not_fail_stop() {
    use super::super::daemon::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost, TestProbe,
    };
    use std::sync::{Arc, Mutex};

    struct Held {
        reading: std::sync::mpsc::SyncSender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }
    impl std::io::Read for Held {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            let _ = self.reading.try_send(());
            let _ = self.release.recv_timeout(Duration::from_secs(15));
            Ok(0)
        }
    }
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let service = crate::runner_svc::runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: state.clone(),
            always_dead: true,
        }),
        Arc::new(TestHost { available: true }),
        Arc::new(ExitedPort),
    )
    .with_maintenance(Arc::new(move |project| {
        let mut control = state.store.get_rec("runner-control", project).unwrap();
        control
            .fields
            .insert("wanted".into(), JsonValue::String("stopped".into()));
        state.store.put("runner-control", control);
        Ok(())
    }));
    let candidate = Candidate {
        agent_id: "a1".into(),
        message_id: "m1".into(),
        seq: 1,
        from: "leader".into(),
        runtime: None,
        #[cfg(feature = "stall-zero-b")]
        obligation: None,
        #[cfg(feature = "stall-zero-b")]
        dispatch_id: None,
    };
    let (keep, release) = std::sync::mpsc::channel();
    let (reading, started) = std::sync::mpsc::sync_channel(1);
    let handle = wefton_execution_ports::process::ChildHandle {
        tree: super::super::daemon::review_probe_tests::tree(),
        stdin: Box::new(std::io::sink()),
        stdout: Box::new(Held { reading, release }),
        stderr: Box::new(std::io::empty()),
    };
    let out = spawn::watch_started(
        &service,
        "p",
        &candidate,
        "run-1".into(),
        1_000,
        handle,
        std::path::Path::new("data"),
    )
    .expect("started");
    let done = out.1.expect("no watcher started");
    started.recv_timeout(Duration::from_secs(2)).unwrap();
    let request = RunnerRequest {
        project_id: "p".into(),
        actor: "human:test".into(),
        once: false,
        interval: Some(Duration::from_millis(10)),
        grace: None,
        paused: false,
        restart: None,
    };
    let elapsed = service._clock.elapsed_origin();
    run_daemon(&service, &request).expect("a held pipe must not fail daemon shutdown");
    assert!(
        elapsed() < Duration::from_secs(5),
        "stop took {:?}",
        elapsed()
    );
    assert!(service.stopping.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
    drop(keep);
    done.recv_timeout(Duration::from_secs(2)).unwrap();
}

#[test]
fn done_task_review_request_is_settled_and_not_held() {
    use super::super::daemon::daemon_timer_fakes::MemStore;
    use wefton_foundation::core_error::JsonNumber;
    let store = MemStore::default();
    let s = |value: &str| JsonValue::String(value.into());
    let n = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let record = |id: &str, pairs: &[(&str, JsonValue)]| StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    };
    let seat = record("reviewer", &[("role", s("reviewer"))]);
    let body = JsonValue::Object(BTreeMap::from([
        ("kind".into(), s("review_request")),
        ("reportRevision".into(), n(1)),
    ]));
    store.put(
        COLL_MESSAGES,
        record(
            "old",
            &[
                ("body", body),
                ("task_id", s("t")),
                ("project_id", s("p")),
                ("from", s("leader")),
                ("to", s("reviewer")),
                ("type", s("REQUEST")),
                ("delivery_state", s("QUEUED")),
                ("seq", n(1)),
            ],
        ),
    );
    store.put(
        "review-outbox",
        record(
            "old",
            &[
                ("task", s("t")),
                ("projectId", s("p")),
                ("runId", s("old")),
                ("part", s("_single")),
                ("reviewer", s("reviewer")),
                ("revision", n(1)),
                ("request", s("old")),
                ("state", s("ready")),
            ],
        ),
    );
    for state in ["DONE", "CANCELLED"] {
        store.put(
            "tasks",
            record(
                "t",
                &[
                    ("reviewRequestMessageId", s("other")),
                    ("reviewerAgentId", s("reviewer")),
                    ("state", s(state)),
                    ("projectId", s("p")),
                    ("reportRevision", n(1)),
                ],
            ),
        );
        let found = held::held(&store, "p", &seat, false, false).unwrap();
        assert!(
            found.is_none(),
            "a {state} task must not leave a stale review assign held: {found:?}"
        );
    }
}

fn seed_request(
    state: &crate::runner_svc::daemon::daemon_timer_fakes::MemState,
    id: &str,
    agent: &str,
    stopped: bool,
) {
    use wefton_contracts::request::{COLLECTION, Kind, Row, State, Stop};
    let row = Row {
        id: id.into(),
        project_id: "p".into(),
        agent_id: agent.into(),
        task_id: Some("t1".into()),
        kind: if id == "r1" { Kind::Review } else { Kind::Work },
        leader_seq: 1,
        tries: if stopped { 4 } else { 1 },
        starts: vec![50],
        broken_ms: Some(100),
        next_ms: (!stopped).then_some(5000),
        cause: "process_exited".into(),
        state: if stopped {
            State::Stopped
        } else {
            State::Waits
        },
        stop: stopped.then_some(Stop::NoProgress),
        told: stopped.then(|| "leader".into()),
        ..Row::default()
    };
    state.store.put(
        COLLECTION,
        StoredRecord {
            id: id.into(),
            version: 1,
            fields: wefton_feature_ports::request::encode(&row).unwrap().fields,
        },
    );
    state.store.put(
        "agents",
        StoredRecord {
            id: agent.into(),
            version: 1,
            fields: BTreeMap::from([("projectId".into(), JsonValue::String("p".into()))]),
        },
    );
}

#[test]
fn broken_off_turn_is_queued_again_only_when_its_time_comes() {
    use crate::runner_svc::daemon::daemon_timer_fakes::{
        MemState, MemStore, NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
    };
    use std::sync::Mutex;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    let s = |value: &str| JsonValue::String(value.into());
    let n = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let record = |id: &str, pairs: &[(&str, JsonValue)]| StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    };
    state.store.put(
        COLL_MESSAGES,
        record(
            "m1",
            &[
                ("project_id", s("p")),
                ("task_id", s("t1")),
                ("to", s("w1")),
                ("from", s("lead")),
                ("seq", n(1)),
                ("delivery_state", s("FAILED")),
                ("wake_failed", JsonValue::Bool(true)),
            ],
        ),
    );
    state.store.put(
        "tasks",
        record(
            "t1",
            &[
                ("projectId", s("p")),
                ("state", s("ASSIGNED")),
                ("assignee", s("w1")),
            ],
        ),
    );
    seed_request(&state, "m1", "w1", false);
    let runner = crate::runner_svc::runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: false }),
        Arc::new(NoProcess),
    );
    // Before its time: nothing starts.
    super::watch::redrive_goeson(&runner, "p", 4_999).unwrap();
    let message = state.store.get_rec(COLL_MESSAGES, "m1").unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&s("FAILED")),
        "a broken-off turn must not start before its time"
    );
    // At its time: the same message is queued again, once.
    super::watch::redrive_goeson(&runner, "p", 5_000).unwrap();
    let message = state.store.get_rec(COLL_MESSAGES, "m1").unwrap();
    assert_eq!(message.fields.get("delivery_state"), Some(&s("QUEUED")));
    assert!(!message.fields.contains_key("wake_failed"));
    super::watch::redrive_goeson(&runner, "p", 6_000).unwrap();
    let message = state.store.get_rec(COLL_MESSAGES, "m1").unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&s("QUEUED")),
        "a second round must not queue it twice"
    );
    // The episode lives while its retry is queued: a later failure
    // must find its count, not start at one again.
    assert!(
        state
            .store
            .get_rec(wefton_messages::turn_count::RETRIES_COLLECTION, "m1")
            .is_some(),
        "a queued retry must not take the episode away"
    );
}

fn goeson_runner(
    state: &std::sync::Arc<crate::runner_svc::daemon::daemon_timer_fakes::MemState>,
) -> crate::runner_svc::RunnerService {
    use crate::runner_svc::daemon::daemon_timer_fakes::{
        NoBackend, NoProcess, NoSessions, TestClock, TestHost, TestProbe,
    };
    use std::sync::Mutex;
    crate::runner_svc::runner_service(
        state.clone(),
        std::sync::Arc::new(NoBackend),
        std::sync::Arc::new(NoSessions),
        std::sync::Arc::new(TestClock {
            state: state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        std::sync::Arc::new(TestProbe {
            state: state.clone(),
            always_dead: false,
        }),
        std::sync::Arc::new(TestHost { available: false }),
        std::sync::Arc::new(NoProcess),
    )
}

#[test]
fn review_redrive_puts_message_and_run_back_together() {
    use crate::runner_svc::daemon::daemon_timer_fakes::{MemState, MemStore};
    let state = std::sync::Arc::new(MemState {
        store: MemStore::default(),
    });
    let s = |value: &str| JsonValue::String(value.into());
    let n = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let record = |id: &str, pairs: &[(&str, JsonValue)]| StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    };
    state.store.put(
        COLL_MESSAGES,
        record(
            "r1",
            &[
                ("project_id", s("p")),
                ("task_id", s("t1")),
                ("to", s("rev1")),
                ("from", s("lead")),
                ("seq", n(1)),
                ("delivery_state", s("FAILED")),
                ("wake_failed", JsonValue::Bool(true)),
            ],
        ),
    );
    state.store.put(
        "tasks",
        record(
            "t1",
            &[
                ("projectId", s("p")),
                ("state", s("REPORTED")),
                ("assignee", s("w1")),
                ("reviewerAgentId", s("rev1")),
                ("reviewRequestMessageId", s("r1")),
            ],
        ),
    );
    state.store.put(
        "runs",
        record(
            "run1",
            &[
                ("requestMessageId", s("r1")),
                ("status", s("interrupted")),
                ("runId", s("run1")),
                ("agentId", s("rev1")),
                ("taskId", s("t1")),
            ],
        ),
    );
    seed_request(&state, "r1", "rev1", false);
    let runner = goeson_runner(&state);
    for collection in ["messages", "runs", "turn-retries"] {
        state.store.fail_batches_touching(collection);
        assert!(super::watch::redrive_goeson(&runner, "p", 5000).is_err());
        assert_eq!(
            state.store.get_rec("messages", "r1").unwrap().fields["delivery_state"],
            s("FAILED")
        );
        assert_eq!(
            state.store.get_rec("runs", "run1").unwrap().fields["status"],
            s("interrupted")
        );
        assert_eq!(
            state.store.get_rec("turn-retries", "r1").unwrap().version,
            1
        );
        state.store.heal_batches();
    }
    state.store.fail_list_for("runs");
    assert!(super::watch::redrive_goeson(&runner, "p", 5000).is_err());
    state.store.restore_list("runs");
    super::watch::redrive_goeson(&runner, "p", 5_000).unwrap();
    let message = state.store.get_rec(COLL_MESSAGES, "r1").unwrap();
    assert_eq!(message.fields.get("delivery_state"), Some(&s("QUEUED")));
    let run = state.store.get_rec("runs", "run1").unwrap();
    assert_eq!(
        run.fields.get("status"),
        Some(&s("queued")),
        "the review binding needs its run queued in the same step"
    );
}

#[test]
fn stopped_episode_starts_again_on_a_new_leader_word() {
    use crate::runner_svc::daemon::daemon_timer_fakes::{MemState, MemStore};
    let state = std::sync::Arc::new(MemState {
        store: MemStore::default(),
    });
    let s = |value: &str| JsonValue::String(value.into());
    let n = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let record = |id: &str, pairs: &[(&str, JsonValue)]| StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    };
    state.store.put(
        COLL_MESSAGES,
        record(
            "m1",
            &[
                ("project_id", s("p")),
                ("task_id", s("t1")),
                ("to", s("w1")),
                ("from", s("lead")),
                ("seq", n(1)),
                ("delivery_state", s("FAILED")),
                ("wake_failed", JsonValue::Bool(true)),
            ],
        ),
    );
    state.store.put(
        "tasks",
        record(
            "t1",
            &[
                ("projectId", s("p")),
                ("state", s("ASSIGNED")),
                ("assignee", s("w1")),
            ],
        ),
    );
    seed_request(&state, "m1", "w1", true);
    let runner = goeson_runner(&state);
    // No new word: it stays stopped.
    super::watch::redrive_goeson(&runner, "p", 10_000).unwrap();
    let episode = state
        .store
        .get_rec(wefton_messages::turn_count::RETRIES_COLLECTION, "m1")
        .unwrap();
    assert_eq!(episode.fields.get("state"), Some(&s("stopped")));
    // A newer word from a person reopens it at one, due in 10 s.
    state.store.put(
        COLL_MESSAGES,
        record(
            "m9",
            &[
                ("project_id", s("p")),
                ("task_id", s("t1")),
                ("to", s("w1")),
                ("from", s("human:op")),
                ("seq", n(9)),
                ("delivery_state", s("QUEUED")),
            ],
        ),
    );
    super::watch::redrive_goeson(&runner, "p", 10_000).unwrap();
    let episode = state
        .store
        .get_rec(wefton_messages::turn_count::RETRIES_COLLECTION, "m1")
        .unwrap();
    assert_eq!(episode.fields.get("state"), Some(&s("waits")));
    assert_eq!(
        episode.fields.get("tries"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    super::watch::redrive_goeson(&runner, "p", 20_000).unwrap();
    let message = state.store.get_rec(COLL_MESSAGES, "m1").unwrap();
    assert_eq!(message.fields.get("delivery_state"), Some(&s("QUEUED")));
}

/// `redrive_goeson` keeps a `sign_in_required` request `Held` while
/// the vendor holder fingerprint is unchanged, and clears the hold fields and
/// queues it automatically once `wefton login <vendor>` moves the fingerprint.
#[test]
fn redrive_goeson_holds_sign_in_required_until_fingerprint_moves() {
    use crate::runner_svc::daemon::daemon_timer_fakes::{MemState, MemStore};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let state = std::sync::Arc::new(MemState {
        store: MemStore::default(),
    });
    let s = |value: &str| JsonValue::String(value.into());
    let n = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    let record = |id: &str, pairs: &[(&str, JsonValue)]| StoredRecord {
        id: id.into(),
        version: 1,
        fields: pairs
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    };
    state.store.put(
        COLL_MESSAGES,
        record(
            "m1",
            &[
                ("project_id", s("p")),
                ("task_id", s("t1")),
                ("to", s("w1")),
                ("from", s("lead")),
                ("seq", n(1)),
                ("delivery_state", s("QUEUED")),
                ("request_state", s("Held")),
                ("request_hold_cause", s("sign_in_required")),
                ("loginAuthFp", s("fp-old")),
                ("loginAuthRuntime", s("openai.codex")),
                ("loginForcedSpent", JsonValue::Bool(true)),
                ("loginAttemptFp", s("fp-old")),
            ],
        ),
    );
    state.store.put(
        "tasks",
        record(
            "t1",
            &[
                ("projectId", s("p")),
                ("state", s("ASSIGNED")),
                ("assignee", s("w1")),
            ],
        ),
    );
    seed_request(&state, "m1", "w1", false);
    state.store.put(
        COLL_AGENTS,
        record(
            "w1",
            &[
                ("projectId", s("p")),
                ("runtimePluginId", s("openai.codex")),
            ],
        ),
    );
    {
        use wefton_contracts::request::{COLLECTION, Hold, State};
        let mut row = wefton_feature_ports::request::load(&state.store, "m1")
            .unwrap()
            .unwrap();
        row.state = State::Held;
        row.hold = Some(Hold {
            cause: "sign_in_required".into(),
            until_ms: None,
        });
        row.next_ms = None;
        let rec = StoredRecord {
            id: "m1".into(),
            version: 1,
            fields: wefton_feature_ports::request::encode(&row).unwrap().fields,
        };
        state.store.put(COLLECTION, rec);
    }
    let step = Arc::new(AtomicUsize::new(0));
    let runner = crate::runner_svc::with_sign_in_fingerprint(
        goeson_runner(&state),
        Arc::new({
            let step = Arc::clone(&step);
            move |rt| {
                assert_eq!(rt, "openai.codex");
                Some(if step.load(Ordering::SeqCst) == 0 {
                    "fp-old".to_owned()
                } else {
                    "fp-new".to_owned()
                })
            }
        }),
    );
    // Fingerprint unchanged: MUST remain Held.
    super::watch::redrive_goeson(&runner, "p", 10_000).unwrap();
    let held_row = wefton_feature_ports::request::load(&state.store, "m1")
        .unwrap()
        .unwrap();
    assert_eq!(held_row.state, wefton_contracts::request::State::Held);
    assert_eq!(
        held_row.hold.as_ref().map(|h| h.cause.as_str()),
        Some("sign_in_required")
    );
    let held = state.store.get_rec(COLL_MESSAGES, "m1").unwrap();
    assert_eq!(
        held.fields.get("loginForcedSpent"),
        Some(&JsonValue::Bool(true))
    );

    // Person runs `wefton login codex`: fingerprint moves to fp-new.
    step.store(1, Ordering::SeqCst);
    super::watch::redrive_goeson(&runner, "p", 11_000).unwrap();
    let resumed_row = wefton_feature_ports::request::load(&state.store, "m1")
        .unwrap()
        .unwrap();
    assert_eq!(resumed_row.state, wefton_contracts::request::State::Queued);
    assert_eq!(resumed_row.hold, None);
    let resumed = state.store.get_rec(COLL_MESSAGES, "m1").unwrap();
    assert_eq!(resumed.fields.get("loginForcedSpent"), None);
    assert_eq!(resumed.fields.get("loginAuthFp"), None);
}

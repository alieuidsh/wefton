#[allow(unused_macros)]
macro_rules! close_tests {
    () => {
        use super::*;
        use std::time::{Duration, SystemTime};
        use wefton_contracts::platform_records::*;
        use wefton_contracts::platform_tree_records::*;
        use wefton_execution_ports::process::ProcessPort;

        pub(super) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
            static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        fn fixture(descendant: bool) -> (NativeTreeSupervisor, TreeCloseRequest) {
            let scope = PlatformScope {
                os: "linux".into(),
                user_identity: "u".into(),
                data_dir_identity: "d".into(),
                project_id: None,
            };
            let d = PlatformDeadline {
                operation_id: "operation".into(),
                phase: "close".into(),
                remaining_ms: 3000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            };
            let spawn = wefton_execution_ports::process::ProcessSpawnRequest {
                controls: wefton_execution_ports::process::SpawnControls::none(),
                command: if descendant { "/bin/sh" } else { "/bin/sleep" }.into(),
                argv: if descendant {
                    vec!["-c".into(), "sleep 30 & echo ready; wait".into()]
                } else {
                    vec!["30".into()]
                },
                cwd: std::env::temp_dir(),
                environment: Default::default(),
                deadline: d.clone(),
            };
            let mut child = crate::process_group::spawn_group_leader(&spawn).unwrap();
            if descendant {
                use std::io::BufRead;
                let mut reader = std::io::BufReader::new(child.take_stdout().unwrap());
                let mut ready = String::new();
                reader.read_line(&mut ready).unwrap();
                assert_eq!(ready, "ready\n");
            }
            let pid = child.id_for_words();
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            let start = stat
                .rsplit_once(')')
                .unwrap()
                .1
                .split_whitespace()
                .nth(19)
                .unwrap()
                .to_string();
            let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .unwrap()
                .trim()
                .to_string();
            let tree = ProcessTreeIdentity {
                interface_revision: "v".into(),
                schema_version: 1,
                request_id: "spawn".into(),
                scope: scope.clone(),
                reason_code: "spawn".into(),
                tree_id: format!("tree-{pid}"),
                work_identity_ref: "work".into(),
                owner_epoch: 1,
                boot_identity: boot,
                root_pid: pid,
                root_start_identity: start,
                supervision_ref: format!("group-{pid}"),
                supervision_mechanism: SupervisionMechanism::ProcessGroup,
                assignment_status: AssignmentStatus::Verified,
                mechanism_evidence_ref: "e".into(),
                lifecycle_claim_ref: "c".into(),
                backend_invocation_id: "b".into(),
                launch_version_ref: "v".into(),
                created_at: SystemTime::UNIX_EPOCH,
                last_verified_at: SystemTime::UNIX_EPOCH,
            };
            retain_tree(
                tree.clone(),
                child,
                None,
                std::time::Instant::now() + Duration::from_secs(60),
                std::time::Instant::now,
            )
            .unwrap();
            let request = TreeCloseRequest {
                interface_revision: "v".into(),
                schema_version: 1,
                request_id: "close".into(),
                scope,
                reason_code: "close".into(),
                tree,
                mode: TreeCloseMode::Cancel,
                reason: "test".into(),
                deadline: d,
                cancel_ref: String::new(),
            };
            (native_tree_supervisor(false), request)
        }
        fn expected(r: &TreeCloseRequest, status: TreeCloseStatus) -> TreeCloseResult {
            let verified = status == TreeCloseStatus::VerifiedDead;
            TreeCloseResult {
                interface_revision: r.interface_revision.clone(),
                schema_version: r.schema_version,
                request_id: r.request_id.clone(),
                scope: r.scope.clone(),
                reason_code: r.reason_code.clone(),
                status,
                tree_id: r.tree.tree_id.clone(),
                verified_scopes: if verified {
                    vec![r.tree.supervision_ref.clone()]
                } else {
                    vec![]
                },
                unconfirmed_scopes: if verified {
                    vec![]
                } else {
                    vec![r.tree.supervision_ref.clone()]
                },
                exit_code: None,
                signal: if verified {
                    Some("SIGKILL".into())
                } else {
                    None
                },
                pending_operation_id: None,
            }
        }
        #[test]
        fn owned_descendant_is_closed_and_activity_observed() {
            let _test_guard = test_lock();
            let (supervisor, request) = fixture(true);
            let end = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                let sample = supervisor.sample_activity(&request.tree).unwrap();
                if sample.names == vec!["sleep".to_string()] {
                    let members = supervisor.sample_process_members(&request.tree).unwrap();
                    assert!(
                        members
                            .iter()
                            .any(|(pid, name)| *pid != request.tree.root_pid && name == "sleep")
                    );
                    assert_eq!(
                        sample,
                        wefton_contracts::activity_event::ProcessActivitySample {
                            has_children: true,
                            names: vec!["sleep".into()]
                        }
                    );
                    break;
                }
                assert!(std::time::Instant::now() < end);
                std::thread::yield_now();
            }
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
            assert_eq!(
                crate::process_group::live_descendants(&request.tree),
                Ok(vec![])
            );
        }
        #[test]
        fn mismatched_identity_never_signals() {
            let _test_guard = test_lock();
            let (supervisor, request) = fixture(false);
            let mut mismatch = request.clone();
            mismatch.tree.root_start_identity.push('0');
            let liveness = TreeLivenessRequest {
                interface_revision: mismatch.interface_revision.clone(),
                schema_version: mismatch.schema_version,
                request_id: mismatch.request_id.clone(),
                scope: mismatch.scope.clone(),
                reason_code: mismatch.reason_code.clone(),
                tree: mismatch.tree.clone(),
                fresh: true,
                deadline: mismatch.deadline.clone(),
            };
            assert_eq!(
                supervisor.check_fresh_identity(&liveness),
                Ok(TreeLivenessResult {
                    interface_revision: liveness.interface_revision.clone(),
                    schema_version: liveness.schema_version,
                    request_id: liveness.request_id.clone(),
                    scope: liveness.scope.clone(),
                    reason_code: liveness.reason_code.clone(),
                    status: TreeLivenessStatus::IdentityMismatch,
                    evidence: vec![],
                    cause: None
                })
            );
            let mut refused = expected(&mismatch, TreeCloseStatus::Refused);
            refused.pending_operation_id = None;
            assert_eq!(supervisor.close_tree(&mismatch), Ok(refused));
            assert_eq!(
                crate::process_group::live_descendants(&request.tree),
                Ok(vec![request.tree.root_pid])
            );
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
        }
        #[test]
        fn stale_retained_identity_is_not_signalled() {
            let _test_guard = test_lock();
            let (supervisor, request) = fixture(false);
            let slot = lookup(&request.tree).unwrap();
            let mut stale = request.clone();
            stale.tree.root_start_identity.push('0');
            slot.lock().unwrap().0 = stale.tree.clone();
            assert_eq!(
                supervisor.close_tree(&stale),
                Ok(expected(&stale, TreeCloseStatus::CleanupUnconfirmed))
            );
            assert_eq!(
                crate::process_group::live_descendants(&request.tree),
                Ok(vec![request.tree.root_pid])
            );
            slot.lock().unwrap().0 = request.tree.clone();
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
        }
        #[test]
        fn close_waits_for_contended_ownership_registry() {
            let _test_guard = test_lock();
            let (supervisor, request) = fixture(false);
            let registry = owned().lock().unwrap();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let worker_request = request.clone();
            let worker = std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                done_tx
                    .send(supervisor.close_tree(&worker_request).unwrap())
                    .unwrap();
            });
            started_rx.recv().unwrap();
            let early = done_rx.recv_timeout(Duration::from_millis(100)).ok();
            drop(registry);
            let result =
                early.unwrap_or_else(|| done_rx.recv_timeout(Duration::from_secs(60)).unwrap());
            worker.join().unwrap();
            if result.status != TreeCloseStatus::VerifiedDead {
                native_tree_supervisor(false).close_tree(&request).unwrap();
            }
            assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
        }
        #[test]
        fn completed_entry_removed_after_registry_contention() {
            let _test_guard = test_lock();
            let (base, mut request) = fixture(false);
            let (supervisor, cancel) = base.for_cancellation_run().unwrap();
            request.cancel_ref = cancel.reference().into();
            request.mode = TreeCloseMode::Drain;
            let slot = lookup(&request.tree).unwrap();
            let close_request = request.clone();
            let worker = std::thread::spawn(move || supervisor.close_tree(&close_request));
            let limit = std::time::Instant::now() + Duration::from_secs(60);
            while slot.try_lock().is_ok() {
                assert!(std::time::Instant::now() < limit);
                std::thread::yield_now();
            }
            let map = owned().lock().unwrap();
            cancel.cancel();
            let limit = std::time::Instant::now() + Duration::from_secs(60);
            while std::path::Path::new(&format!("/proc/{}", request.tree.root_pid)).exists() {
                assert!(std::time::Instant::now() < limit);
                std::thread::yield_now();
            }
            assert_eq!(
                worker.join().unwrap(),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
            drop(map);
            let limit = std::time::Instant::now() + Duration::from_secs(60);
            while lookup(&request.tree).is_some() {
                assert!(std::time::Instant::now() < limit);
                std::thread::yield_now();
            }
            assert!(lookup(&request.tree).is_none());
            let limit = std::time::Instant::now() + Duration::from_secs(60);
            while owned().lock().unwrap().contains_key(&request.tree.tree_id) {
                assert!(std::time::Instant::now() < limit);
                std::thread::yield_now();
            }
            assert!(!owned().lock().unwrap().contains_key(&request.tree.tree_id));
        }
        #[test]
        fn deadline_retains_uncertainty_then_confirms_death() {
            let _test_guard = test_lock();
            let (supervisor, request) = fixture(false);
            let mut expired = request.clone();
            expired.deadline.remaining_ms = 0;
            assert_eq!(
                supervisor.close_tree(&expired),
                Ok(expected(&expired, TreeCloseStatus::CleanupUnconfirmed))
            );
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
        }
        /// The limit is for waiting: a tree that has ended is closed and
        /// reaped, however late the look comes.
        #[test]
        fn a_close_after_its_limit_still_reaps_an_ended_tree() {
            let _test_guard = test_lock();
            for mode in [TreeCloseMode::Drain, TreeCloseMode::Cancel] {
                let (supervisor, mut request) = fixture(false);
                let root = request.tree.root_pid;
                lookup(&request.tree)
                    .unwrap()
                    .lock()
                    .unwrap()
                    .1
                    .kill()
                    .unwrap();
                while supervisor.process_zombie(root) != Ok(true) {
                    std::thread::yield_now();
                }
                request.mode = mode;
                request.deadline.remaining_ms = 0;
                let result = supervisor.close_tree(&request).unwrap();
                assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
                assert!(!std::path::Path::new(&format!("/proc/{root}")).exists());
            }
        }
        /// A caller that gives up leaves the tree to somebody: a cancelled
        /// one is ended and reaped, a drained one only once it has ended.
        #[test]
        fn a_tree_nobody_closes_again_is_reaped() {
            let _test_guard = test_lock();
            let there = |pid: u32| std::path::Path::new(&format!("/proc/{pid}")).exists();
            let give_up = |mode| {
                let (supervisor, mut request) = fixture(true);
                request.mode = mode;
                request.deadline.remaining_ms = 0;
                let result = supervisor.close_tree(&request).unwrap();
                assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
                request
            };
            let cancelled = give_up(TreeCloseMode::Cancel);
            let drained = give_up(TreeCloseMode::Drain);
            let limit = std::time::Instant::now() + Duration::from_secs(60);
            while there(cancelled.tree.root_pid) || lookup(&cancelled.tree).is_some() {
                assert!(std::time::Instant::now() < limit);
                std::thread::sleep(Duration::from_millis(20));
            }
            // Two tries later the drained tree runs on: each further
            // close still declines to end a drained tree, and both
            // members are still live afterwards.
            for _ in 0..2 {
                let again = native_tree_supervisor(false).close_tree(&drained).unwrap();
                assert_eq!(again.status, TreeCloseStatus::CleanupUnconfirmed);
            }
            assert_eq!(
                crate::process_group::live_descendants(&drained.tree).map(|live| live.len()),
                Ok(2)
            );
            let mut end = drained.clone();
            end.mode = TreeCloseMode::Cancel;
            end.deadline.remaining_ms = 3000;
            native_tree_supervisor(false).close_tree(&end).unwrap();
            assert!(!there(drained.tree.root_pid));
        }
        #[test]
        fn drain_uses_single_cleanup_deadline() {
            let _test_guard = test_lock();
            let (supervisor, mut request) = fixture(false);
            request.mode = TreeCloseMode::Drain;
            request.deadline.remaining_ms = 150;
            let start = std::time::Instant::now();
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::CleanupUnconfirmed))
            );
            assert!(start.elapsed() < Duration::from_secs(60));
            request.mode = TreeCloseMode::Cancel;
            request.deadline.remaining_ms = 3000;
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
        }
        #[test]
        fn sticky_cancel_interrupts_drain() {
            let _test_guard = test_lock();
            let (base, mut request) = fixture(false);
            let (supervisor, cancel) = base.for_cancellation_run().unwrap();
            request.cancel_ref = cancel.reference().into();
            request.mode = TreeCloseMode::Drain;
            let slot = lookup(&request.tree).unwrap();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (waited_tx, waited_rx) = std::sync::mpsc::channel();
            *DRAIN_WAITED.lock().unwrap() = Some(waited_tx);
            let signal = cancel.clone();
            let thread = std::thread::spawn(move || {
                let limit = std::time::Instant::now() + Duration::from_secs(60);
                while slot.try_lock().is_ok() {
                    assert!(std::time::Instant::now() < limit);
                    std::thread::yield_now();
                }
                waited_rx.recv_timeout(Duration::from_secs(60)).unwrap();
                started_tx.send(std::time::Instant::now()).unwrap();
                signal.cancel();
            });
            assert_eq!(
                supervisor.close_tree(&request),
                Ok(expected(&request, TreeCloseStatus::VerifiedDead))
            );
            let cancelled_at = started_rx.recv().unwrap();
            assert!(cancelled_at.elapsed() < Duration::from_secs(60));
            thread.join().unwrap();
            assert_eq!(
                supervisor.cancellation_requested(cancel.reference()),
                Ok(true)
            );
            assert_eq!(
                supervisor.cancellation_requested(cancel.reference()),
                Ok(true)
            );
        }
        #[test]
        fn crprocess_04_scope_alias() {
            let _test_guard = test_lock();
            let (supervisor, mut request) = fixture(false);
            let slot = lookup(&request.tree).unwrap();
            let real_ref = format!(
                "process-group:{}:{}:{}",
                request.tree.boot_identity, request.tree.root_pid, request.tree.root_start_identity
            );
            request.tree.supervision_ref = real_ref.clone();
            slot.lock().unwrap().0.supervision_ref = real_ref;
            let mut alias = request.clone();
            alias.scope.project_id = Some("project-foreign-b".into());
            alias.tree.scope = alias.scope.clone();
            alias.tree.tree_id.push_str("-alias");
            alias.tree.owner_epoch += 1;
            let liveness = TreeLivenessRequest {
                interface_revision: alias.interface_revision.clone(),
                schema_version: alias.schema_version,
                request_id: alias.request_id.clone(),
                scope: alias.scope.clone(),
                reason_code: alias.reason_code.clone(),
                tree: alias.tree.clone(),
                fresh: true,
                deadline: alias.deadline.clone(),
            };
            let live = supervisor.check_fresh_identity(&liveness).unwrap();
            let attempt = supervisor.close_tree(&alias).unwrap();
            let slot_guard = slot.lock().unwrap();
            let live_slot_busy = supervisor.check_fresh_identity(&liveness).unwrap();
            let close_slot_busy = supervisor.close_tree(&alias).unwrap();
            drop(slot_guard);
            // The registry is waited for until the deadline: keep it short, so
            // holding it here does not starve other tests.
            let mut brief = liveness.clone();
            brief.deadline.remaining_ms = 100;
            let map_guard = owned().lock().unwrap();
            let live_map_busy = supervisor.check_fresh_identity(&brief).unwrap();
            drop(map_guard);
            let root_still_alive = crate::process_group::live_descendants(&request.tree)
                == Ok(vec![request.tree.root_pid]);
            let cleanup = supervisor.close_tree(&request).unwrap();
            assert_eq!(live_slot_busy.status, TreeLivenessStatus::Unconfirmed);
            assert!(live_slot_busy.evidence.is_empty());
            assert_eq!(close_slot_busy.status, TreeCloseStatus::CleanupUnconfirmed);
            assert_eq!(live_map_busy.status, TreeLivenessStatus::Unconfirmed);
            assert!(live_map_busy.evidence.is_empty());
            assert_ne!(
                live.status,
                TreeLivenessStatus::AliveMatch,
                "foreign alias must not attest liveness"
            );
            assert!(
                live.evidence.is_empty(),
                "foreign alias must yield empty evidence"
            );
            assert_eq!(
                attempt.status,
                TreeCloseStatus::Refused,
                "foreign alias must be refused"
            );
            assert!(
                root_still_alive,
                "original project-A helper must survive foreign alias close"
            );
            assert_eq!(cleanup.status, TreeCloseStatus::VerifiedDead);
        }
    };
}

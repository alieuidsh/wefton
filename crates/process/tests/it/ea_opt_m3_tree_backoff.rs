#[allow(unused_macros)]
macro_rules! opt_m3_tree_backoff_tests {
    () => {
        use super::*;
        use std::time::{Duration, Instant, SystemTime};
        use wefton_contracts::platform_records::*;
        use wefton_contracts::platform_tree_records::*;
        use wefton_execution_ports::process::ProcessPort;

        fn opt_m3_fixture(descendant: bool) -> (NativeTreeSupervisor, TreeCloseRequest) {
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

        fn opt_m3_wait_contended(tree: &ProcessTreeIdentity) {
            let probe = lookup(tree).unwrap();
            let limit = Instant::now() + Duration::from_secs(60);
            while probe.try_lock().is_ok() {
                assert!(Instant::now() < limit, "holder never took the slot");
                std::thread::yield_now();
            }
        }

        #[test]
        fn opt_m3_tree_lock_backoff() {
            let _test_guard = super::close_tests::test_lock();

            let (supervisor, base_request) = opt_m3_fixture(false);
            let slot = lookup(&base_request.tree).unwrap();
            let holder = std::thread::spawn(move || {
                let _guard = slot.lock().unwrap();
                std::thread::sleep(Duration::from_millis(500));
            });
            opt_m3_wait_contended(&base_request.tree);
            let mut request = base_request;
            request.deadline.remaining_ms = 8000;
            wefton_foundation::bounded_backoff::test_reset_sleep_wakeups();
            let result = supervisor.close_tree(&request).unwrap();
            holder.join().unwrap();
            let wakeups = wefton_foundation::bounded_backoff::test_sleep_wakeups();
            assert!(
                (1..=15).contains(&wakeups),
                "expected 1..=15 wakeups during 500 ms contention, saw {wakeups}"
            );
            assert_eq!(result.status, TreeCloseStatus::VerifiedDead);

            let (supervisor, base_request) = opt_m3_fixture(false);
            let slot = lookup(&base_request.tree).unwrap();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || {
                let _guard = slot.lock().unwrap();
                release_rx.recv().unwrap();
            });
            opt_m3_wait_contended(&base_request.tree);
            let mut request = base_request;
            request.deadline.remaining_ms = 300;
            let result = supervisor.close_tree(&request).unwrap();
            assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
            release_tx.send(()).unwrap();
            holder.join().unwrap();

            let mut retry = request;
            retry.deadline.remaining_ms = 8000;
            let result = supervisor.close_tree(&retry).unwrap();
            assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
        }
    };
}

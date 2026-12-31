#[allow(unused_macros)]
macro_rules! spawn_close_tests {
    () => {
        use super::*;
        use std::time::{Duration, Instant};
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_contracts::platform_tree_records::{
            TreeCloseMode, TreeCloseRequest, TreeCloseStatus,
        };
        use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
        fn deadline() -> PlatformDeadline {
            PlatformDeadline {
                operation_id: "test".into(),
                phase: "test".into(),
                remaining_ms: 3000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            }
        }
        fn spawn_request() -> ProcessSpawnRequest {
            ProcessSpawnRequest {
                controls: wefton_execution_ports::process::SpawnControls::none(),
                command: "/bin/sleep".into(),
                argv: vec!["30".into()],
                cwd: std::env::temp_dir(),
                environment: Default::default(),
                deadline: deadline(),
            }
        }
        #[test]
        fn production_spawn_is_closed_and_removed() {
            let _test_guard = super::close_tests::test_lock();
            let supervisor = native_tree_supervisor(false);
            let tree = supervisor.spawn_detached(&spawn_request()).unwrap();
            assert!(owns_tree(&tree));
            let request = TreeCloseRequest {
                interface_revision: tree.interface_revision.clone(),
                schema_version: tree.schema_version,
                request_id: "close".into(),
                scope: tree.scope.clone(),
                reason_code: "close".into(),
                tree: tree.clone(),
                mode: TreeCloseMode::Cancel,
                reason: "test".into(),
                deadline: deadline(),
                cancel_ref: String::new(),
            };
            assert_eq!(
                supervisor.close_tree(&request).unwrap().status,
                TreeCloseStatus::VerifiedDead
            );
            let end = Instant::now() + Duration::from_secs(60);
            while owned().lock().unwrap().contains_key(&tree.tree_id) {
                assert!(Instant::now() < end);
                std::thread::yield_now();
            }
            assert!(lookup(&tree).is_none());
        }
        #[test]
        fn contended_insertion_returns_child_for_cleanup() {
            let _test_guard = super::close_tests::test_lock();
            let end = Instant::now() + Duration::from_secs(60);
            let child =
                crate::process_group::spawn_group_leader_with_stdio(&spawn_request(), false, end)
                    .unwrap();
            let pid = child.id_for_words();
            let tree = super::identity::identity(
                "boot",
                pid,
                "1",
                0,
                999,
                std::time::SystemTime::UNIX_EPOCH,
            );
            let guard = owned().lock().unwrap();
            let reads = std::cell::Cell::new(0);
            let mut child = retain_tree(tree.clone(), child, None, end, || {
                reads.set(reads.get() + 1);
                if reads.get() == 1 {
                    end - Duration::from_secs(1)
                } else {
                    end
                }
            })
            .unwrap_err();
            assert!(reads.get() > 0);
            assert!(!guard.contains_key(&tree.tree_id));
            drop(guard);
            assert!(
                crate::process_group::close_group(
                    &mut child,
                    TreeCloseMode::Cancel,
                    Instant::now() + Duration::from_secs(60)
                )
                .is_ok()
            );
            assert!(lookup(&tree).is_none());
        }
        #[test]
        fn crprocess_04_double_close() {
            let _test_guard = super::close_tests::test_lock();
            struct ResetHook;
            impl Drop for ResetHook {
                fn drop(&mut self) {
                    *BEFORE_SLOT_LOCK.lock().unwrap() = None;
                }
            }
            let _reset = ResetHook;
            let supervisor = native_tree_supervisor(false);
            let tree = supervisor.spawn_detached(&spawn_request()).unwrap();
            let request = TreeCloseRequest {
                interface_revision: tree.interface_revision.clone(),
                schema_version: tree.schema_version,
                request_id: "close-double".into(),
                scope: tree.scope.clone(),
                reason_code: "close".into(),
                tree: tree.clone(),
                mode: TreeCloseMode::Cancel,
                reason: "test".into(),
                deadline: deadline(),
                cancel_ref: String::new(),
            };
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let first_done =
                std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let b = barrier.clone();
            let fd = first_done.clone();
            let c = calls.clone();
            *BEFORE_SLOT_LOCK.lock().unwrap() = Some(std::sync::Arc::new(Box::new(move || {
                let idx = c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                b.wait();
                if idx == 1 {
                    let (lock, cv) = &*fd;
                    let mut done = lock.lock().unwrap();
                    while !*done {
                        done = cv.wait(done).unwrap();
                    }
                }
            })));
            // Either thread may arrive second at the hook and wait; whichever close
            // finishes first must release it, so both closers mark completion.
            // (Marking only one thread's completion deadlocks when arrival order
            // puts the waiter on the marking thread.)
            let finish =
                |supervisor: NativeTreeSupervisor,
                 request: TreeCloseRequest,
                 done: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>| {
                    let res = supervisor.close_tree(&request).unwrap();
                    let (lock, cv) = &*done;
                    *lock.lock().unwrap() = true;
                    cv.notify_all();
                    res
                };
            let s1 = supervisor.clone();
            let r1 = request.clone();
            let fd1 = first_done.clone();
            let t1 = std::thread::spawn(move || finish(s1, r1, fd1));
            let s2 = supervisor.clone();
            let r2 = request.clone();
            let fd2 = first_done.clone();
            let t2 = std::thread::spawn(move || finish(s2, r2, fd2));
            let res1 = t1.join().unwrap();
            let res2 = t2.join().unwrap();
            *BEFORE_SLOT_LOCK.lock().unwrap() = None;
            let conclusive = |status: &TreeCloseStatus| {
                matches!(
                    status,
                    TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
                )
            };
            assert!(
                conclusive(&res1.status),
                "first close status: {:?}",
                res1.status
            );
            assert!(
                conclusive(&res2.status),
                "second concurrent close on same incarnation disagreed: {:?}",
                res2.status
            );
            let mut stale = request.clone();
            stale.tree.root_start_identity.push('9');
            let stale_res = supervisor.close_tree(&stale).unwrap();
            assert!(
                !conclusive(&stale_res.status),
                "changed identity must not receive stale death confirmation: {:?}",
                stale_res.status
            );
        }
    };
}

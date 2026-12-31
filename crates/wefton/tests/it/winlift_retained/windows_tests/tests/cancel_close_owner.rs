//! Cancel and spawn failures, verified close, and owner helpers.
use super::super::super::*;
use super::{
    drain_capped_thread, fixture_program, liveness_of, mirror_tag, owner_helper_request, pass,
    recv_drain, refusal_reason, require_live, started, test_deadline, wait_deadline, wait_program,
};
use std::io::{Read, Write};
use std::time::{Duration, Instant};
use wefton_contracts::platform_tree_records::TreeLivenessStatus;

mod tests {
    use super::*;
    #[test]
    fn winlift_cancel_or_spawn_failure() {
        let root = scratch_root("cancel");
        let root_str = root.to_string_lossy().into_owned();

        let cancelled_request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-cancel-1",
            "attempt-winlift-cancel-1",
        );
        let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
        let fired = Arc::new(AtomicBool::new(true));
        let fired_port = supervisor
            .with_launch_cancellation(&cancelled_request.cancel_ref, fired)
            .expect("scoped port");
        let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
            Arc::new(FakeOwner {
                work: cancelled_request.work.clone(),
                lease_id: cancelled_request.lease.lease_id.clone(),
            });
        let refused =
            match wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory::default()
                .bind(&cancelled_request, owner, fired_port)
            {
                Err(error) => error,
                Ok(_) => panic!("cancelled bind must refuse"),
            };
        assert_eq!(refused.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&refused), "retained_bind_cancelled");

        let late_request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-cancel-2",
            "attempt-winlift-cancel-2",
        );
        let late_flag = Arc::new(AtomicBool::new(false));
        let late_port = supervisor
            .with_launch_cancellation(&late_request.cancel_ref, late_flag.clone())
            .expect("scoped port");
        let late_owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
            Arc::new(FakeOwner {
                work: late_request.work.clone(),
                lease_id: late_request.lease.lease_id.clone(),
            });
        let late = wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory::default()
            .bind_concrete(&late_request, late_owner, late_port)
            .expect("bind before cancel");
        late_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        match spawn_backend(&late, &late_request) {
            BackendLaunchResult::Refused(error) => {
                assert_eq!(refusal_reason(&error), "retained_spawn_cancelled")
            }
            _ => panic!("spawn after cancel must refuse without launching"),
        }
        match spawn_backend(&late, &late_request) {
            BackendLaunchResult::Refused(error) => {
                assert_eq!(refusal_reason(&error), "retained_bind_released")
            }
            _ => panic!("retry after a failed start must refuse"),
        }
        assert!(
            wefton_isolation_backends::win_mxc_os::no_leftovers(&mirror_tag(
                "req-winlift-cancel-2"
            )),
            "a cancelled start leaves no profile"
        );

        let missing = "C:\\definitely\\not\\here\\winlift-nope.exe".to_string();
        assert!(!std::path::Path::new(&missing).exists());
        let bad_request = catalog_request(
            &missing,
            &root_str,
            "req-winlift-cancel-3",
            "attempt-winlift-cancel-3",
        );
        let bad_backend = bind_request(&bad_request, false);
        match spawn_backend(&bad_backend, &bad_request) {
            BackendLaunchResult::Refused(error) => {
                assert_eq!(refusal_reason(&error), "spawn_executable_unavailable")
            }
            _ => panic!("missing executable must refuse without a synthetic start"),
        }
        assert!(
            wefton_isolation_backends::win_mxc_os::no_leftovers(&mirror_tag(
                "req-winlift-cancel-3"
            )),
            "a failed start cleans up the profile and Job"
        );

        let bound_request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-cancel-4",
            "attempt-winlift-cancel-4",
        );
        let bound_backend = bind_request(&bound_request, false);
        let mut forged = bound_request.clone();
        forged.lease.lease_id = "lease-forged".to_string();
        match spawn_backend(&bound_backend, &forged) {
            BackendLaunchResult::Refused(error) => {
                assert_eq!(refusal_reason(&error), "retained_spawn_lease_mismatch")
            }
            _ => panic!("a mutated binding must refuse without launching"),
        }
        let intact = match spawn_backend(&bound_backend, &bound_request) {
            BackendLaunchResult::Started(started) => *started,
            BackendLaunchResult::Refused(error) => {
                panic!(
                    "the intact binding still starts: {}",
                    refusal_reason(&error)
                )
            }
            _ => panic!("no synthetic start"),
        };
        let intact_tree = intact.tree.clone();
        let intact_snapshot = bound_backend
            .job_snapshot(&bound_request, &intact_tree)
            .expect("snapshot the intact turn");
        assert_eq!(intact_snapshot.limits.max_active_processes, 32);
        bound_backend
            .stop(&bound_request, &intact_tree)
            .expect("stop the intact turn");
        bound_backend
            .close(&bound_request, &intact_tree)
            .expect("close the intact turn");

        let mut exhausted = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-cancel-5",
            "attempt-winlift-cancel-5",
        );
        exhausted.deadline.remaining_ms = 1;
        let exhausted_backend = bind_request(&exhausted, false);
        match spawn_backend(&exhausted_backend, &exhausted) {
            BackendLaunchResult::Refused(error) => {
                assert_eq!(refusal_reason(&error), "launch_deadline")
            }
            _ => panic!("an exhausted launch must refuse instead of publishing a start"),
        }
        let expired_tag = mirror_tag("req-winlift-cancel-5");
        assert!(
            wefton_isolation_backends::win_mxc_os::no_leftovers(&expired_tag),
            "an expired launch cleans up instead of publishing"
        );
        let ledger = wefton_isolation_backends::win_mxc_os::ledger_path_for(
            std::path::Path::new(&exhausted.scope.data_dir_identity),
            &expired_tag,
        )
        .expect("the expired launch has a valid ledger path");
        assert!(!ledger.exists(), "the expired launch leaves no ledger");
        let sid = wefton_isolation_backends::win_mxc_os::profile_sid(&expired_tag)
            .expect("derive the expired launch SID");
        let rights = wefton_isolation_backends::win_mxc_os::platform_effective_rights(&root, &sid)
            .expect("inspect expired launch rights");
        assert_eq!(rights & 2, 0, "the expired launch leaves no write grant");

        pass(
            "winlift_cancel_or_spawn_failure",
            "bind_cancelled=refused spawn_cancelled=refused retry_after_failure=refused \
             missing_executable=refused binding_mismatch=refused intact_binding=starts \
             exhausted_deadline=refused leftovers=none",
        );
    }

    #[test]
    fn winlift_close_verified() {
        let deadline = test_deadline(120);
        let root = scratch_root("close");
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-close-1",
            "attempt-winlift-close-1",
        );
        let (backend, started) = started(&request);
        let tree = started.tree.clone();
        let port = make_port(&request.cancel_ref, false);
        let creation: u64 = tree
            .root_start_identity
            .parse()
            .expect("actual creation identity");
        let child_handle =
            win32::open_limited(tree.root_pid).expect("acquire the child handle early");
        let mut child = backend
            .take_stdio(&request, &tree, &started.stdio_refs)
            .expect("take");
        require_live(deadline, "write");
        child.stdin.write_all(b"exit\r\n").expect("fixture script");
        drop(child.stdin);
        let stdout_rx = drain_capped_thread(child.stdout, 2 << 20);
        let stderr_rx = drain_capped_thread(child.stderr, 2 << 20);
        let drained = recv_drain(stdout_rx, deadline, "stdout");
        let _ = recv_drain(stderr_rx, deadline, "stderr");

        require_live(deadline, "wait");
        let exit = port.wait_exit(&tree, &wait_deadline(15_000)).expect("wait");
        assert!(exit.is_some());

        require_live(deadline, "stop");
        backend.stop(&request, &tree).expect("stop");
        assert!(
            matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::Dead
            ),
            "stop leaves an empty Job"
        );
        require_live(deadline, "close");
        let close_at = Instant::now();
        backend.close(&request, &tree).expect("verified close");
        let close_ms = close_at.elapsed().as_millis();
        backend.close(&request, &tree).expect("repeat close");
        assert!(
            matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::Unconfirmed
            ),
            "release untracks the tree"
        );
        drop(port);
        assert!(
            win32::waited_signaled(&child_handle, 10_000),
            "the already-acquired child handle signals death"
        );
        drop(child_handle);
        let reap_by = Instant::now() + Duration::from_secs(60);
        let after = loop {
            match win32::process_creation(tree.root_pid) {
                Ok(probe) => {
                    if probe.is_none_or(|at| at != creation) || Instant::now() >= reap_by {
                        break probe;
                    }
                }
                Err(failed) => {
                    if Instant::now() >= reap_by {
                        panic!("the death query failed instead of confirming absence: {failed}");
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(
            after.is_none_or(|at| at != creation),
            "the child is reaped: no same-identity process survives (after={after:?} creation={creation})"
        );
        assert!(
            wefton_isolation_backends::win_mxc_os::no_leftovers(&mirror_tag("req-winlift-close-1")),
            "verified close leaves no profile"
        );

        pass(
            "winlift_close_verified",
            &format!(
                "close_ms={close_ms} release=once untracked=yes reaped=yes leftovers=none \
                 drained_bytes={}",
                drained.bytes.len()
            ),
        );
    }

    fn owner_helper_window() {
        let job = wefton_process::win_process::create_job().expect("helper job");
        let (program, argv) = wait_program();
        println!("WINLIFT_OWNER_JOB_READY");
        std::io::stdout().flush().expect("flush ready");
        let child = wefton_process::win_process::spawn_in_job_piped(
            &job,
            &owner_helper_request(&program, argv),
        )
        .expect("helper spawn");
        let pid = wefton_process::win_process::owned_process_id(&child);
        println!("WINLIFT_OWNER_CREATED {pid}");
        std::io::stdout().flush().expect("flush created");
        let (_job, _child) = (job, child);
        std::thread::sleep(Duration::from_secs(120));
    }

    fn owner_helper_steady() {
        let job = wefton_process::win_process::create_job().expect("helper job");
        let (program, argv) = wait_program();
        let mut pids = Vec::new();
        let mut held = Vec::new();
        for _ in 0..3 {
            let child = wefton_process::win_process::spawn_in_job_piped(
                &job,
                &owner_helper_request(&program, argv.clone()),
            )
            .expect("helper spawn");
            pids.push(wefton_process::win_process::owned_process_id(&child));
            held.push(child);
        }
        let snapshot = wefton_process::win_process::job_snapshot(&job).expect("helper snapshot");
        assert!(
            snapshot.active_processes >= 3,
            "three descendants live in the Job (active={})",
            snapshot.active_processes
        );
        println!("WINLIFT_OWNER_READY {} {} {}", pids[0], pids[1], pids[2]);
        std::io::stdout().flush().expect("flush ready");
        let (_job, _held) = (job, held);
        std::thread::sleep(Duration::from_secs(120));
    }

    const CRASH_RETAINED_REQUEST: &str = "winlift-s2-crash";

    fn owner_helper_retained() {
        use std::io::BufRead as _;
        let root = scratch_root("crash-retained");
        let work = root.join("work");
        std::fs::create_dir(&work).expect("crash work root");
        let request = catalog_request(
            &fixture_program(),
            &work.to_string_lossy(),
            CRASH_RETAINED_REQUEST,
            CRASH_RETAINED_REQUEST,
        );
        let (backend, started) = started(&request);
        let tree = started.tree;
        assert_crash_record(&root, &tree);
        let mut child = backend
            .take_stdio(&request, &tree, &started.stdio_refs)
            .expect("take real retained streams before the crash");
        child
            .stdin
            .write_all(b"@echo off\r\nstart \"\" /b cmd /c \"ping -n 120 127.0.0.1 >nul\"\r\necho WINLIFT_CRASH_READY\r\n")
            .expect("write Ready handshake");
        let mut stdout = std::io::BufReader::new(child.stdout);
        let mut line = Vec::new();
        let ready = (0..32).any(|_| {
            line.clear();
            (&mut stdout)
                .take(2048)
                .read_until(b'\n', &mut line)
                .unwrap()
                != 0
                && line == b"WINLIFT_CRASH_READY\r\n"
        });
        assert!(ready, "the retained child replied");
        let members = crash_members(backend.as_ref(), &request, &tree);
        assert!(
            members.contains(&tree.root_pid),
            "the Ready peer is still owned"
        );
        println!("WINLIFT_RETAINED_DATA {}", root.display());
        print!("WINLIFT_RETAINED_READY");
        for pid in members {
            print!(" {pid}");
        }
        println!();
        std::io::stdout().flush().expect("flush retained Ready");
        let _owned = (backend, child.stdin, stdout, child.stderr);
        std::thread::sleep(Duration::from_secs(120));
    }

    #[test]
    fn winlift_owner_helper_entry() {
        match std::env::var("WINLIFT_OWNER_HELPER").as_deref() {
            Ok("crash-window") => owner_helper_window(),
            Ok("crash-steady") => owner_helper_steady(),
            Ok("crash-retained") => owner_helper_retained(),
            _ => {}
        }
    }
}

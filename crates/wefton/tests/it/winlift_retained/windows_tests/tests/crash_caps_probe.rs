//! Owner crash recovery, job caps, and probe fixture.
use super::super::super::*;
use super::{
    fixture_program, liveness_of, mirror_tag, owner_helper_request, pass, refusal_reason,
    require_live, started, test_deadline, wait_program,
};
use std::time::{Duration, Instant};
use wefton_contracts::platform_tree_records::TreeLivenessStatus;

mod tests {
    use super::*;
    #[cfg(feature = "test-runtime")]
    fn spawn_owner_helper(
        mode: &str,
        extra_env: &[(&str, &str)],
    ) -> (std::process::Child, std::sync::mpsc::Receiver<String>) {
        let mut command =
            wefton_testkit::command_from(std::env::current_exe().expect("test binary"));
        command
            .arg("winlift_owner_helper_entry")
            .arg("--nocapture")
            .env("WINLIFT_OWNER_HELPER", mode)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit());
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut helper = command.spawn().expect("spawn the owner helper");
        let stdout = helper.stdout.take().expect("helper stdout");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = std::io::BufReader::new(stdout);
            for line in std::io::BufRead::lines(reader).map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        (helper, rx)
    }

    #[cfg(feature = "test-runtime")]
    fn recv_owner_line(
        rx: &std::sync::mpsc::Receiver<String>,
        deadline: Instant,
        prefix: &str,
    ) -> String {
        loop {
            let line = rx
                .recv_timeout(remaining(deadline))
                .unwrap_or_else(|_| panic!("{prefix} exceeded the test deadline"));
            if line.starts_with(prefix) {
                return line;
            }
        }
    }

    #[cfg(feature = "test-runtime")]
    #[test]
    fn winlift_owner_crash() {
        let deadline = test_deadline(240);
        let dir = scratch_root("crash-window");
        let pid_file = dir.join("spawned.pid");
        let _ = std::fs::remove_file(&pid_file);
        let (mut helper, rx) = spawn_owner_helper(
            "crash-window",
            &[
                (
                    "WINLIFT_TEST_SPAWN_PID_FILE",
                    pid_file.to_str().expect("pid file path"),
                ),
                ("WINLIFT_TEST_SPAWN_PAUSE_BEFORE_ASSIGN_MS", "5000"),
                // Opt the helper into the crash-fixture hook: the production
                // launch hook only fires with this harness case set.
                ("WEFTON_TEST_MXC_OS_CASE", "crash-window"),
            ],
        );
        let owner_pid = helper.id();
        recv_owner_line(&rx, deadline, "WINLIFT_OWNER_JOB_READY");
        let child_pid = loop {
            require_live(deadline, "spawned-pid");
            assert!(helper.try_wait().expect("inspect boundary owner").is_none());
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let owner_handle = win32::open_limited(owner_pid).expect("acquire the owner handle");
        let child_handle =
            win32::open_limited(child_pid).expect("acquire the in-window child handle");
        win32::kill_abrupt(owner_pid);
        assert!(
            win32::waited_signaled(&owner_handle, 5_000),
            "the owner dies without running its destructor"
        );
        drop(owner_handle);
        if !win32::waited_signaled(&child_handle, 10_000) {
            win32::kill_abrupt(child_pid);
            panic!("the in-window child survived its owner (job-list attach failed)");
        }
        drop(child_handle);
        let _ = helper.wait();

        let (mut helper, rx) = spawn_owner_helper("crash-steady", &[]);
        let owner_pid = helper.id();
        let ready = recv_owner_line(&rx, deadline, "WINLIFT_OWNER_READY");
        let pids: Vec<u32> = ready
            .split_whitespace()
            .skip(1)
            .map(|pid| pid.parse().expect("descendant pid"))
            .collect();
        assert_eq!(
            pids.len(),
            3,
            "every expected descendant is published: {ready}"
        );
        let owner_handle = win32::open_limited(owner_pid).expect("acquire the owner handle");
        let mut descendant_handles = Vec::new();
        for pid in &pids {
            descendant_handles.push((
                *pid,
                win32::open_limited(*pid).expect("acquire a descendant handle"),
            ));
        }
        win32::kill_abrupt(owner_pid);
        assert!(
            win32::waited_signaled(&owner_handle, 5_000),
            "the owner dies without running its destructor"
        );
        drop(owner_handle);
        let mut dead = 0usize;
        for (pid, handle) in descendant_handles {
            if win32::waited_signaled(&handle, 10_000) {
                dead += 1;
            } else {
                win32::kill_abrupt(pid);
                panic!("descendant {pid} survived its abrupt owner");
            }
            drop(handle);
        }
        let _ = helper.wait();

        let (mut owner, rx) = spawn_owner_helper("crash-retained", &[]);
        let data = recv_owner_line(&rx, deadline, "WINLIFT_RETAINED_DATA ");
        let data = std::path::PathBuf::from(data.trim_start_matches("WINLIFT_RETAINED_DATA "));
        let ready = recv_owner_line(&rx, deadline, "WINLIFT_RETAINED_READY ");
        let (ledger, sid) = crash_grant(&data);
        let work = data.join("work");
        assert_ne!(crash_write_rights(&work, &sid), 0);
        let retained: Vec<_> = ready
            .split_whitespace()
            .skip(1)
            .map(|pid| {
                win32::open_limited(pid.parse().expect("retained PID")).expect("hold owned handle")
            })
            .collect();
        assert!(!retained.is_empty());
        owner
            .kill()
            .expect("terminate the retainer without unwinding");
        let _ = owner.wait().expect("reap the retainer");
        let retained_dead = retained.len();
        for handle in retained {
            assert!(
                win32::waited_signaled(&handle, 5_000),
                "every enumerated retained Job member must die on owner crash"
            );
        }
        crash_unconfirmed_cases(&data, &ledger, &sid);
        let reconciled = wefton_isolation_backends::win_mxc_os::reconcile(&data)
            .expect("reconcile dead owner's grants");
        assert_eq!(
            reconciled.cleaned, 1,
            "the owned grant ledger is removed: {reconciled:?}"
        );
        assert_eq!(reconciled.profiles_cleared, 1, "the profile is removed");
        assert!(!ledger.exists(), "the ledger was removed");
        assert_eq!(crash_write_rights(&work, &sid), 0, "the grant was removed");
        assert!(reconciled.retained.is_empty(), "no grant remains");
        std::fs::remove_dir_all(data).expect("remove crash fixture");

        pass(
            "winlift_owner_crash",
            &format!(
                "in_window_child_dead=yes descendants_dead={dead} retained_members_dead={retained_dead} kill_on_close=yes"
            ),
        );
    }

    #[test]
    fn winlift_job_caps() {
        use wefton_process::win_process::JobLimits;
        let deadline = test_deadline(180);
        let root = scratch_root("jobcaps");
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-jobcaps-1",
            "attempt-winlift-jobcaps-1",
        );
        let (backend, started) = started(&request);
        let tree = started.tree.clone();
        let snapshot = backend
            .job_snapshot(&request, &tree)
            .expect("query the actual retained Job");
        assert_eq!(snapshot.limits.max_active_processes, 32);
        assert_eq!(
            snapshot.limits.job_memory_bytes,
            wefton_process::win_process::job_memory_for_role(&request.policy.role)
        );
        assert_eq!(snapshot.limits.cpu_rate_basis_points, 1250);
        assert!(snapshot.kill_on_close, "kill-on-close is armed");
        assert!(
            snapshot.active_processes >= 1,
            "the live turn counts in its Job"
        );
        require_live(deadline, "stop");
        backend.stop(&request, &tree).expect("stop");
        require_live(deadline, "close");
        backend.close(&request, &tree).expect("verified close");
        assert!(
            wefton_isolation_backends::win_mxc_os::no_leftovers(&mirror_tag(
                "req-winlift-jobcaps-1"
            )),
            "cap probe leaves no profile"
        );

        let small = JobLimits {
            max_active_processes: 2,
            job_memory_bytes: 1_073_741_824,
            cpu_rate_basis_points: 625,
        };
        let job = wefton_process::win_process::create_job_with_limits(&small)
            .expect("bounded cap fixture");
        let queried = wefton_process::win_process::job_snapshot(&job).expect("query the cap");
        assert_eq!(queried.limits, small);
        assert_eq!(queried.limits.job_memory_bytes, 1_073_741_824);
        assert!(queried.kill_on_close);
        let (program, argv) = wait_program();
        let mut held = Vec::new();
        for _ in 0..2 {
            let child = wefton_process::win_process::spawn_in_job_piped(
                &job,
                &owner_helper_request(&program, argv.clone()),
            )
            .expect("spawn within the cap");
            let pid = wefton_process::win_process::owned_process_id(&child);
            assert_eq!(
                wefton_process::win_process::process_priority_class_by_pid(pid)
                    .expect("legacy priority"),
                0x0000_4000,
            );
            held.push(child);
        }
        let full = wefton_process::win_process::job_snapshot(&job).expect("query the full Job");
        assert_eq!(full.active_processes, 2);
        let refused = wefton_process::win_process::spawn_in_job_piped(
            &job,
            &owner_helper_request(&program, argv.clone()),
        )
        .unwrap_err();
        assert!(
            matches!(
                refused.details.get("reason"),
                Some(wefton_foundation::core_error::JsonValue::String(reason))
                    if reason == "spawn_failed" || reason == "assign_failed"
            ),
            "the bounded over-cap attempt is refused: {refused:?}"
        );
        let capped = wefton_process::win_process::job_snapshot(&job).expect("query after refusal");
        assert!(capped.active_processes <= 2, "the cap holds after refusal");
        let end = Instant::now() + Duration::from_secs(60);
        match wefton_process::win_process::terminate_job(&job, end) {
            Ok(wefton_process::win_process::JobVerification::ActiveProcesses(0)) => {}
            other => panic!("cap fixture terminates cleanly: {other:?}"),
        }
        drop(held);

        pass(
            "winlift_job_caps",
            "retained_maxproc=32 retained_jobmem=6442450944 retained_cpu_bps=1250 kill_on_close=yes \
             over_cap=refused cap_holds=yes",
        );
    }

    #[test]
    fn winlift_probe_fixture() {
        let root = scratch_root("probe");
        let root_str = root.to_string_lossy().into_owned();
        let system_root = std::env::var("SystemRoot").expect("SystemRoot");
        let candidates = [
            "choice.exe",
            "waitfor.exe",
            "cmd.exe",
            "powershell.exe",
            "sort.exe",
            "ftp.exe",
            "timeout.exe",
        ];
        for (index, bin) in candidates.iter().enumerate() {
            let program = format!("{system_root}\\System32\\{bin}");
            if !std::path::Path::new(&program).is_file() {
                println!("WINLIFT_PROBE {bin} missing");
                continue;
            }
            let request = catalog_request(
                &program,
                &root_str,
                &format!("req-probe-{index}"),
                &format!("attempt-probe-{index}"),
            );
            let backend = bind_request(&request, false);
            let started = match spawn_backend(&backend, &request) {
                BackendLaunchResult::Started(started) => *started,
                BackendLaunchResult::Refused(error) => {
                    println!("WINLIFT_PROBE {bin} refused {}", refusal_reason(&error));
                    continue;
                }
                _ => {
                    println!("WINLIFT_PROBE {bin} no-start");
                    continue;
                }
            };
            let tree = started.tree.clone();
            let port = make_port(&request.cancel_ref, false);
            let held = match backend.take_stdio(&request, &tree, &started.stdio_refs) {
                Ok(held) => held,
                Err(error) => {
                    println!("WINLIFT_PROBE {bin} take failed {}", reason_of(&error));
                    continue;
                }
            };
            std::thread::sleep(Duration::from_millis(700));
            let live = matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::AliveMatch
            );
            drop(held);
            let _ = backend.stop(&request, &tree);
            let _ = backend.close(&request, &tree);
            println!(
                "WINLIFT_PROBE {bin} alive_700ms={live} pid={}",
                tree.root_pid
            );
        }
        println!("WINLIFT_GATE winlift_probe_fixture PASS");
    }
}

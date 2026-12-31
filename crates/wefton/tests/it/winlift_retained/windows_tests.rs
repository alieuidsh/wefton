#[cfg(target_os = "windows")]
mod tests {
    use super::super::*;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};
    use wefton_contracts::platform_records::StartedTree;
    use wefton_contracts::platform_tree_records::{TreeLivenessRequest, TreeLivenessStatus};

    mod cancel_close_owner;
    mod crash_caps_probe;
    mod stdio_takes_and_timeout;

    const EXPECTED_EVIDENCE: &str =
        "jobobject-nested-assign+kill-on-close+maxproc:32+jobmem:6442450944+cpu_bps:1250";

    fn fixture_program() -> String {
        let root = std::env::var("SystemRoot").expect("SystemRoot must identify Windows");
        let cmd = format!("{root}\\System32\\cmd.exe");
        assert!(
            std::path::Path::new(&cmd).is_file(),
            "fixture shell missing: {cmd}"
        );
        cmd
    }

    fn started(
        request: &BackendSpawnRequest,
    ) -> (
        Arc<wefton_isolation_backends::win_mxc_retained::WinMxcRetained>,
        StartedTree,
    ) {
        let backend = bind_request(request, false);
        match spawn_backend(&backend, request) {
            BackendLaunchResult::Started(started) => (backend, *started),
            BackendLaunchResult::Refused(error) => {
                panic!(
                    "spawn refused: {} ({:?})",
                    error.reason_code, error.message_args
                )
            }
            BackendLaunchResult::Attached(_) | BackendLaunchResult::Pending(_) => {
                panic!("spawn must start exactly once, never attach or pend")
            }
        }
    }

    fn liveness_of(
        port: &Arc<dyn ProcessPort>,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        request: &BackendSpawnRequest,
    ) -> TreeLivenessStatus {
        port.check_fresh_identity(&TreeLivenessRequest {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: format!("{}-live", request.request_id),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree: tree.clone(),
            fresh: true,
            deadline: PlatformDeadline {
                operation_id: "op-live-1".to_string(),
                phase: "liveness".to_string(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        })
        .expect("liveness query")
        .status
    }

    fn wait_deadline(millis: u64) -> PlatformDeadline {
        PlatformDeadline {
            operation_id: "op-wait-1".to_string(),
            phase: "wait".to_string(),
            remaining_ms: millis,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        }
    }

    fn pass(name: &str, evidence: &str) {
        println!("WINLIFT_EVIDENCE {name} {evidence}");
        println!("WINLIFT_GATE {name} PASS");
    }

    fn refusal_reason(error: &wefton_contracts::platform_records::PlatformError) -> String {
        match error.message_args.get("reason") {
            Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.clone(),
            _ => String::from("<no-reason>"),
        }
    }

    fn mirror_tag(request_id: &str) -> String {
        mirror_tag_for(request_id, std::process::id())
    }

    fn mirror_tag_for(request_id: &str, pid: u32) -> String {
        wefton_isolation_backends::win_launch::retained_profile_tag(request_id, pid)
    }

    fn test_deadline(secs: u64) -> Instant {
        Instant::now() + Duration::from_secs(secs)
    }

    fn remaining(deadline: Instant) -> Duration {
        deadline.saturating_duration_since(Instant::now())
    }

    fn require_live(deadline: Instant, phase: &str) {
        assert!(
            Instant::now() < deadline,
            "test deadline expired before {phase}"
        );
    }

    struct DrainOut {
        bytes: Vec<u8>,
        first_at: Option<Instant>,
        error: Option<String>,
    }

    fn drain_capped_thread(
        file: Box<dyn std::io::Read + Send>,
        cap: usize,
    ) -> std::sync::mpsc::Receiver<DrainOut> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut file = file;
            let mut out = Vec::new();
            let mut first_at = None;
            let mut error = None;
            let mut chunk = [0u8; 65536];
            loop {
                match file.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        if first_at.is_none() {
                            first_at = Some(Instant::now());
                        }
                        out.extend_from_slice(&chunk[..n]);
                        if out.len() >= cap {
                            break;
                        }
                    }
                    Err(failed) => {
                        error = Some(failed.to_string());
                        break;
                    }
                }
            }
            let _ = tx.send(DrainOut {
                bytes: out,
                first_at,
                error,
            });
        });
        rx
    }

    fn drain_prefix_hold_thread(
        file: Box<dyn std::io::Read + Send>,
        cap: usize,
    ) -> (
        std::sync::mpsc::Receiver<DrainOut>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut file = file;
            let mut out = Vec::new();
            let mut error = None;
            let mut chunk = [0u8; 65536];
            while out.len() < cap {
                let readahead = (cap - out.len()).min(chunk.len());
                match file.read(&mut chunk[..readahead]) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&chunk[..n]),
                    Err(failed) => {
                        error = Some(failed.to_string());
                        break;
                    }
                }
            }
            let _ = tx.send(DrainOut {
                bytes: out,
                first_at: None,
                error,
            });
            let _ = release_rx.recv();
        });
        (rx, release_tx)
    }

    fn recv_drain(
        rx: std::sync::mpsc::Receiver<DrainOut>,
        deadline: Instant,
        name: &str,
    ) -> DrainOut {
        match rx.recv_timeout(remaining(deadline)) {
            Ok(out) => {
                assert!(
                    out.error.is_none(),
                    "{name} drain I/O error: {:?}",
                    out.error
                );
                out
            }
            Err(_) => panic!("{name} drain exceeded the test deadline"),
        }
    }

    fn assert_no_console(pid: u32) {
        let children = win32::children_of(pid).expect("enumerate children for console check");
        let conhost: Vec<_> = children
            .iter()
            .filter(|(_, exe)| exe.eq_ignore_ascii_case("conhost.exe"))
            .collect();
        assert!(
            conhost.is_empty(),
            "the fixture acquired a console (conhost children of {pid}): {children:?}"
        );
    }

    fn spawn_window_watch(pid: u32, done: Arc<AtomicBool>) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            let mut hits = Vec::new();
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                match win32::has_visible_window(pid) {
                    Ok(true) => hits.push(format!("visible@{:?}", Instant::now())),
                    Ok(false) => {}
                    Err(failed) => hits.push(format!("query-error:{failed}")),
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            hits
        })
    }

    fn wait_program() -> (String, Vec<String>) {
        let root = std::env::var("SystemRoot").expect("SystemRoot must identify Windows");
        for (bin, argv) in [
            (
                "ping.exe",
                vec!["-n".to_string(), "60".to_string(), "127.0.0.1".to_string()],
            ),
            (
                "waitfor.exe",
                vec![
                    "/T".to_string(),
                    "60".to_string(),
                    "WinliftNeverSignalled".to_string(),
                ],
            ),
            (
                "timeout.exe",
                vec!["/T".to_string(), "60".to_string(), "/NOBREAK".to_string()],
            ),
        ] {
            let program = format!("{root}\\System32\\{bin}");
            if std::path::Path::new(&program).is_file() {
                return (program, argv);
            }
        }
        panic!("no wait program in {root}\\System32");
    }

    #[test]
    fn winlift_roundtrip() {
        let deadline = test_deadline(120);
        let root = scratch_root("roundtrip");
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-roundtrip-1",
            "attempt-winlift-roundtrip-1",
        );
        let spawn_at = Instant::now();
        let (backend, started) = started(&request);
        let spawn_latency_ms = spawn_at.elapsed().as_millis();
        let tree = started.tree.clone();

        assert_eq!(started.stdio_refs.len(), 3, "exactly three stdio refs");
        assert!(
            started.stdio_refs.iter().all(|r| !r.is_empty())
                && started.stdio_refs[0] != started.stdio_refs[1]
                && started.stdio_refs[1] != started.stdio_refs[2]
                && started.stdio_refs[0] != started.stdio_refs[2],
            "refs are opaque and distinct"
        );
        assert_ne!(tree.root_pid, 0, "a real child pid exists");
        assert_ne!(
            tree.root_start_identity, request.request_id,
            "start identity is the actual creation time, not a surrogate"
        );
        assert!(
            tree.root_start_identity.parse::<u64>().is_ok(),
            "creation identity parses"
        );
        assert_eq!(
            tree.mechanism_evidence_ref, EXPECTED_EVIDENCE,
            "the Job caps are the ORDER.md caps"
        );
        assert_eq!(tree.lifecycle_claim_ref, request.lease.lease_id);

        let port = make_port(&request.cancel_ref, false);
        assert!(
            matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::AliveMatch
            ),
            "scoped port sees the live tree through the actual Job, not a pid"
        );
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
        let class = win32::priority_class(tree.root_pid).expect("read priority");
        assert_eq!(
            class,
            windows::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS.0,
            "retained child runs below normal, class={class}"
        );
        assert_no_console(tree.root_pid);
        let watch_done = Arc::new(AtomicBool::new(false));
        let watch = spawn_window_watch(tree.root_pid, Arc::clone(&watch_done));

        require_live(deadline, "take");
        let mut child = backend
            .take_stdio(&request, &tree, &started.stdio_refs)
            .expect("single take transfers the streams");
        assert_eq!(child.tree, tree, "transferred handle names the owned tree");

        require_live(deadline, "write");
        child
            .stdin
            .write_all(b"echo WINLIFT_ALIVE\r\nexit\r\n")
            .expect("interactive stdin accepts the fixture script");
        drop(child.stdin);
        let stdout_rx = drain_capped_thread(child.stdout, 2 << 20);
        let stderr_rx = drain_capped_thread(child.stderr, 2 << 20);
        let stdout = recv_drain(stdout_rx, deadline, "stdout");
        let stderr = recv_drain(stderr_rx, deadline, "stderr");
        let first_at = stdout
            .first_at
            .expect("first stdio byte arrives before the deadline");
        let first_byte_latency_ms = first_at.duration_since(spawn_at).as_millis();
        assert!(
            stdout
                .bytes
                .windows(b"WINLIFT_ALIVE".len())
                .any(|w| w == b"WINLIFT_ALIVE"),
            "full duplex: the fixture reply round-trips ({} stdout bytes)",
            stdout.bytes.len()
        );
        assert!(
            !stderr
                .bytes
                .windows(b"WINLIFT_ALIVE".len())
                .any(|w| w == b"WINLIFT_ALIVE"),
            "stderr stays independent of the stdout reply ({} stderr bytes)",
            stderr.bytes.len()
        );

        require_live(deadline, "wait");
        let exit = port
            .wait_exit(&tree, &wait_deadline(15_000))
            .expect("wait on the actual child");
        assert!(exit.is_some(), "the turn exits after the script");

        require_live(deadline, "stop");
        backend.stop(&request, &tree).expect("stop the owned Job");
        require_live(deadline, "close");
        backend.close(&request, &tree).expect("verified close");
        backend.close(&request, &tree).expect("repeat close");

        watch_done.store(true, std::sync::atomic::Ordering::SeqCst);
        let hits = watch.join().expect("window watch joins");
        assert!(
            hits.is_empty(),
            "no console or transient window during launch: {hits:?}"
        );

        pass(
            "winlift_roundtrip",
            &format!(
                "spawn_latency_ms={spawn_latency_ms} first_byte_latency_ms={first_byte_latency_ms} \
                 pid={} stdout_bytes={} stderr_bytes={} refs=3 priority=below-normal window=none \
                 active={} evidence={EXPECTED_EVIDENCE}",
                tree.root_pid,
                stdout.bytes.len(),
                stderr.bytes.len(),
                snapshot.active_processes,
            ),
        );
    }

    fn owner_helper_request(
        program: &str,
        argv: Vec<String>,
    ) -> wefton_execution_ports::process::ProcessSpawnRequest {
        wefton_execution_ports::process::ProcessSpawnRequest {
            command: program.to_string(),
            argv,
            cwd: std::env::temp_dir(),
            environment: std::env::vars().collect(),
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "op-owner-helper".to_string(),
                phase: "spawn".to_string(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }
}

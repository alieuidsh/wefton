//! Product stdio backpressure, denied takes, and timeout behavior.
use super::super::super::*;
use super::{
    drain_capped_thread, drain_prefix_hold_thread, fixture_program, liveness_of, mirror_tag, pass,
    recv_drain, remaining, require_live, started, test_deadline, wait_deadline,
};
use std::io::{Read, Write};
use std::time::Duration;
use wefton_contracts::platform_tree_records::TreeLivenessStatus;

mod tests {
    use super::*;
    fn write_s2_lines(mut stdin: Box<dyn Write + Send>, lines: usize) -> std::io::Result<()> {
        stdin.write_all(b"@echo off\r\necho WINLIFT_S2_STDERR>&2\r\necho WINLIFT_S2_READY\r\n")?;
        let mut block = Vec::with_capacity(64 << 10);
        for i in 0..lines {
            write!(block, "echo {i:08}:")?;
            block.extend_from_slice(&[b'x'; 91]);
            block.extend_from_slice(b"\r\n");
            if block.len() >= 32 << 10 {
                stdin.write_all(&block)?;
                block.clear();
            }
        }
        stdin.write_all(&block)?;
        stdin.write_all(b"exit 0\r\n")
    }

    fn read_s2_lines(stdout: Box<dyn Read + Send>, lines: usize) -> std::io::Result<usize> {
        use std::io::BufRead as _;
        let mut reader = std::io::BufReader::with_capacity(16 << 10, stdout);
        let mut line = Vec::with_capacity(2048);
        let mut ready = false;
        for _ in 0..32 {
            line.clear();
            (&mut reader).take(2048).read_until(b'\n', &mut line)?;
            if line == b"WINLIFT_S2_READY\r\n" {
                ready = true;
                break;
            }
        }
        assert!(ready, "the peer did not publish its stdout handshake");
        let mut bytes = 0;
        for index in 0..lines {
            line.clear();
            (&mut reader).take(108).read_until(b'\n', &mut line)?;
            let check = |reply: &[u8]| {
                assert_eq!(reply.len(), 102, "stdout line {index} has the wrong length");
                assert_eq!(&reply[..9], format!("{index:08}:").as_bytes());
                assert_eq!(&reply[9..100], &[b'x'; 91]);
                assert_eq!(&reply[100..], b"\r\n");
            };
            if let Some(command_echo) = line.strip_prefix(b"echo ") {
                check(command_echo);
                line.clear();
                (&mut reader).take(108).read_until(b'\n', &mut line)?;
            }
            check(&line);
            bytes += line.len();
        }
        line.clear();
        (&mut reader).take(16).read_until(b'\n', &mut line)?;
        assert!(
            line.is_empty() || line == b"exit 0\r\n",
            "unexpected stdout trailer"
        );
        assert_eq!(
            reader.read(&mut [0])?,
            0,
            "stdout ends after the last reply"
        );
        Ok(bytes)
    }

    #[test]
    fn s2_product_stdio() {
        let deadline = test_deadline(180);
        let root = scratch_root("s2");
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-s2-1",
            "attempt-winlift-s2-1",
        );
        let lines = 84_000;
        let (backend, first) = started(&request);
        let tree = first.tree.clone();
        assert_eq!(first.stdio_refs.len(), 3);
        let port = make_port(&request.cancel_ref, false);
        let child = backend
            .take_stdio(&request, &tree, &first.stdio_refs)
            .expect("single take transfers all three streams");
        assert!(
            backend
                .take_stdio(&request, &tree, &first.stdio_refs)
                .is_err()
        );
        let root_handle = wefton_process::win_process::open_process_wait_handle(tree.root_pid)
            .expect("root handle");
        let (write_tx, write_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = write_tx.send(write_s2_lines(child.stdin, lines));
        });
        let stderr_rx = drain_capped_thread(child.stderr, 1024);
        assert!(
            matches!(
                write_rx.recv_timeout(Duration::from_millis(250)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "the writer cannot complete until the bounded stdout pipe is drained"
        );
        let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = stdout_tx.send(read_s2_lines(child.stdout, lines));
        });
        write_rx
            .recv_timeout(remaining(deadline))
            .expect("stdin settles")
            .expect("stdin writes");
        let bytes = stdout_rx
            .recv_timeout(remaining(deadline))
            .expect("stdout settles")
            .expect("stdout reads");
        assert!(bytes >= 8 << 20, "at least 8 MiB round-tripped");
        let stderr = recv_drain(stderr_rx, deadline, "stderr");
        assert_eq!(stderr.bytes, b"WINLIFT_S2_STDERR\r\n");
        let exit = port
            .wait_exit(&tree, &wait_deadline(5_000))
            .expect("wait on the actual child")
            .expect("the peer exits after its final response");
        assert_eq!(exit.exit_code, Some(0));
        assert!(root_handle.signaled(remaining(deadline)));
        backend.stop(&request, &tree).expect("stop the owned Job");
        assert_eq!(
            backend
                .job_snapshot(&request, &tree)
                .expect("query owned Job")
                .active_processes,
            0,
        );
        backend.close(&request, &tree).expect("verified close");
        assert!(wefton_isolation_backends::win_mxc_os::no_leftovers(
            &mirror_tag("req-winlift-s2-1")
        ));

        let overflow = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-s2-2",
            "attempt-winlift-s2-2",
        );
        let (backend2, second) = started(&overflow);
        let tree2 = second.tree.clone();
        let port2 = make_port(&overflow.cancel_ref, false);
        assert!(
            backend2
                .take_stdio(&overflow, &tree2, &first.stdio_refs)
                .is_err()
        );
        let child2 = backend2
            .take_stdio(&overflow, &tree2, &second.stdio_refs)
            .expect("take after rejected foreign refs");
        let (write_tx, write_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = write_tx.send(write_s2_lines(child2.stdin, lines));
        });
        let (stdout2_rx, release_stdout) = drain_prefix_hold_thread(child2.stdout, 4 << 10);
        let stderr2_rx = drain_capped_thread(child2.stderr, 1024);
        let partial = recv_drain(stdout2_rx, deadline, "overflow-stdout");
        assert_eq!(partial.bytes.len(), 4 << 10);
        backend2
            .stop(&overflow, &tree2)
            .expect("stop with unread output");
        assert!(
            write_rx
                .recv_timeout(remaining(deadline))
                .expect("writer settles after stop")
                .is_err(),
            "the write was interrupted by termination of the backpressured peer",
        );
        let _ = release_stdout.send(());
        let _ = recv_drain(stderr2_rx, deadline, "overflow-stderr");
        backend2
            .close(&overflow, &tree2)
            .expect("verified close after overflow");
        assert!(matches!(
            liveness_of(&port2, &tree2, &overflow),
            TreeLivenessStatus::Unconfirmed
        ));
        assert!(wefton_isolation_backends::win_mxc_os::no_leftovers(
            &mirror_tag("req-winlift-s2-2")
        ));

        pass(
            "s2_product_stdio",
            &format!(
                "duplex_bytes={bytes} echoed_lines={lines} stderr_bytes={} overflow_cap_bytes={} \
                 overflow_close=verified leftovers=none",
                stderr.bytes.len(),
                partial.bytes.len(),
            ),
        );
    }

    #[test]
    fn winlift_denied_double_or_foreign_take() {
        let root = scratch_root("take");
        let root_str = root.to_string_lossy().into_owned();
        let request_a = catalog_request(
            &fixture_program(),
            &root_str,
            "req-take-A-1",
            "attempt-winlift-take-a-1",
        );
        let request_b = catalog_request(
            &fixture_program(),
            &root_str,
            "req-take-B-2",
            "attempt-winlift-take-b-1",
        );
        let (backend_a, started_a) = started(&request_a);
        let (backend_b, started_b) = started(&request_b);
        let tree_a = started_a.tree.clone();
        let tree_b = started_b.tree.clone();

        let _held_a = backend_a
            .take_stdio(&request_a, &tree_a, &started_a.stdio_refs)
            .expect("first take succeeds");
        let double = take_err(&backend_a, &request_a, &tree_a, &started_a.stdio_refs);
        assert_eq!(double.code, ErrorCode::PluginNotReady);
        assert_eq!(reason_of(&double), "retained_stdio_taken");

        let forged = take_err(&backend_b, &request_b, &tree_b, &started_a.stdio_refs);
        assert_eq!(forged.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&forged), "retained_stdio_mismatch");

        let forged_refs = vec![
            "forged-1".to_string(),
            "forged-2".to_string(),
            "forged-3".to_string(),
        ];
        let forged_b = take_err(&backend_b, &request_b, &tree_b, &forged_refs);
        assert_eq!(forged_b.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&forged_b), "retained_stdio_mismatch");

        let mut wrong_scope = request_b.clone();
        wrong_scope.scope.project_id = Some("opposite-project".to_string());
        let scoped = take_err(&backend_b, &wrong_scope, &tree_b, &started_b.stdio_refs);
        assert_eq!(reason_of(&scoped), "retained_tree_mismatch");

        let mut wrong_attempt = request_b.clone();
        wrong_attempt.work.attempt_id = "attempt-forged".to_string();
        let attempted = take_err(&backend_b, &wrong_attempt, &tree_b, &started_b.stdio_refs);
        assert_eq!(reason_of(&attempted), "retained_tree_mismatch");

        let intact = take_err(&backend_a, &request_a, &tree_a, &started_a.stdio_refs);
        assert_eq!(reason_of(&intact), "retained_stdio_taken");
        let port = make_port(&request_a.cancel_ref, false);
        for (tree, request, name) in [(&tree_a, &request_a, "A"), (&tree_b, &request_b, "B")] {
            assert!(
                matches!(
                    liveness_of(&port, tree, request),
                    TreeLivenessStatus::AliveMatch
                ),
                "fixture {name} stays alive through the rejected operations"
            );
        }
        let _held_b = backend_b
            .take_stdio(&request_b, &tree_b, &started_b.stdio_refs)
            .expect("correct take still works after forgeries");
        drop(_held_a);
        drop(_held_b);
        backend_a.stop(&request_a, &tree_a).expect("stop A");
        backend_a.close(&request_a, &tree_a).expect("close A");
        backend_b.stop(&request_b, &tree_b).expect("stop B");
        backend_b.close(&request_b, &tree_b).expect("close B");

        pass(
            "winlift_denied_double_or_foreign_take",
            "double=forbidden forged_ref=forbidden forged_tree=forbidden wrong_scope=forbidden \
             wrong_attempt=forbidden unrelated_tree=intact both_jobs=alive",
        );
    }

    #[test]
    fn winlift_timeout_tree_dead() {
        use wefton_contracts::platform_tree_records::{
            TreeCloseMode, TreeCloseRequest, TreeCloseStatus,
        };
        let deadline = test_deadline(120);
        let root = scratch_root("timeout");
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request(
            &fixture_program(),
            &root_str,
            "req-winlift-timeout-1",
            "attempt-winlift-timeout-1",
        );
        let (backend, started) = started(&request);
        let tree = started.tree.clone();
        let port = make_port(&request.cancel_ref, false);
        let child = backend
            .take_stdio(&request, &tree, &started.stdio_refs)
            .expect("take");
        assert!(
            matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::AliveMatch
            ),
            "fixture child must be alive for the timeout proof"
        );

        require_live(deadline, "bounded-wait");
        let quick = port
            .wait_exit(&tree, &wait_deadline(100))
            .expect("bounded wait");
        assert!(
            quick.is_none(),
            "a live turn times out instead of reporting a verdict"
        );

        require_live(deadline, "unconfirmed-close");
        let ambiguous = port
            .close_tree(&TreeCloseRequest {
                interface_revision: "S15-IF-2".to_string(),
                schema_version: 1,
                request_id: format!("{}-close", request.request_id),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                tree: tree.clone(),
                mode: TreeCloseMode::Drain,
                reason: "timeout-proof".to_string(),
                deadline: wait_deadline(0),
                cancel_ref: request.cancel_ref.clone(),
            })
            .expect("unconfirmed close query");
        assert_eq!(ambiguous.status, TreeCloseStatus::CleanupUnconfirmed);
        assert_ne!(
            ambiguous.status,
            TreeCloseStatus::VerifiedDead,
            "ambiguous death of the owned Job never projects VerifiedDead"
        );
        assert!(
            matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::AliveMatch
            ),
            "the fixture stays alive through timeout cleanup"
        );

        let handle = wefton_process::win_process::open_process_wait_handle(tree.root_pid)
            .expect("hold the identity handle before stopping");
        let stdout_rx = drain_capped_thread(child.stdout, 2 << 20);
        let stderr_rx = drain_capped_thread(child.stderr, 2 << 20);
        require_live(deadline, "stop");
        backend.stop(&request, &tree).expect("stop after timeout");
        assert!(handle.signaled(remaining(deadline)));
        drop(handle);
        drop(child.stdin);
        let stdout_all = recv_drain(stdout_rx, deadline, "stdout");
        let stderr_all = recv_drain(stderr_rx, deadline, "stderr");
        assert_eq!(
            backend
                .job_snapshot(&request, &tree)
                .expect("query stopped Job")
                .active_processes,
            0,
        );
        assert!(
            matches!(
                liveness_of(&port, &tree, &request),
                TreeLivenessStatus::Dead
            ),
            "empty Job reads dead"
        );
        require_live(deadline, "close");
        backend.close(&request, &tree).expect("verified close");

        pass(
            "winlift_timeout_tree_dead",
            &format!(
                "bounded_wait=timeout unconfirmed_close=CleanupUnconfirmed alive_through_cleanup=yes \
                 owned_termination=observed stdout_bytes={} stderr_bytes={} empty_job=dead",
                stdout_all.bytes.len(),
                stderr_all.bytes.len(),
            ),
        );
    }
}

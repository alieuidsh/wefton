//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use crate::int_rt_transport_grok_support;
use int_rt_transport_grok_support::*;
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use wefton_contracts::turn_contract::*;
use wefton_execution_ports::transport::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
#[test]
fn grok_open_is_lazy() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    assert!(!id.is_empty());
    assert_eq!(boundary.count(), 0);
    assert_eq!(
        router.drain(&close(&id)).cleanup,
        CleanupStatus::VerifiedStopped
    );
}

#[test]
fn grok_missing_binding_refused() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let mut opening = opening(Some(boundary.clone()), false);
    opening.retained_backend = None;
    let outcome = router.open_runtime(&opening);
    let error = outcome.expect_err("operation refused / 操作已拒絕");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details["reason"],
        JsonValue::String("retained_binding_required".into())
    );
    assert_eq!(boundary.count(), 0);
}

#[test]
fn grok_holder_unknown_refused() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(None, false);
    let outcome = router.open_runtime(&opening);
    let error = outcome.expect_err("operation refused / 操作已拒絕");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("retained") && error.message.contains("保留"));
    assert_eq!(
        error.details["reason"],
        JsonValue::String("grok_retained_binding_required".into())
    );
    assert_eq!(boundary.count(), 0);
}

#[test]
fn grok_binding_mismatch_refused() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    for case in 0..5 {
        let mut opening = opening(Some(boundary.clone()), false);
        match case {
            0 => opening.scope.project_id = "other".into(),
            1 => opening.scope.agent_id = "other".into(),
            2 => opening.scope.session_id = "other".into(),
            3 => opening.runtime_id = "other".into(),
            _ => opening.write_access = RuntimeWriteAccess::Write,
        }
        let outcome = router.open_runtime(&opening);
        let error = outcome.expect_err("operation refused / 操作已拒絕");
        assert_eq!(
            error.details["reason"],
            JsonValue::String("retained_binding_mismatch".into())
        );
        assert_eq!(boundary.count(), 0);
    }
}

#[test]
fn grok_prelaunch_stop_has_no_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    for cancelled in [false, true] {
        let mut request = turn(&id);
        if cancelled {
            boundary.cancelled.store(true, Ordering::SeqCst);
        } else {
            request.deadline.expires_at = Instant::now();
        }
        let outcome = router.send_turn(&request, &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(
            result.status,
            if cancelled {
                TurnStatus::Cancelled
            } else {
                TurnStatus::TimedOut
            }
        );
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.count(), 0);
    }
}

#[test]
fn grok_spawn_refusal_has_no_retry() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary {
        launch: Launch::Refused,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let outcome = router.send_turn(&turn(&id), &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.reason.as_deref(), Some("SpawnError"));
    assert_eq!(result.os_error_code.as_deref(), Some("E2BIG"));
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(boundary.count(), 1);
    assert!(boundary.closes.lock().unwrap().is_empty());
}

#[test]
fn grok_spawn_confirmation_unknown() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for root_pid in [None, Some(42)] {
        let boundary = Arc::new(Boundary {
            launch: Launch::Uncertain(root_pid),
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let outcome = router.send_turn(&turn(&id), &mut |_| {});
        let error = outcome.expect_err("operation refused / 操作已拒絕");
        assert_eq!(
            error.details["reason"],
            JsonValue::String("spawn_uncertain".into())
        );
        assert_eq!(
            error.details["spawn_reconcile_token"],
            JsonValue::String("grok-spawn-token".into())
        );
        assert_eq!(error.details.contains_key("root_pid"), root_pid.is_some());
        let second = router.send_turn(&turn(&id), &mut |_| {});
        assert_eq!(
            second.expect_err("operation refused / 操作已拒絕").details["reason"],
            JsonValue::String("cleanup_unconfirmed".into())
        );
        assert_eq!(
            router.drain(&close(&id)).cleanup,
            CleanupStatus::CleanupUnconfirmed
        );
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_turn_enters_launch() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let gate = Arc::new(Gate::default());
    let boundary = Arc::new(Boundary {
        launch_gate: Some(gate.clone()),
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let id_ref = &id;
        let task = scope.spawn(move || {
            let mut request = turn(id_ref);
            request.deadline = future(300);
            let outcome = router.send_turn(&request, &mut |_| {});
            tx.send(()).unwrap();
            outcome
        });
        gate.wait();
        assert_eq!(boundary.count(), 1);
        assert!(rx.try_recv().is_err(), "turn remains active / 回合仍在執行");
        gate.release();
        let result = task.join().unwrap().unwrap();
        assert_eq!(result.status, TurnStatus::Completed);
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    });
    assert_eq!(boundary.count(), 1);
}

#[test]
fn grok_owned_child_starts_once() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let gate = Arc::new(Gate::default());
    let boundary = Arc::new(Boundary {
        exit_gate: Some(gate.clone()),
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let id_ref = &id;
        let task = scope.spawn(move || {
            let mut request = turn(id_ref);
            request.deadline = future(300);
            let outcome = router.send_turn(&request, &mut |_| {});
            tx.send(()).unwrap();
            outcome
        });
        gate.wait();
        assert_eq!(boundary.count(), 1);
        assert!(rx.try_recv().is_err(), "turn remains active / 回合仍在執行");
        gate.release();
        let result = task.join().unwrap().unwrap();
        assert_eq!(result.status, TurnStatus::Completed);
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    });
    assert_eq!(boundary.count(), 1);
}

#[test]
fn grok_terminal_event_enters_grace() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let gate = Arc::new(Gate::default());
    let boundary = Arc::new(Boundary {
        exit_gate: Some(gate.clone()),
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let id_ref = &id;
        let task = scope.spawn(move || {
            let mut request = turn(id_ref);
            request.deadline = future(300);
            let outcome = router.send_turn(&request, &mut |_| {});
            tx.send(()).unwrap();
            outcome
        });
        gate.wait();
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(100)).err(),
            Some(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        assert_eq!(boundary.count(), 1);
        assert!(rx.try_recv().is_err(), "turn remains active / 回合仍在執行");
        gate.release();
        let result = task.join().unwrap().unwrap();
        assert_eq!(result.status, TurnStatus::Completed);
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    });
    assert_eq!(boundary.count(), 1);
}

#[test]
fn grok_concurrent_turn_refused() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for state in 0..3 {
        let gate = Arc::new(Gate::default());
        let boundary = Arc::new(match state {
            0 => Boundary {
                read_gate: Some(gate.clone()),
                out_stream: Stream::Blocked,
                ..Default::default()
            },
            1 => Boundary {
                exit_gate: Some(gate.clone()),
                ..Default::default()
            },
            _ => Boundary {
                close_gate: Some(gate.clone()),
                out_stream: Stream::Blocked,
                ..Default::default()
            },
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let id_ref = &id;
            let task = scope.spawn(move || {
                let mut request = turn(id_ref);
                request.deadline = future(300);
                let outcome = router.send_turn(&request, &mut |_| {});
                tx.send(()).unwrap();
                outcome
            });
            gate.wait();
            let mut second = turn(&id);
            second.turn_id = "second".into();
            let outcome = router.send_turn(&second, &mut |_| {});
            assert_eq!(
                outcome.expect_err("operation refused / 操作已拒絕").details["reason"],
                JsonValue::String("turn_in_progress".into())
            );
            assert_eq!(boundary.count(), 1);
            assert!(rx.try_recv().is_err(), "turn remains active / 回合仍在執行");
            gate.release();
            let result = task.join().unwrap().unwrap();
            assert_eq!(
                result.status,
                if state == 1 {
                    TurnStatus::Completed
                } else {
                    TurnStatus::TimedOut
                }
            );
            assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        });
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_active_drain_retains_route() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for state in 0..3 {
        let gate = Arc::new(Gate::default());
        let boundary = Arc::new(match state {
            0 => Boundary {
                read_gate: Some(gate.clone()),
                out_stream: Stream::Blocked,
                ..Default::default()
            },
            1 => Boundary {
                exit_gate: Some(gate.clone()),
                ..Default::default()
            },
            _ => Boundary {
                close_gate: Some(gate.clone()),
                out_stream: Stream::Blocked,
                ..Default::default()
            },
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let id_ref = &id;
            let task = scope.spawn(move || {
                let mut request = turn(id_ref);
                request.deadline = future(300);
                let outcome = router.send_turn(&request, &mut |_| {});
                tx.send(()).unwrap();
                outcome
            });
            gate.wait();
            let drained = router.drain(&close(&id));
            assert_eq!(drained.cleanup, CleanupStatus::CleanupUnconfirmed);
            let mut second = turn(&id);
            second.turn_id = "second".into();
            let outcome = router.send_turn(&second, &mut |_| {});
            assert_eq!(
                outcome.expect_err("operation refused / 操作已拒絕").details["reason"],
                JsonValue::String("turn_in_progress".into())
            );
            assert_eq!(boundary.count(), 1);
            assert!(rx.try_recv().is_err(), "turn remains active / 回合仍在執行");
            gate.release();
            let result = task.join().unwrap().unwrap();
            assert_eq!(
                result.status,
                if state == 1 {
                    TurnStatus::Completed
                } else {
                    TurnStatus::TimedOut
                }
            );
            assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        });
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_terminal_then_exit() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let outcome = router.send_turn(&turn(&id), &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    assert!(result.ok);
    assert_eq!(result.reply.as_deref(), Some("Hello, world!"));
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(boundary.count(), 1);
    assert_eq!(boundary.closes.lock().unwrap().len(), 1);
}

#[test]
fn grok_next_turn_gets_fresh_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for exit in [0, 7] {
        let boundary = Arc::new(Boundary {
            exit: Exit::Code(exit),
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        for index in 1..=2 {
            let outcome = router.send_turn(&turn(&id), &mut |_| {});
            let result = outcome.unwrap();
            assert_eq!(
                result.status,
                if exit == 0 {
                    TurnStatus::Completed
                } else {
                    TurnStatus::Failed
                }
            );
            assert_eq!(result.ok, exit == 0);
            if exit == 0 {
                assert_eq!(result.reply.as_deref(), Some("Hello, world!"));
            }
            assert_eq!(result.exit_code, Some(exit));
            assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
            assert_eq!(boundary.count(), index);
            assert_eq!(boundary.closes.lock().unwrap().len(), index);
        }
    }
}
#[test]
fn grok_process_gone_before_result() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for (stdout, exit) in [("", 0), ("{\"type\":\"text\",\"data\":\"partial\"}\n", 9)] {
        let boundary = Arc::new(Boundary {
            stdout: stdout.into(),
            exit: Exit::Code(exit),
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let outcome = router.send_turn(&turn(&id), &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert!(!result.ok);
        assert_eq!(result.exit_code, Some(exit));
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_result_grace_closes_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary {
        exit: Exit::Pending,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let mut request = turn(&id);
    request.deadline = future(300);
    let outcome = router.send_turn(&request, &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(boundary.count(), 1);
    assert_eq!(boundary.closes.lock().unwrap().len(), 1);
    assert!(boundary.closes.lock().unwrap()[0].deadline.remaining_ms <= 5000);
}

#[test]
fn grok_running_timeout_closes_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary {
        out_stream: Stream::Blocked,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let mut request = turn(&id);
    request.deadline = future(300);
    let outcome = router.send_turn(&request, &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(result.reason.as_deref(), Some("Timeout"));
    assert_eq!(boundary.count(), 1);
    assert_eq!(boundary.closes.lock().unwrap().len(), 1);
    assert!(boundary.closes.lock().unwrap()[0].deadline.remaining_ms <= 5000);
}

#[test]
fn grok_output_limit_closes_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary {
        out_stream: Stream::Oversized,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let mut request = turn(&id);
    request.deadline = future(300);
    let outcome = router.send_turn(&request, &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
    assert_eq!(result.reason.as_deref(), Some("OutputLimit"));
    assert_eq!(boundary.count(), 1);
    assert_eq!(boundary.closes.lock().unwrap().len(), 1);
    assert!(boundary.closes.lock().unwrap()[0].deadline.remaining_ms <= 5000);
}

#[test]
fn grok_child_crash_mid_turn() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary {
        stdout: String::new(),
        exit: Exit::Crash,
        close: Close::Unknown,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let mut request = turn(&id);
    request.deadline = future(300);
    let outcome = router.send_turn(&request, &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.cleanup, CleanupStatus::CleanupUnconfirmed);
    assert_eq!(boundary.count(), 1);
    assert!(!result.ok);
    assert_eq!(result.exit_code, None);
    assert_eq!(
        router.drain(&close(&id)).cleanup,
        CleanupStatus::CleanupUnconfirmed
    );
}

#[test]
fn grok_exit_read_unknown_times_out() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for exit in [Exit::Error, Exit::Pending] {
        let boundary = Arc::new(Boundary {
            stdout: String::new(),
            exit,
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let mut request = turn(&id);
        request.deadline = future(100);
        let outcome = router.send_turn(&request, &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::TimedOut);
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.closes.lock().unwrap().len(), 1);
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_read_failure_closes_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for stderr in [false, true] {
        let boundary = Arc::new(Boundary {
            stdout: String::new(),
            out_stream: if stderr {
                Stream::Blocked
            } else {
                Stream::Error
            },
            err_stream: if stderr {
                Stream::Error
            } else {
                Stream::Blocked
            },
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let outcome = router.send_turn(&turn(&id), &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some("SpawnError"));
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.closes.lock().unwrap().len(), 1);
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_interrupt_closes_child() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let gate = Arc::new(Gate::default());
    let boundary = Arc::new(Boundary {
        launch_gate: Some(gate.clone()),
        out_stream: Stream::Blocked,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    std::thread::scope(|scope| {
        let id_ref = &id;
        let task = scope.spawn(move || router.send_turn(&turn(id_ref), &mut |_| {}));
        gate.wait();
        gate.release();
        let interrupted = router.interrupt(&cancel());
        assert!(interrupted.is_ok());
        let result = interrupted.unwrap();
        assert_eq!(result.status, TurnStatus::Cancelled);
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(task.join().unwrap().unwrap().status, TurnStatus::Cancelled);
    });
    assert_eq!(boundary.closes.lock().unwrap().len(), 1);
    assert_eq!(boundary.count(), 1);
}

#[test]
fn grok_close_confirms_dead_or_gone() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for close_status in [Close::Dead, Close::Gone] {
        let boundary = Arc::new(Boundary {
            out_stream: Stream::Blocked,
            close: close_status,
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let mut request = turn(&id);
        request.deadline = future(100);
        let outcome = router.send_turn(&request, &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::TimedOut);
        assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
        assert_eq!(boundary.count(), 1);
        assert_eq!(boundary.closes.lock().unwrap().len(), 1);
        assert_eq!(
            router.drain(&close(&id)).cleanup,
            CleanupStatus::VerifiedStopped
        );
    }
}

#[test]
fn grok_close_unknown_retains_route() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    for close_status in [Close::Error, Close::Unknown, Close::Expired] {
        let boundary = Arc::new(Boundary {
            out_stream: Stream::Blocked,
            close: close_status,
            ..Default::default()
        });
        let opening = opening(Some(boundary.clone()), false);
        let opened = router.open_runtime(&opening);
        assert!(
            opened.is_ok(),
            "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
        );
        let id = opened.unwrap();
        let mut request = turn(&id);
        request.deadline = future(100);
        let outcome = router.send_turn(&request, &mut |_| {});
        let result = outcome.unwrap();
        assert_eq!(result.status, TurnStatus::TimedOut);
        assert_eq!(result.cleanup, CleanupStatus::CleanupUnconfirmed);
        assert_eq!(boundary.count(), 1);
        assert_eq!(boundary.closes.lock().unwrap().len(), 1);
        let reused = router.send_turn(&turn(&id), &mut |_| {});
        assert_eq!(
            reused.expect_err("operation refused / 操作已拒絕").details["reason"],
            JsonValue::String("cleanup_unconfirmed".into())
        );
        let resumed = router.resume_runtime(&id, &opening);
        assert_eq!(
            resumed.expect_err("operation refused / 操作已拒絕").details["reason"],
            JsonValue::String("runtime_session_id_duplicate".into())
        );
        assert_eq!(
            router.drain(&close(&id)).cleanup,
            CleanupStatus::CleanupUnconfirmed
        );
        assert_eq!(boundary.count(), 1);
    }
}

#[test]
fn grok_unconfirmed_cleanup_blocks_reuse() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary {
        out_stream: Stream::Blocked,
        close: Close::Unknown,
        ..Default::default()
    });
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let mut request = turn(&id);
    request.deadline = future(100);
    let outcome = router.send_turn(&request, &mut |_| {});
    let result = outcome.unwrap();
    assert_eq!(result.status, TurnStatus::TimedOut);
    assert_eq!(result.cleanup, CleanupStatus::CleanupUnconfirmed);
    assert_eq!(boundary.count(), 1);
    assert_eq!(boundary.closes.lock().unwrap().len(), 1);
    let reused = router.send_turn(&turn(&id), &mut |_| {});
    assert_eq!(
        reused.expect_err("operation refused / 操作已拒絕").details["reason"],
        JsonValue::String("cleanup_unconfirmed".into())
    );
    let resumed = router.resume_runtime(&id, &opening);
    assert_eq!(
        resumed.expect_err("operation refused / 操作已拒絕").details["reason"],
        JsonValue::String("runtime_session_id_duplicate".into())
    );
    assert_eq!(
        router.drain(&close(&id)).cleanup,
        CleanupStatus::CleanupUnconfirmed
    );
    assert_eq!(boundary.count(), 1);
}

#[test]
fn grok_idle_drain_removes_route() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let outcome = router.send_turn(&turn(&id), &mut |_| {});
    assert_eq!(outcome.unwrap().cleanup, CleanupStatus::VerifiedStopped);
    let drained = router.drain(&close(&id));
    assert_eq!(drained.cleanup, CleanupStatus::VerifiedStopped);
    let later = router.send_turn(&turn(&id), &mut |_| {});
    assert_eq!(
        later.expect_err("operation refused / 操作已拒絕").code,
        ErrorCode::NotFound
    );
    assert_eq!(boundary.count(), 1);
}

#[test]
fn grok_unknown_session_never_spawns() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let outcome = router.send_turn(&turn("unknown"), &mut |_| {});
    assert_eq!(
        outcome.expect_err("operation refused / 操作已拒絕").code,
        ErrorCode::NotFound
    );
    let interrupted = router.interrupt(&cancel());
    assert_eq!(
        interrupted
            .expect_err("operation refused / 操作已拒絕")
            .code,
        ErrorCode::NotFound
    );
    let drained = router.drain(&close("unknown"));
    assert_eq!(drained.cleanup, CleanupStatus::CleanupUnconfirmed);
    assert_eq!(drained.reason.as_deref(), Some("unknown_session"));
    assert_eq!(boundary.count(), 0);
}

#[test]
fn grok_resume_uses_existing_public_contract() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let outcome = router.resume_runtime("saved-grok-id", &opening);
    assert_eq!(outcome.unwrap(), "saved-grok-id");
    assert_eq!(boundary.count(), 0);
    let outcome = router.send_turn(&turn("saved-grok-id"), &mut |_| {});
    assert!(outcome.unwrap().ok);
    assert_eq!(boundary.count(), 1);
    assert!(
        !boundary.requests.lock().unwrap()[0]
            .argv
            .contains(&"-r".into())
    );
}

#[test]
fn grok_empty_resume_refused() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let outcome = router.resume_runtime("", &opening);
    let error = outcome.expect_err("operation refused / 操作已拒絕");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details["reason"],
        JsonValue::String("runtime_session_id".into())
    );
    assert_eq!(boundary.count(), 0);
}

#[test]
fn grok_steer_refused() {
    let (_dir, context) = context();
    let factories = wefton::n01_service_factories();
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|failure| panic!("compose / 組合: {:?}", failure.cause));
    let transports = &set.execution_inputs().unwrap().transports;
    let selected = wefton_sessions::session_command::transport_map::select(transports, "xai.grok");
    assert!(
        selected.is_ok(),
        "production xai.grok route available / 正式 Grok 路由可用"
    );
    let router = selected.unwrap();
    let boundary = Arc::new(Boundary::default());
    let opening = opening(Some(boundary.clone()), false);
    let opened = router.open_runtime(&opening);
    assert!(
        opened.is_ok(),
        "production Grok opening available / 正式 Grok 開啟可用: {opened:?}"
    );
    let id = opened.unwrap();
    let outcome = router.steer(&wefton_contracts::steer::SteerRequest {
        runtime_session_id: id,
        text: "steer".into(),
        expected_turn_id: None,
    });
    let error = outcome.expect_err("operation refused / 操作已拒絕");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details["reason"],
        JsonValue::String("steer_unsupported".into())
    );
    assert_eq!(boundary.count(), 0);
}

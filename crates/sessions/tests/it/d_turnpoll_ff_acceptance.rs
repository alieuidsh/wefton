//! ACCEPTANCE:

use super::turn_dispatch_gated::adapter_result;
use super::turn_dispatch_waits::{
    ScriptClock, ScriptTransport, public_settings, receive, request, text,
};
use std::sync::{Arc, mpsc};
use wefton_contracts::turn_contract::{CleanupStatus, TurnEventKind, TurnStatus};
use wefton_sessions::turn_dispatch::dispatch_turn;

#[test]
fn turnpoll_dispatch_completes_turn_on_channel_activity() {
    let (idle_tx, idle_rx) = mpsc::channel();
    let (seen_tx, seen_rx) = mpsc::channel();
    let clock = ScriptClock::default();
    clock.signal_after_idle_wait(idle_tx);
    let runtime = ScriptTransport::new(move |request, emit| {
        receive(&idle_rx, "one idle wait with no pending work");
        emit(text(request));
        receive(&seen_rx, "production dispatch delivered the text event");
        Ok(adapter_result(request))
    });
    let (settings, mut state) = public_settings();
    let result = dispatch_turn(
        &request(),
        Arc::new(runtime),
        &clock,
        &settings,
        &mut state,
        &mut |event| {
            assert!(matches!(event.event, TurnEventKind::Text { .. }));
            seen_tx.send(()).unwrap();
        },
    )
    .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.cleanup, CleanupStatus::VerifiedStopped);
}

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::rpc_client::{RequestBound, RpcChannel};
use crate::xport_native_rpc::codex;
use wefton_contracts::turn_contract::{CancellationState, TurnDeadline};
use wefton_contracts::usage_records::TokenCounters;
use wefton_execution_ports::transport::RuntimeCompaction;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub fn rpc_shutdown_grace_ms() -> u64 {
    5000
}

pub fn kill_wait_ms() -> u64 {
    5000
}

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(name),
        _ => None,
    }
}

fn text<'a>(value: &'a JsonValue, name: &str) -> Option<&'a str> {
    match field(value, name)? {
        JsonValue::String(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// Codex's last provider report, scoped by the caller to the matching turn.
/// The total under tokenUsage is a running thread count.
fn usage(params: &JsonValue) -> Option<TokenCounters> {
    let last = field(field(params, "tokenUsage")?, "last")?;
    let count = |name| match field(last, name)? {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
        _ => None,
    };
    let input = count("inputTokens")?;
    Some(TokenCounters {
        input_count: Some(input),
        output_count: count("outputTokens"),
        cache_read_count: count("cachedInputTokens").filter(|cached| *cached <= input),
        cache_write_count: count("cacheWriteInputTokens"),
        total_count: count("totalTokens"),
    })
}

enum Event {
    Started,
    Compacted,
    Ended(bool),
    Usage(TokenCounters),
}

fn event<'a>(method: &str, params: &'a JsonValue) -> Option<(&'a str, Event)> {
    match method {
        codex::TURN_STARTED | codex::TURN_COMPLETED => {
            let turn = field(params, "turn")?;
            let id = text(turn, "id")?;
            let event = if method == codex::TURN_STARTED {
                Event::Started
            } else {
                Event::Ended(text(turn, "status") == Some("completed"))
            };
            Some((id, event))
        }
        codex::THREAD_COMPACTED => Some((text(params, "turnId")?, Event::Compacted)),
        codex::ITEM_COMPLETED
            if field(params, "item").and_then(|item| text(item, "type"))
                == Some("contextCompaction") =>
        {
            Some((text(params, "turnId")?, Event::Compacted))
        }
        codex::THREAD_TOKEN_USAGE => Some((text(params, "turnId")?, Event::Usage(usage(params)?))),
        _ => None,
    }
}

const PRODUCT_LIMIT: Duration = Duration::from_secs(180);

fn compaction_limit() -> Duration {
    if cfg!(feature = "test-runtime") {
        Duration::from_secs(8)
    } else {
        PRODUCT_LIMIT
    }
}

#[test]
fn product_compaction_limit_is_three_minutes() {
    assert_eq!(PRODUCT_LIMIT.as_secs(), 180);
    if !cfg!(feature = "test-runtime") {
        assert_eq!(compaction_limit(), PRODUCT_LIMIT);
    }
}

pub(crate) fn run(
    channel: &dyn RpcChannel,
    thread: &str,
    outer: &TurnDeadline,
    cancel: &dyn CancellationState,
    compact_turn: &Mutex<Option<String>>,
) -> RuntimeCompaction {
    let now = Instant::now();
    // Leave the admitted turn time to send its prompt, including on timeout.
    let Some(available) = outer.expires_at.checked_sub(Duration::from_secs(3)) else {
        return RuntimeCompaction::TimedOut;
    };
    let expires_at = available.min(now + compaction_limit());
    if expires_at <= now || cancel.is_cancelled() {
        return RuntimeCompaction::Interrupted;
    }
    let deadline = TurnDeadline {
        expires_at,
        cleanup_budget: outer.cleanup_budget,
    };
    let (tx, rx) = mpsc::sync_channel(32);
    let subscriptions = [
        codex::TURN_STARTED,
        codex::THREAD_COMPACTED,
        codex::ITEM_COMPLETED,
        codex::TURN_COMPLETED,
        codex::THREAD_TOKEN_USAGE,
    ]
    .map(|method| {
        let tx = tx.clone();
        let thread = thread.to_owned();
        channel.on_notification(
            method,
            Box::new(move |params, method| {
                if text(params, "threadId") == Some(&thread)
                    && let Some((id, event)) = event(method, params)
                {
                    let _ = tx.try_send((id.to_owned(), event));
                }
            }),
        )
    });
    let params = JsonValue::Object([("threadId".into(), JsonValue::String(thread.into()))].into());
    let request = channel.request_cancellable(
        codex::THREAD_COMPACT_START,
        &params,
        &RequestBound::Outer(deadline),
        &|| cancel.is_cancelled(),
    );
    let mut turn = None;
    let mut started = false;
    let mut settle_by = None;
    let mut counters = None;
    let mut pending_on_refusal = 32;
    let outcome = loop {
        let event = if request.is_err() {
            pending_on_refusal -= 1;
            if pending_on_refusal == 0 {
                None
            } else {
                rx.try_recv().ok()
            }
        } else {
            let left = settle_by
                .unwrap_or(expires_at)
                .saturating_duration_since(Instant::now());
            if left.is_zero() || cancel.is_cancelled() || channel.exit_status().is_some() {
                break if settle_by.is_some() {
                    RuntimeCompaction::Completed(counters)
                } else if left.is_zero() {
                    RuntimeCompaction::TimedOut
                } else {
                    RuntimeCompaction::Interrupted
                };
            }
            match rx.recv_timeout(left.min(Duration::from_millis(50))) {
                Ok(event) => Some(event),
                Err(_) => continue,
            }
        };
        let Some((id, event)) = event else {
            break if cancel.is_cancelled() || channel.exit_status().is_some() {
                RuntimeCompaction::Interrupted
            } else if Instant::now() >= expires_at {
                RuntimeCompaction::TimedOut
            } else {
                RuntimeCompaction::Refused
            };
        };
        if turn.as_ref().is_some_and(|held| held != &id) {
            continue;
        }
        *compact_turn.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.clone());
        turn = Some(id);
        match event {
            Event::Started => started = true,
            // Finishing a compaction can reset the thread's last counters.
            Event::Usage(usage) if usage.total_count.unwrap_or(0) > 0 => counters = Some(usage),
            Event::Usage(_) => {}
            Event::Compacted if !started => break RuntimeCompaction::Completed(counters),
            Event::Compacted => {
                settle_by = Some(expires_at.min(Instant::now() + Duration::from_millis(500)));
            }
            Event::Ended(true) if settle_by.is_some() => {
                break RuntimeCompaction::Completed(counters);
            }
            Event::Ended(_) => break RuntimeCompaction::Refused,
        }
    };
    for unsubscribe in subscriptions {
        unsubscribe();
    }
    if matches!(
        outcome,
        RuntimeCompaction::TimedOut | RuntimeCompaction::Interrupted
    ) && let Some(turn) = turn
    {
        let params = JsonValue::Object(
            [
                ("threadId".into(), JsonValue::String(thread.into())),
                ("turnId".into(), JsonValue::String(turn)),
            ]
            .into(),
        );
        let _ = channel.request(codex::TURN_INTERRUPT, &params, &RequestBound::Finite(1000));
    }
    outcome
}

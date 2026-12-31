use crate::event_queue::{self, DriverEvent, DriverEventKind, EventQueue};
use crate::rpc_client::{RpcChannel, Unsubscribe};
use crate::xport_native_rpc::{codex, wire};
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) fn error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "Native RPC turn failed".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

#[rustfmt::skip]
pub(super) fn register(channel: &dyn RpcChannel, observe_tools: bool) -> (Arc<EventQueue<DriverEvent>>, Vec<Unsubscribe>) {
    let queue = Arc::new(event_queue::new_event_queue());
    let mut subscriptions = Vec::new();
    let base = [codex::TURN_STARTED, codex::ITEM_AGENT_MESSAGE_DELTA, codex::ITEM_COMPLETED, codex::TURN_COMPLETED];
    let tool_methods = [
        wire::ITEM_STARTED,
        codex::ITEM_COMMAND_EXECUTION_OUTPUT_DELTA,
        codex::ITEM_COMMAND_EXECUTION_TERMINAL_INTERACTION,
        codex::ITEM_FILE_CHANGE_OUTPUT_DELTA,
        codex::ITEM_FILE_CHANGE_PATCH_UPDATED,
        codex::ITEM_MCP_TOOL_CALL_PROGRESS,
        codex::ITEM_REASONING_SUMMARY_TEXT_DELTA,
        codex::ITEM_REASONING_SUMMARY_PART_ADDED,
        codex::ITEM_REASONING_TEXT_DELTA,
    ];
    for method in base.into_iter().chain(observe_tools.then(|| tool_methods.iter().copied()).into_iter().flatten()) {
        let events = queue.clone();
        subscriptions.push(channel.on_notification(method, Box::new(move |params, method| {
            let decoded = wire::decode_event_for_progress(method, params, observe_tools);
            use wire::{CodexEvent, ObservedCodexEvent};
            let (kind, turn_id, data) = match decoded {
                Ok(ObservedCodexEvent::Ordinary(CodexEvent::Turn { turn_id, completed, .. })) => (
                    if completed { DriverEventKind::TurnCompleted } else { DriverEventKind::TurnEvent },
                    Some(turn_id), Some(JsonValue::Object([("method".into(), JsonValue::String(method.into())), ("params".into(), params.clone())].into())),
                ),
                Ok(ObservedCodexEvent::Ignored | ObservedCodexEvent::Ordinary(CodexEvent::ItemCompleted { message: None, .. })) => return,
                Ok(ObservedCodexEvent::Tool { turn_id, .. }
                    | ObservedCodexEvent::Activity { turn_id, .. }
                    | ObservedCodexEvent::Ordinary(CodexEvent::Text { turn_id, .. } | CodexEvent::ItemCompleted { turn_id, .. })) => (
                    DriverEventKind::TurnEvent, Some(turn_id), Some(JsonValue::Object([("method".into(), JsonValue::String(method.into())), ("params".into(), params.clone())].into())),
                ),
                Err(_) => (DriverEventKind::TurnFailed, None, None),
            };
            event_queue::push_event(&events, DriverEvent { kind, turn_id, data });
        })));
    }
    let events = queue.clone();
    subscriptions.push(channel.on_notification(codex::THREAD_TOKEN_USAGE, Box::new(move |params, method| {
        let JsonValue::Object(fields) = params else { return; };
        let (Some(JsonValue::String(thread)), Some(JsonValue::String(turn)), Some(JsonValue::Object(usage))) =
            (fields.get("threadId"), fields.get("turnId"), fields.get("tokenUsage")) else { return; };
        if thread.len() > 256 || turn.len() > 256 { return; }
        let values = ["last", "total"].into_iter().filter_map(|key| {
            let JsonValue::Object(counts) = usage.get(key)? else { return None; };
            let safe = ["inputTokens", "cachedInputTokens", "outputTokens", "totalTokens"].into_iter().filter_map(|name| match counts.get(name) {
                Some(value @ JsonValue::Number(_)) => Some((name.into(), value.clone())), _ => None,
            }).collect();
            Some((key.into(), JsonValue::Object(safe)))
        }).collect();
        let params = JsonValue::Object([("threadId".into(), JsonValue::String(thread.clone())), ("turnId".into(), JsonValue::String(turn.clone())), ("tokenUsage".into(), JsonValue::Object(values))].into());
        let data = JsonValue::Object([("method".into(), JsonValue::String(method.into())), ("params".into(), params)].into());
        event_queue::push_event(&events, DriverEvent { kind: DriverEventKind::TurnEvent, turn_id: Some(turn.clone()), data: Some(data) });
    })));
    let events=queue.clone();
    subscriptions.push(channel.on_notification("account/rateLimits/updated",Box::new(move |params,method|{
        if let Some(params)=quota_fields(params) {
            let data=JsonValue::Object([("method".into(),JsonValue::String(method.into())),("params".into(),params)].into());
            event_queue::push_event(&events, DriverEvent{kind:DriverEventKind::TurnEvent,turn_id:None,data:Some(data)});
        }
    })));
    (queue, subscriptions)
}

// Forward numeric windows and the bounded identity of a model limit.
// Account identifiers, plan names and balances stay in the transport.
pub(crate) fn quota_fields(params: &JsonValue) -> Option<JsonValue> {
    use std::collections::BTreeMap;
    use wefton_contracts::codex_quota::{ACCOUNT_LIMIT, limits};

    let mut account = None;
    let mut by_id = BTreeMap::new();
    for limit in limits(params) {
        let scope = limit.model_scope();
        if scope.as_deref() == Some("") {
            continue;
        }
        let mut windows = BTreeMap::new();
        for key in ["primary", "secondary"] {
            let Some(JsonValue::Object(window)) = limit.fields.get(key) else {
                continue;
            };
            let values: BTreeMap<_, _> = ["usedPercent", "resetsAt", "windowDurationMins"]
                .into_iter()
                .filter_map(|name| match window.get(name) {
                    Some(value @ JsonValue::Number(_)) => Some((name.into(), value.clone())),
                    _ => None,
                })
                .collect();
            windows.insert(key.into(), JsonValue::Object(values));
        }
        if windows.is_empty() {
            continue;
        }
        if let Some(model) = scope {
            windows.insert("limitId".into(), JsonValue::String(limit.id.into()));
            windows.insert("limitName".into(), JsonValue::String(model));
            by_id.insert(limit.id.into(), JsonValue::Object(windows));
        } else if limit.id == ACCOUNT_LIMIT {
            account = Some(JsonValue::Object(windows));
        }
    }
    let mut payload = BTreeMap::new();
    if let Some(account) = account {
        payload.insert("rateLimits".into(), account);
    }
    if !by_id.is_empty() {
        payload.insert("rateLimitsByLimitId".into(), JsonValue::Object(by_id));
    }
    (!payload.is_empty()).then_some(JsonValue::Object(payload))
}

/// Every quota window of a [`quota_fields`] payload as samples: the limit
/// id, the window name, the model the vendor named (if any), how used up
/// it was, when it resets, and when the turn observed it. The presence
/// of a window object replaces the previous observation in full.
pub(crate) fn window_samples(
    payload: &JsonValue,
    observed_at: std::time::SystemTime,
) -> Vec<wefton_contracts::vendor_fault::QuotaWindowSample> {
    use wefton_contracts::codex_quota::limits;
    use wefton_contracts::vendor_fault::QuotaWindowSample;
    let mut samples = Vec::new();
    for limit in limits(payload) {
        for window in ["primary", "secondary"] {
            let Some(JsonValue::Object(values)) = limit.fields.get(window) else {
                continue;
            };
            let used_percent = number(values.get("usedPercent")).filter(|used| used.is_finite());
            let resets_at = number(values.get("resetsAt"))
                .filter(|resets| resets.is_finite() && *resets >= 0.0)
                .and_then(|resets| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let secs = resets as u64;
                    std::time::UNIX_EPOCH
                        .checked_add(std::time::Duration::from_secs(secs.min(1 << 40)))
                });
            samples.push(QuotaWindowSample {
                limit_id: limit.id.to_owned(),
                window: window.to_owned(),
                model_scope: limit.model_scope(),
                used_percent,
                resets_at,
                observed_at,
            });
        }
    }
    samples
}

fn number(value: Option<&JsonValue>) -> Option<f64> {
    use wefton_foundation::core_error::JsonNumber;
    match value {
        Some(JsonValue::Number(JsonNumber::Signed(n))) => Some(*n as f64),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n as f64),
        Some(JsonValue::Number(JsonNumber::Float(n))) => Some(*n),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc_client::{NotificationHandler, RequestBound};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct FakeChannel {
        handlers: Mutex<Vec<(String, NotificationHandler)>>,
        subscribed: Mutex<Vec<String>>,
    }

    impl FakeChannel {
        fn new() -> Self {
            Self {
                handlers: Mutex::new(Vec::new()),
                subscribed: Mutex::new(Vec::new()),
            }
        }
        fn notify(&self, method: &str, params: &JsonValue) {
            let mut handlers = self.handlers.lock().unwrap();
            let (name, handler) = handlers
                .iter_mut()
                .find(|(name, _)| name == method)
                .unwrap_or_else(|| panic!("no subscription for {method}"));
            handler(params, name);
        }
    }

    impl RpcChannel for FakeChannel {
        fn request(
            &self,
            _: &str,
            _: &JsonValue,
            _: &RequestBound,
        ) -> Result<JsonValue, WeftonError> {
            panic!("unused request")
        }
        fn notify(&self, _: &str, _: &JsonValue, _: &RequestBound) -> Result<(), WeftonError> {
            panic!("unused notify")
        }
        fn on_notification(&self, method: &str, handler: NotificationHandler) -> Unsubscribe {
            self.subscribed.lock().unwrap().push(method.to_owned());
            self.handlers
                .lock()
                .unwrap()
                .push((method.to_owned(), handler));
            Box::new(|| {})
        }
        fn on_request(&self, _: &str, _: crate::rpc_client::RequestHandler) -> Unsubscribe {
            Box::new(|| {})
        }
        fn exit_status(&self) -> Option<crate::rpc_client::RpcExit> {
            None
        }
        fn wait_exit(
            &self,
            _: &wefton_contracts::turn_contract::TurnDeadline,
        ) -> Result<crate::rpc_client::RpcExit, WeftonError> {
            panic!("unused wait_exit")
        }
        fn close(
            &self,
            _: wefton_contracts::platform_tree_records::TreeCloseMode,
            _: &wefton_contracts::turn_contract::TurnDeadline,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            panic!("unused close")
        }
    }

    const ACTIVITY_METHODS: [&str; 8] = [
        codex::ITEM_COMMAND_EXECUTION_OUTPUT_DELTA,
        codex::ITEM_COMMAND_EXECUTION_TERMINAL_INTERACTION,
        codex::ITEM_FILE_CHANGE_OUTPUT_DELTA,
        codex::ITEM_FILE_CHANGE_PATCH_UPDATED,
        codex::ITEM_MCP_TOOL_CALL_PROGRESS,
        codex::ITEM_REASONING_SUMMARY_TEXT_DELTA,
        codex::ITEM_REASONING_SUMMARY_PART_ADDED,
        codex::ITEM_REASONING_TEXT_DELTA,
    ];

    fn activity_params() -> JsonValue {
        JsonValue::Object(
            [
                ("threadId", "thread-1"),
                ("turnId", "turn-1"),
                ("itemId", "item-1"),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), JsonValue::String(value.to_owned())))
            .collect(),
        )
    }

    #[test]
    fn usage_notifications_are_subscribed_and_bounded() {
        for observe in [false, true] {
            let channel = FakeChannel::new();
            let (queue, _subscriptions) = register(&channel, observe);
            let params = JsonValue::Object(crate::structured_cli::parse_record(r#"{"threadId":"thread-1","turnId":"turn-1","tokenUsage":{"last":{"inputTokens":10,"cachedInputTokens":2,"secret":"discard"},"extra":"discard"},"secret":"discard"}"#).unwrap());
            channel.notify(codex::THREAD_TOKEN_USAGE, &params);
            let event =
                event_queue::next_event(&queue, Instant::now() + Duration::from_secs(1)).unwrap();
            assert_eq!(event.turn_id.as_deref(), Some("turn-1"));
            assert!(!format!("{:?}", event.data).contains("discard"));
        }
    }

    #[test]
    fn activity_notifications_are_queued_as_turn_events() {
        let channel = FakeChannel::new();
        let (queue, _subscriptions) = register(&channel, true);
        {
            let subscribed = channel.subscribed.lock().unwrap();
            for method in ACTIVITY_METHODS {
                assert!(
                    subscribed.iter().any(|name| name == method),
                    "{method} must be subscribed when observe_tools is true"
                );
            }
        }
        for method in ACTIVITY_METHODS {
            channel.notify(method, &activity_params());
            let event = event_queue::next_event(&queue, Instant::now() + Duration::from_secs(1))
                .unwrap_or_else(|_| panic!("{method} must queue a driver event"));
            assert_eq!(event.kind, DriverEventKind::TurnEvent, "{method}");
            assert_eq!(event.turn_id.as_deref(), Some("turn-1"), "{method}");
            let Some(JsonValue::Object(fields)) = event.data else {
                panic!("{method} event must carry method/params data")
            };
            assert_eq!(
                fields.get("method"),
                Some(&JsonValue::String(method.to_owned())),
                "{method}"
            );
        }
    }

    #[test]
    fn activity_notifications_are_not_subscribed_without_observe_tools() {
        let channel = FakeChannel::new();
        let _ = register(&channel, false);
        let subscribed = channel.subscribed.lock().unwrap();
        for method in ACTIVITY_METHODS {
            assert!(
                !subscribed.iter().any(|name| name == method),
                "{method} must not be subscribed when observe_tools is false"
            );
        }
    }
}

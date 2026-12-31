use super::NativeSession;
use crate::event_queue::{self, QueueEnd};
use crate::xport_native_rpc::wire::{self, CodexEvent, ObservedCodexEvent};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::turn_contract::{
    CancellationState, CleanupStatus, FailureClass, TurnEvent, TurnEventKind, TurnRequest,
    TurnResult, TurnStatus,
};
use wefton_execution_ports::transport::TurnActivity;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[rustfmt::skip]
fn failure(reason: &str) -> WeftonError {
    let message = match reason {
        "deadline_expired" => "The Wefton turn deadline expired before Codex reported an outcome.",
        "cancelled" => "The Codex turn was cancelled by Wefton.",
        _ => "Native RPC turn failed",
    };
    WeftonError { code: ErrorCode::IoError, message: message.into(), details: [("reason".into(), JsonValue::String(reason.into()))].into() }
}

#[rustfmt::skip]
pub(crate) fn unreadable_end_failure() -> WeftonError {
    WeftonError { code: ErrorCode::IoError, message: "Native RPC turn failed: the turn ended, reason not readable. The system did not say whether the memory limit was hit (policy.limits.memory.worker for a worker turn, policy.limits.memory.reviewer for a reviewer's turn); if it was, raise it with `project limits set memory.worker=<value>` (a reviewer's turn: `project limits set memory.reviewer=<value>`) / Native RPC turn 失敗：回合已結束，但讀不到原因。系統沒有回報是否碰到記憶體上限（工作者為 policy.limits.memory.worker，審查者為 policy.limits.memory.reviewer）；若是，請以 `project limits set memory.worker=<值>` 調高（審查者回合：`project limits set memory.reviewer=<值>`）".into(), details: [("reason".into(), JsonValue::String("end_reason_unreadable".into())), ("setting".into(), JsonValue::String("policy.limits.memory.worker".into())), ("command".into(), JsonValue::String("project limits set memory.worker=<value>".into()))].into() }
}

fn exited_failure(
    driver: &dyn crate::xport_native_rpc::NativeRpcDriver,
    stop: Option<wefton_execution_ports::process::LimitStop>,
    process_limit: Option<wefton_execution_ports::process::ProcessLimitEvidence>,
) -> WeftonError {
    let status = driver.exit_status();
    let program_exit = status.as_ref().is_some_and(|status| {
        status.signal.is_none()
            && status
                .exit_code
                .is_some_and(|code| (0..=125).contains(&code))
    });
    let mut error = if let Some(limit) = process_limit.filter(|limit| {
        limit.stopped_by_host
            && stop.as_ref().is_none_or(|stop| {
                stop.resource == wefton_execution_ports::process::LimitResource::Processes
            })
    }) {
        let mut error = failure("worker_process_limit");
        let tasks = limit.tasks;
        error.message = format!(
            "Wefton stopped the Codex app-server scope after it stayed at its {tasks}-task limit."
        );
        error.message.push_str(" Reduce tool parallelism or raise pidsLimit in sandbox.json for this role, then retry.");
        error
    } else if let Some(stop) = stop {
        stop.failure()
    } else if !program_exit && driver.end_reason_unreadable() {
        unreadable_end_failure()
    } else {
        let mut error = failure("process_exited");
        error.message = "The Codex app-server exited before reporting a turn outcome.".into();
        error
    };
    let typed_stop = error.details.contains_key("limitResource");
    if let Some(code) = status.as_ref().and_then(|status| status.exit_code) {
        error.details.insert(
            "exitCode".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(
                code.into(),
            )),
        );
        if !typed_stop {
            error.message.push_str(&format!(" Exit code {code}."));
        }
    }
    if let Some(signal) = status.as_ref().and_then(|status| status.signal.as_deref()) {
        error
            .details
            .insert("signal".into(), JsonValue::String(signal.into()));
        if !typed_stop {
            error.message.push_str(&format!(" Signal {signal}."));
        }
    }
    if !typed_stop
        && !error.details.contains_key("exitCode")
        && !error.details.contains_key("signal")
    {
        error
            .message
            .push_str(" The host did not record an exit code or signal.");
    }
    error
}

/// Whether the vendor answered quota during this turn: a window binding
/// this model that it called used up, whose reset lies ahead, or with no
/// reset named (the host ends that hold provisionally). A full window of
/// another model never turns a real end (killed for memory, process
/// limit) into "quota used up". The host re-derives the exact hold end
/// with the model; here only the answer matters.
fn quota_answered(
    windows: &[wefton_contracts::vendor_fault::QuotaWindowSample],
    model: Option<&str>,
    now: SystemTime,
) -> bool {
    !wefton_contracts::vendor_fault::quota_limits(windows, now, false, |window| {
        wefton_contracts::vendor_fault::window_binds_model(window, model)
    })
    .is_empty()
}

/// The turn the vendor used up and then went away on: the quota answer
/// wins over the exit that follows it, so the work waits, held, instead
/// of failing. Shaped like the vendor's own quota stop (same class,
/// windows and cleanup), so the host settles it the same way.
fn quota_exit_result(
    request: &TurnRequest,
    reply: Reply,
    quota_windows: Vec<wefton_contracts::vendor_fault::QuotaWindowSample>,
    tokens: &TurnTokens,
    started_at: Instant,
) -> TurnResult {
    TurnResult {
        failure_class: Some(FailureClass::QuotaExhausted),
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows,
        refusals: Vec::new(),
        ok: false,
        status: TurnStatus::Failed,
        reply: Some(reply.finish(Vec::new())),
        reason: Some("quota_exhausted".into()),
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(),
        addressed_message_ids: Vec::new(),
        duration_ms: u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        exit_code: None,
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage: tokens.finish(),
    }
}

/// Tracks the thread-total baseline at the first usage update in this turn.
#[derive(Default)]
struct TurnTokens {
    base: Option<[Option<u64>; 4]>,
    latest: Option<[Option<u64>; 4]>,
    last_only: Option<[Option<u64>; 4]>,
    invalid: bool,
    baseline_required: bool,
}

impl TurnTokens {
    fn update(&mut self, params: &JsonValue) {
        fn object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
            if let JsonValue::Object(map) = value {
                Some(map)
            } else {
                None
            }
        }
        fn counts(value: Option<&JsonValue>) -> [Option<u64>; 4] {
            let map = value.and_then(object);
            [
                "inputTokens",
                "cachedInputTokens",
                "outputTokens",
                "totalTokens",
            ]
            .map(|key| match map.and_then(|map| map.get(key)) {
                Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n)))
                    if *n <= 9_007_199_254_740_991 =>
                {
                    Some(*n)
                }
                _ => None,
            })
        }
        let usage = object(params)
            .and_then(|map| map.get("tokenUsage"))
            .and_then(object);
        let totals = counts(usage.and_then(|map| map.get("total")));
        let last = counts(usage.and_then(|map| map.get("last")));
        if self.last_only.is_some() {
            self.invalid = true;
            return;
        }
        if totals.iter().all(Option::is_none) {
            if self.baseline_required || self.latest.is_some() {
                self.invalid = true;
            } else {
                self.last_only = Some(last);
            }
            return;
        }
        if self.base.is_none() && self.baseline_required {
            self.invalid = true;
        }
        if self.base.is_none() {
            self.base = Some(std::array::from_fn(|i| {
                totals[i].zip(last[i]).and_then(|(a, b)| a.checked_sub(b))
            }));
        }
        if let Some(prior) = self
            .latest
            .or_else(|| self.baseline_required.then_some(self.base).flatten())
        {
            for i in 0..4 {
                if prior[i].is_some() && totals[i].is_none() {
                    self.invalid = true;
                }
                if let Some((before, after)) = prior[i].zip(totals[i]) {
                    match after.checked_sub(before) {
                        Some(0) => {} // a repeated update
                        Some(delta) if Some(delta) == last[i] => {}
                        _ => self.invalid = true,
                    }
                }
            }
        }
        self.latest = Some(totals);
    }

    fn finish(&self) -> Option<wefton_contracts::turn_contract::TurnUsage> {
        if self.invalid {
            return None;
        }
        let counts: [Option<u64>; 4] = if let Some(last) = self.last_only {
            last
        } else {
            let (base, latest) = (self.base?, self.latest?);
            std::array::from_fn(|i| latest[i].zip(base[i]).and_then(|(a, b)| a.checked_sub(b)))
        };
        let [input, cached, output, total] = counts;
        let cached = cached.filter(|cached| input.is_none_or(|input| *cached <= input));
        if input.is_none() && cached.is_none() && output.is_none() && total.is_none() {
            return None;
        }
        Some(wefton_contracts::turn_contract::TurnUsage {
            counters: wefton_contracts::usage_records::TokenCounters {
                input_count: input,
                output_count: output,
                cache_read_count: cached,
                cache_write_count: None,
                total_count: total,
            },
            source: "openai.codex".into(),
            model: None,
            providers: Vec::new(),
            reasoning_count: None,
            requests: None,
        })
    }
}

#[derive(Default)]
struct Reply {
    messages: Vec<(String, String)>,
}

impl Reply {
    fn message(&mut self, id: String) -> &mut String {
        let index = self.messages.iter().position(|(item, _)| item == &id);
        let index = index.unwrap_or_else(|| {
            self.messages.push((id, String::new()));
            self.messages.len() - 1
        });
        &mut self.messages[index].1
    }

    fn finish(mut self, terminal: Vec<(String, String)>) -> String {
        let mut cursor = 0;
        for (index, (id, text)) in terminal.iter().enumerate() {
            if let Some(pos) = self.messages.iter().position(|(item, _)| item == id) {
                if self.messages[pos].1.is_empty() {
                    self.messages[pos].1 = text.clone();
                }
                cursor = cursor.max(pos + 1);
            } else {
                let target = terminal[index + 1..]
                    .iter()
                    .find_map(|(next, _)| self.messages.iter().position(|(item, _)| item == next))
                    .unwrap_or(self.messages.len())
                    .max(cursor);
                self.messages.insert(target, (id.clone(), text.clone()));
                cursor = target + 1;
            }
        }
        let slots: Vec<_> = self
            .messages
            .iter()
            .enumerate()
            .filter_map(|(index, (id, _))| {
                terminal
                    .iter()
                    .any(|(terminal_id, _)| terminal_id == id)
                    .then_some(index)
            })
            .collect();
        let mut ordered: Vec<_> = slots
            .iter()
            .map(|&index| self.messages[index].clone())
            .collect();
        ordered.sort_by_key(|(id, _)| {
            terminal
                .iter()
                .position(|(terminal_id, _)| terminal_id == id)
        });
        for (index, message) in slots.into_iter().zip(ordered) {
            self.messages[index] = message;
        }
        self.messages
            .into_iter()
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    session: &NativeSession,
    request: &TurnRequest,
    cancel: &dyn CancellationState,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    held: &wefton_foundation::redact::HeldValueRegistry,
    on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
    emit: &mut dyn FnMut(TurnEvent),
    activity: &mut dyn FnMut(TurnActivity),
    model: Option<&str>,
) -> Result<TurnResult, WeftonError> {
    let result = run_turn(session, request, cancel, clock, held, on_accept, emit, activity, model);
    if result.as_ref().is_err_and(|error| {
        !error.details.contains_key("limitResource")
            && !matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "worker_process_limit")
    }) {
        // A memory stop with a live root notes the kill and keeps the
        // turn's own error; only a dead root upgrades it to the stop.
        if let Some(noted) = crate::captured_child::check_limit_stop_or_note(session.driver.limit_stop_reason(), !session.driver.has_exited())? {
            emit(event_for(request, TurnEventKind::Progress { detail: crate::captured_child::memory_kill_note(&noted) }, clock));
        }
    }
    result
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
fn run_turn(
    session: &NativeSession,
    request: &TurnRequest,
    cancel: &dyn CancellationState,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    held: &wefton_foundation::redact::HeldValueRegistry,
    on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
    emit: &mut dyn FnMut(TurnEvent),
    activity: &mut dyn FnMut(TurnActivity),
    model: Option<&str>,
) -> Result<TurnResult, WeftonError> {
    let started_at = Instant::now();
    let original_processes = session.driver.process_members();
    let queue = session.driver.subscribe(&request.runtime_session_id)?;
    let baseline = session.token_total.lock().unwrap_or_else(|p| p.into_inner()).take();
    // A rejected turn start still carries the vendor's error channel:
    // mask it of the task here, before anything was said.
    let accepted = session.driver.send_turn_with_receipt(&request.runtime_session_id, &request.text, &request.deadline, cancel, &mut || activity(TurnActivity::PromptHandedOver)).map_err(|mut error| {
        use wefton_contracts::vendor_fault::{VENDOR_WORDS_DETAIL_KEY, VendorWords};
        if !error.details.contains_key(VENDOR_WORDS_DETAIL_KEY)
            && let Some(JsonValue::String(message)) = error.details.get("message")
            && !message.trim().is_empty()
            && let Some(words) = VendorWords::from_vendor_channel(message, &[request.text.as_str(), ""])
        {
            error.details.insert(
                VENDOR_WORDS_DETAIL_KEY.into(),
                JsonValue::String(words.masked_text().to_owned()),
            );
        }
        error
    })?;
    activity(TurnActivity::RuntimeActivity);
    if accepted.turn_id.is_empty() { return Err(failure("transport_accept_unconfirmed")); }
    on_accept(&accepted.turn_id)?;
    super::lifecycle::accepted(session, &request.turn_id, &accepted.turn_id);
    let mut reply = Reply::default();
    let mut saw_start = false;
    let mut tokens = TurnTokens { base: baseline, baseline_required: true, ..TurnTokens::default() };
    let mut tools = std::collections::BTreeMap::<String, bool>::new();
    let mut quota_windows: Vec<wefton_contracts::vendor_fault::QuotaWindowSample> = Vec::new();
    let mut silence_poll_ms = 20;
    let (error, status) = loop {
        if let Some(error) = session.failure.lock().unwrap_or_else(|p| p.into_inner()).take() { break (error, TurnStatus::Failed); }
        if cancel.is_cancelled() { break (failure("cancelled"), TurnStatus::Cancelled); }
        let now = Instant::now();
        if now >= request.deadline.expires_at { break (failure("deadline_expired"), TurnStatus::TimedOut); }
        let until = request.deadline.expires_at.min(now + Duration::from_millis(silence_poll_ms));
        let event = match event_queue::next_event(&queue, until) {
            Ok(event) => {
                silence_poll_ms = 20;
                event
            }
            Err(QueueEnd::DeadlineElapsed) if !session.driver.has_exited() => {
                silence_poll_ms = (silence_poll_ms * 2).min(80);
                continue;
            }
            Err(QueueEnd::Closed | QueueEnd::DeadlineElapsed) => {
                // Linux returns the memory stop once. Use that same evidence
                // for both quota precedence and the failure shown to the user.
                let stop = session.driver.limit_stop_reason();
                let process_limit = session.driver.process_limit();
                if stop.is_none()
                    && !process_limit.is_some_and(|limit| limit.stopped_by_host)
                    && quota_answered(&quota_windows, model, clock.now())
                {
                    let mut settled = quota_exit_result(
                        request,
                        reply,
                        quota_windows,
                        &tokens,
                        started_at,
                    );
                    // The quota answer stands, but the stop is verified
                    // only after the driver really went away.
                    if !session.driver.has_exited() {
                        settled.cleanup = CleanupStatus::CleanupUnconfirmed;
                    }
                    return Ok(settled);
                }
                break (exited_failure(&*session.driver, stop, process_limit), TurnStatus::Failed);
            }
        };
        let Some(JsonValue::Object(fields)) = event.data else { break (failure("malformed_notification"), TurnStatus::Failed); };
        let (Some(JsonValue::String(method)), Some(params)) = (fields.get("method"), fields.get("params")) else { break (failure("malformed_notification"), TurnStatus::Failed); };
        if method == crate::xport_native_rpc::codex::THREAD_TOKEN_USAGE {
            if let JsonValue::Object(fields) = params
                && matches!(fields.get("threadId"), Some(JsonValue::String(id)) if id == &request.runtime_session_id)
                && matches!(fields.get("turnId"), Some(JsonValue::String(id)) if id == &accepted.turn_id)
            { tokens.update(params); *session.token_total.lock().unwrap_or_else(|p| p.into_inner()) = tokens.latest; }
            continue;
        }
        if method=="account/rateLimits/updated" {
            if let Some(payload) = crate::xport_native_rpc::quota_fields(params) {
                // Carry one observation per window, including updates received
                // before turn/started. Reserve room for the two account windows.
                const MAX_SIDE_WINDOWS: usize = 128;
                for update in crate::xport_native_rpc::window_samples(&payload, clock.now()) {
                    if let Some(prior) = quota_windows.iter_mut().find(|prior| {
                        prior.limit_id == update.limit_id && prior.window == update.window
                    }) {
                        if prior.observed_at <= update.observed_at {
                            *prior = update;
                        }
                    } else if quota_windows.len() < MAX_SIDE_WINDOWS
                        || update.limit_id == wefton_contracts::codex_quota::ACCOUNT_LIMIT
                    {
                        quota_windows.push(update);
                    }
                }
                if saw_start {
                    let detail = JsonValue::Object([
                        ("kind".into(), JsonValue::String(method.clone())),
                        ("payload".into(), payload),
                    ].into());
                    emit(event_for(request, TurnEventKind::Progress { detail }, clock));
                }
            }
            continue;
        }
        let Ok(decoded) = wire::decode_event_for_progress(method, params, session.verified_progress) else {
            break (failure("malformed_notification"), TurnStatus::Failed);
        };
        let decoded = match decoded {
            ObservedCodexEvent::Tool { thread_id, turn_id, item_id, completed, command } => {
                if !saw_start || thread_id != request.runtime_session_id || turn_id != accepted.turn_id { continue; }
                let kind = if completed {
                    match tools.get_mut(&item_id) {
                        Some(done) if !*done => { *done = true; TurnEventKind::ToolEnd { activity_id: item_id } }
                        _ => continue,
                    }
                } else if let std::collections::btree_map::Entry::Vacant(entry) = tools.entry(item_id.clone()) {
                    entry.insert(false);
                    if let Some(command) = command {
                        emit(event_for(request, crate::tool_fact::command(&item_id, &command, held), clock));
                    }
                    TurnEventKind::ToolStart { activity_id: item_id }
                } else {
                    continue;
                };
                emit(event_for(request, kind, clock));
                continue;
            }
            ObservedCodexEvent::Activity { thread_id, turn_id, item_id } => {
                if !saw_start || thread_id != request.runtime_session_id || turn_id != accepted.turn_id { continue; }
                let kind = if tools.contains_key(&item_id) { crate::tool_fact::output(&item_id) }
                    else { TurnEventKind::Progress { detail: JsonValue::Object([("item_id".into(), JsonValue::String(item_id))].into()) } };
                emit(event_for(request, kind, clock));
                continue;
            }
            ObservedCodexEvent::Ordinary(event) => event,
            ObservedCodexEvent::Ignored => continue,
        };
        let (thread_id, turn_id) = match &decoded {
            CodexEvent::Turn { thread_id, turn_id, .. } | CodexEvent::Text { thread_id, turn_id, .. }
            | CodexEvent::ItemCompleted { thread_id, turn_id, .. } => (thread_id, turn_id),
        };
        if thread_id == &request.runtime_session_id && session.driver.compacted_turn(turn_id) { continue; }
        if thread_id != &request.runtime_session_id || turn_id != &accepted.turn_id { break (failure("unknown_turn_id"), TurnStatus::Failed); }
        let kind = match decoded {
            CodexEvent::Turn { completed: false, .. } if !saw_start => { saw_start = true; TurnEventKind::Started }
            CodexEvent::Text { item_id, delta, .. } if saw_start => {
                reply.message(item_id).push_str(&delta);
                TurnEventKind::Text { text: delta }
            }
            CodexEvent::ItemCompleted { message, .. } if saw_start => {
                if let Some((id, text)) = message {
                    activity(TurnActivity::RuntimeActivity);
                    *reply.message(id) = text;
                }
                continue;
            }
            CodexEvent::Turn { completed: true, status, failure_class, error_message, messages, .. } if saw_start => {
                if let (Some(before), Some(after)) = (&original_processes, session.driver.process_members()) {
                    let mut names: Vec<_> = after.into_iter().filter(|entry| !before.contains(entry)).map(|(_, name)| wefton_foundation::redact::scrub_secrets(&name, held)).collect();
                    names.sort();
                    names.dedup();
                    if !names.is_empty() {
                        emit(event_for(request, TurnEventKind::Progress { detail: JsonValue::Object([
                            ("kind".into(), JsonValue::String("running_processes".into())),
                            ("names".into(), JsonValue::Array(names.into_iter().map(JsonValue::String).collect())),
                        ].into()) }, clock));
                    }
                }
                // A memory stop with a live root notes the kill and the
                // completed turn stands; only a dead root loses it.
                if let Some(noted) = crate::captured_child::check_limit_stop_or_note(session.driver.limit_stop_reason(), !session.driver.has_exited())? {
                    emit(event_for(request, TurnEventKind::Progress { detail: crate::captured_child::memory_kill_note(&noted) }, clock));
                }
                let turn_status = match status.as_str() {
                    "completed" => TurnStatus::Completed,
                    "interrupted" => TurnStatus::Cancelled,
                    "failed" => TurnStatus::Failed,
                    _ => break (failure("malformed_notification"), TurnStatus::Failed),
                };
                let reply = reply.finish(messages);
                // The vendor's error channel, masked of everything standing
                // in the task text or in the answer: word readers never
                // classify those. Computed before the class, so the prose
                // fallback below reads the same masked words.
                let masked_message = (turn_status == TurnStatus::Failed)
                    .then(|| {
                        error_message.as_deref().and_then(|message| {
                            let safe = wefton_foundation::redact::scrub_secrets(message, held);
                            wefton_contracts::vendor_fault::VendorWords::from_vendor_channel(
                                &safe,
                                &[request.text.as_str(), reply.as_str()],
                            )
                            .map(|words| words.masked_text().to_owned())
                        })
                    })
                    .flatten();
                let now = clock.now();
                let error_object = crate::rpc_client::to_json(params);
                let typed_limit = (turn_status == TurnStatus::Failed)
                    .then(|| crate::vendor_diagnostic::structured_error(
                        "openai.codex", &error_object["turn"]["error"], now,
                    ))
                    .flatten();
                // The kind comes from the vendor's field; the older
                // `error.code` reading only fills the gap it leaves.
                let failure_class = failure_class.or_else(|| {
                    (status == "failed" && session.verified_progress && wire::model_not_found(params))
                        .then_some(FailureClass::ModelNotFound)
                });
                // The vendor's untyped words: where no typed error info
                // rides along, Codex reports a missing sign-in in prose.
                // Treat this like the other
                // vendors': no retry loop, the seat waits for a sign-in.
                let failure_class = failure_class.or_else(|| {
                    if status != "failed" {
                        return None;
                    }
                    let message = masked_message.as_deref()?;
                    crate::vendor_diagnostic::class(
                        "openai.codex",
                        crate::vendor_diagnostic::Channel::StartupStderr,
                        message,
                    )
                });
                // An unknown typed value is no class, kept for display in
                // the reason, never classified.
                let unknown_info = (status == "failed" && failure_class.is_none())
                    .then(|| wire::codex_error_info_name(params))
                    .flatten();
                let failure_reason = if failure_class == Some(FailureClass::AuthFailed) {
                    "runtime_authentication_required"
                } else if failure_class == Some(FailureClass::ModelNotFound) {
                    "model_not_found"
                } else if let Some(name) = unknown_info.as_deref() {
                    name
                } else {
                    status.as_str()
                };
                let kind = match turn_status {
                    TurnStatus::Completed => TurnEventKind::Completed { reply: reply.clone() },
                    TurnStatus::Cancelled => TurnEventKind::Failed { reason: "interrupted".into() },
                    _ => TurnEventKind::Failed { reason: if failure_class == Some(FailureClass::AuthFailed) { failure_reason.into() } else { "runtime_failed".into() } },
                };
                let ok = turn_status == TurnStatus::Completed;
                // The vendor's error channel, masked of everything standing
                // in the task text or in the answer; it rides the result
                // for the host, and the progress keeps its display form.
                let failure_detail = if turn_status == TurnStatus::Failed {
                    typed_limit.as_ref().map(|(_, words)| *words).filter(|words| !words.is_empty())
                        .or(error_message.as_deref()).and_then(|message| {
                        let safe = wefton_foundation::redact::scrub_secrets(message, held);
                        wefton_contracts::vendor_fault::VendorWords::from_vendor_channel(
                            &safe,
                            &[request.text.as_str(), reply.as_str()],
                        )
                        .map(|words| words.masked_text().to_owned())
                    })
                } else {
                    None
                };
                if turn_status == TurnStatus::Failed {
                    let mut detail = std::collections::BTreeMap::from([
                        ("kind".into(), JsonValue::String("native_rpc_terminal".into())),
                        ("method".into(), JsonValue::String(method.clone())),
                    ]);
                    if let Some(words) = failure_detail.as_deref() {
                        detail.insert("error_message".into(), JsonValue::String(wefton_foundation::runtime_diag::turn_reason(words)));
                    }
                    emit(event_for(request, TurnEventKind::Progress { detail: JsonValue::Object(detail) }, clock));
                }
                emit(event_for(request, kind, clock));
                // The windows the turn saw ride along: the host's one
                // function ends the hold on the vendor's clock, not on
                // parsed words.
                let mut result = TurnResult {
                    failure_class,
                    failure_detail,
                    failure_retry_after_ms: None,
                    quota_windows,
                    refusals: Vec::new(),
                    ok,
                    status: turn_status,
                    reply: Some(reply),
                    reason: if ok { None } else { Some(failure_reason.into()) },
                    turn_id: request.turn_id.clone(),
                    runtime_session_id: request.runtime_session_id.clone(),
                    request_message_ids: request.prompt_member_ids.clone(),
                    addressed_message_ids: if ok { request.prompt_member_ids.clone() } else { Vec::new() },
                    duration_ms: u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
                    exit_code: None,
                    os_error_code: None,
                    cleanup: CleanupStatus::VerifiedStopped,
                    usage: tokens.finish(),
                };
                if let Some((diagnostic, _)) = typed_limit {
                    // A reset in the error can date a full window. It
                    // does not establish a second, account-wide limit.
                    let model = result.usage.as_ref().and_then(|usage| usage.model.as_deref()).or(model);
                    if quota_answered(&result.quota_windows, model, now) {
                        result.failure_class = Some(FailureClass::QuotaExhausted);
                        for window in &mut result.quota_windows {
                            if window.resets_at.is_none()
                                && window.used_percent.is_some_and(|used| used >= 100.0)
                                && wefton_contracts::vendor_fault::window_binds_model(window, model)
                            {
                                window.resets_at = diagnostic.reset_at;
                            }
                        }
                    } else {
                        crate::vendor_diagnostic::apply_limit(&mut result, "openai.codex", diagnostic, now);
                    }
                }
                return Ok(result);
            }
            _ => break (failure("malformed_notification"), TurnStatus::Failed),
        };
        emit(event_for(request, kind, clock));
    };
    let reply = reply.finish(Vec::new());
    if reply.trim().is_empty() || error.details.contains_key("limitResource") {
        return Err(error);
    }
    // A memory stop with a live root notes the kill and the partial
    // turn stands; only a dead root loses it.
    if let Some(noted) = crate::captured_child::check_limit_stop_or_note(session.driver.limit_stop_reason(), !session.driver.has_exited())? {
        emit(event_for(request, TurnEventKind::Progress { detail: crate::captured_child::memory_kill_note(&noted) }, clock));
    }
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => error.message.clone(),
    };
    Ok(TurnResult {
        ok: false, status, reply: Some(reply), reason: Some(reason),
        failure_class: None, failure_detail: None, failure_retry_after_ms: None,
        quota_windows, refusals: Vec::new(), turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(), addressed_message_ids: Vec::new(),
        duration_ms: u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        exit_code: None, os_error_code: None, cleanup: CleanupStatus::CleanupUnconfirmed, usage: tokens.finish(),
    })
}

#[rustfmt::skip]
fn event_for(request: &TurnRequest, event: TurnEventKind, clock: &dyn wefton_execution_ports::clock::ClockPort) -> TurnEvent {
    TurnEvent { turn_id: request.turn_id.clone(), runtime_session_id: request.runtime_session_id.clone(), request_message_ids: request.prompt_member_ids.clone(), observed_at: clock.now(), event }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp_driver::{AcceptanceStatus, DriverCapabilityReport, TurnAcceptance};
    use crate::event_queue::{DriverEvent, DriverEventKind};
    use crate::xport_native_rpc::NativeRpcDriver;
    use wefton_contracts::turn_contract::{
        CancellationState, TurnDeadline, TurnRequest, TurnStatus, default_turn_timeouts,
    };
    use wefton_execution_ports::clock::ClockPort;

    struct FakeDriver {
        queue: std::sync::Arc<crate::event_queue::EventQueue<DriverEvent>>,
        exited: bool,
        pending_oom: std::sync::atomic::AtomicBool,
        process_limit: Option<wefton_execution_ports::process::ProcessLimitEvidence>,
        processes: std::sync::Mutex<std::collections::VecDeque<Vec<(u32, String)>>>,
    }

    fn unused<T>() -> Result<T, WeftonError> {
        panic!("unused driver method")
    }

    impl NativeRpcDriver for FakeDriver {
        fn probe(
            &self,
            _: std::time::SystemTime,
            _: &TurnDeadline,
            _: &dyn CancellationState,
        ) -> Result<DriverCapabilityReport, WeftonError> {
            unused()
        }
        fn start_session(
            &self,
            _: Option<&std::path::Path>,
            _: Option<&str>,
            _: &TurnDeadline,
            _: &dyn CancellationState,
        ) -> Result<String, WeftonError> {
            unused()
        }
        fn resume_session(
            &self,
            _: &str,
            _: &TurnDeadline,
            _: &dyn CancellationState,
        ) -> Result<String, WeftonError> {
            unused()
        }
        fn send_turn(
            &self,
            _: &str,
            _: &str,
            _: &TurnDeadline,
            _: &dyn CancellationState,
        ) -> Result<TurnAcceptance, WeftonError> {
            Ok(TurnAcceptance {
                turn_id: "turn-1".into(),
                status: AcceptanceStatus::Accepted,
            })
        }
        fn subscribe(
            &self,
            _: &str,
        ) -> Result<std::sync::Arc<crate::event_queue::EventQueue<DriverEvent>>, WeftonError>
        {
            Ok(self.queue.clone())
        }
        fn interrupt_turn(&self, _: &str, _: &str, _: &TurnDeadline) -> Result<(), WeftonError> {
            unused()
        }
        fn has_exited(&self) -> bool {
            self.exited
        }
        fn limit_stop_reason(&self) -> Option<wefton_execution_ports::process::LimitStop> {
            use wefton_execution_ports::process::{LimitResource, LimitStop};
            // Linux reports a memory stop once, even though the receipt stays readable.
            self.pending_oom
                .swap(false, std::sync::atomic::Ordering::AcqRel)
                .then(|| LimitStop::new(LimitResource::Memory, None, None))
        }
        fn process_limit(&self) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
            self.process_limit
        }
        fn process_members(&self) -> Option<Vec<(u32, String)>> {
            self.processes.lock().unwrap().pop_front()
        }
        fn steer(
            &self,
            _: &wefton_contracts::steer::SteerRequest,
            _: &TurnDeadline,
            _: &dyn CancellationState,
        ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
            unused()
        }
        fn interrupt(
            &self,
            _: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<TurnResult, WeftonError> {
            unused()
        }
        fn cancel(
            &self,
            _: &wefton_contracts::turn_contract::CancellationRequest,
            _: &dyn CancellationState,
        ) -> Result<TurnResult, WeftonError> {
            unused()
        }
        fn shutdown(
            &self,
            _: wefton_contracts::platform_tree_records::TreeCloseMode,
            _: &TurnDeadline,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            unused()
        }
    }

    struct FakeClock;
    impl ClockPort for FakeClock {
        fn now(&self) -> std::time::SystemTime {
            std::time::SystemTime::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {}
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            unused()
        }
    }

    struct NeverCancelled;
    impl CancellationState for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn cancellation(&self) -> Option<wefton_contracts::turn_contract::CancellationRequest> {
            None
        }
    }

    fn textfield(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    fn driver_event(method: &str, params: JsonValue) -> DriverEvent {
        DriverEvent {
            kind: DriverEventKind::TurnEvent,
            turn_id: Some("turn-1".into()),
            data: Some(JsonValue::Object(
                [
                    ("method".into(), textfield(method)),
                    ("params".into(), params),
                ]
                .into_iter()
                .collect(),
            )),
        }
    }

    fn turn_params(status: &str) -> JsonValue {
        JsonValue::Object(
            [
                ("threadId".into(), textfield("thread-1")),
                (
                    "turn".into(),
                    JsonValue::Object(
                        [
                            ("id".into(), textfield("turn-1")),
                            ("status".into(), textfield(status)),
                            ("items".into(), JsonValue::Array(vec![])),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                ),
            ]
            .into_iter()
            .collect(),
        )
    }

    #[test]
    fn codex_turn_usage_uses_thread_baseline_and_rejects_reset() {
        let value = |total: u64, last: u64, cached: u64, last_cached: u64| {
            let text = format!(
                r#"{{"tokenUsage":{{"total":{{"inputTokens":{total},"cachedInputTokens":{cached},"outputTokens":0,"totalTokens":{total}}},"last":{{"inputTokens":{last},"cachedInputTokens":{last_cached},"outputTokens":0,"totalTokens":{last}}}}}}}"#
            );
            JsonValue::Object(crate::structured_cli::parse_record(&text).unwrap())
        };
        let last_only = JsonValue::Object(crate::structured_cli::parse_record(r#"{"tokenUsage":{"last":{"inputTokens":123,"cachedInputTokens":23,"outputTokens":7,"totalTokens":130}}}"#).unwrap());
        let mut single = TurnTokens::default();
        single.update(&last_only);
        assert_eq!(single.finish().unwrap().counters.cache_read_count, Some(23));
        single.update(&last_only);
        assert!(
            single.finish().is_none(),
            "repeated last-only updates cannot be deduplicated"
        );
        // The new turn can begin with the preceding request re-sent under
        // its new ID. Its last value must not be included a second time.
        let mut replay = TurnTokens {
            base: Some([Some(110), Some(52), Some(0), Some(110)]),
            baseline_required: true,
            ..TurnTokens::default()
        };
        replay.update(&value(110, 10, 52, 2));
        replay.update(&value(130, 20, 60, 8));
        let result = replay.finish().unwrap().counters;
        assert_eq!(result.input_count, Some(20));
        assert_eq!(result.cache_read_count, Some(8));
        let mut resumed = TurnTokens {
            baseline_required: true,
            ..TurnTokens::default()
        };
        resumed.update(&value(110, 10, 52, 2));
        assert!(resumed.finish().is_none());
        let mut usage = TurnTokens::default();
        usage.update(&value(110, 10, 52, 2));
        usage.update(&value(110, 10, 52, 2));
        usage.update(&value(130, 20, 60, 8));
        let counters = usage.finish().unwrap().counters;
        assert_eq!(counters.input_count, Some(30));
        assert_eq!(counters.cache_read_count, Some(10));
        usage.update(&value(5, 5, 1, 1));
        assert!(usage.finish().is_none());
        let mut gap = TurnTokens::default();
        gap.update(&value(110, 10, 52, 2));
        gap.update(&value(150, 20, 65, 8));
        assert!(
            gap.finish().is_none(),
            "a missing update cannot be attributed to this turn"
        );
        let mut malformed = TurnTokens::default();
        malformed.update(&value(110, 10, 52, 2));
        malformed.update(&JsonValue::Object(Default::default()));
        malformed.update(&value(150, 20, 65, 8));
        assert!(
            malformed.finish().is_none(),
            "a missing intermediate total cannot hide a gap"
        );
    }

    #[test]
    fn activity_notifications_emit_progress_turn_events() {
        use crate::xport_native_rpc::codex;
        let methods = [
            codex::ITEM_COMMAND_EXECUTION_OUTPUT_DELTA,
            codex::ITEM_COMMAND_EXECUTION_TERMINAL_INTERACTION,
            codex::ITEM_FILE_CHANGE_OUTPUT_DELTA,
            codex::ITEM_FILE_CHANGE_PATCH_UPDATED,
            codex::ITEM_MCP_TOOL_CALL_PROGRESS,
            codex::ITEM_REASONING_SUMMARY_TEXT_DELTA,
            codex::ITEM_REASONING_SUMMARY_PART_ADDED,
            codex::ITEM_REASONING_TEXT_DELTA,
        ];
        for method in methods {
            let queue = std::sync::Arc::new(event_queue::new_event_queue());
            event_queue::push_event(
                &queue,
                driver_event(codex::TURN_STARTED, turn_params("inProgress")),
            );
            let usage = |thread: &str, turn: &str| {
                let payload = format!(
                    r#"{{"threadId":"{thread}","turnId":"{turn}","tokenUsage":{{"total":{{"inputTokens":110,"cachedInputTokens":52,"outputTokens":3,"totalTokens":113}},"last":{{"inputTokens":10,"cachedInputTokens":2,"outputTokens":3,"totalTokens":13}}}}}}"#
                );
                JsonValue::Object(crate::structured_cli::parse_record(&payload).unwrap())
            };
            let replay = JsonValue::Object(crate::structured_cli::parse_record(
                r#"{"threadId":"thread-1","turnId":"turn-1","tokenUsage":{"total":{"inputTokens":100,"cachedInputTokens":50,"outputTokens":0,"totalTokens":100},"last":{"inputTokens":10,"cachedInputTokens":2,"outputTokens":0,"totalTokens":10}}}"#,
            ).unwrap());
            for params in [
                replay,
                usage("other", "turn-1"),
                usage("thread-1", "other"),
                usage("thread-1", "turn-1"),
                usage("thread-1", "turn-1"),
            ] {
                event_queue::push_event(&queue, driver_event(codex::THREAD_TOKEN_USAGE, params));
            }
            event_queue::push_event(
                &queue,
                driver_event(
                    method,
                    JsonValue::Object(
                        [
                            ("threadId".into(), textfield("thread-1")),
                            ("turnId".into(), textfield("turn-1")),
                            ("itemId".into(), textfield("item-1")),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                ),
            );
            event_queue::push_event(
                &queue,
                driver_event(codex::TURN_COMPLETED, turn_params("completed")),
            );
            let session = super::super::NativeSession {
                verified_progress: true,
                driver: std::sync::Arc::new(FakeDriver {
                    queue,
                    exited: false,
                    pending_oom: false.into(),
                    process_limit: None,
                    processes: Default::default(),
                }),
                turn_lock: std::sync::Mutex::new(()),
                token_total: std::sync::Mutex::new(Some([Some(100), Some(50), Some(0), Some(100)])),
                state: std::sync::Mutex::new(super::super::lifecycle::State::default()),
                changed: std::sync::Condvar::new(),
                closed: std::sync::Mutex::new(None),
                failure: std::sync::Arc::new(std::sync::Mutex::new(None)),
                stderr: Default::default(),
            };
            let request = TurnRequest {
                project_id: "p1".into(),
                agent_id: "a1".into(),
                message_id: "m1".into(),
                turn_id: "turn-1".into(),
                runtime_session_id: "thread-1".into(),
                context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
                effort: None,
                text: "prompt".into(),
                prompt_member_ids: vec!["m1".into()],
                timeouts: default_turn_timeouts(),
                deadline: TurnDeadline {
                    expires_at: Instant::now() + Duration::from_secs(30),
                    cleanup_budget: Duration::from_secs(1),
                },
                cancellation_ref: "cancel".into(),
            };
            let mut emitted: Vec<TurnEventKind> = Vec::new();
            let result = run(
                &session,
                &request,
                &NeverCancelled,
                &FakeClock,
                &wefton_foundation::redact::held_value_registry(),
                &mut |_| Ok(()),
                &mut |event| emitted.push(event.event),
                &mut |_| {},
                None,
            );
            let result = result
                .unwrap_or_else(|e| panic!("{method} run failed: {} {:?}", e.message, e.code));
            assert_eq!(result.status, TurnStatus::Completed, "{method}");
            let counters = result.usage.expect("matching usage is recorded").counters;
            assert_eq!(counters.input_count, Some(10));
            assert_eq!(counters.cache_read_count, Some(2));
            assert_eq!(counters.output_count, Some(3));
            assert!(
                emitted.iter().any(|kind| matches!(
                    kind,
                    TurnEventKind::Progress { detail: JsonValue::Object(map) }
                        if map.get("item_id") == Some(&textfield("item-1"))
                )),
                "{method} must emit a Progress turn event, got {emitted:?}"
            );
        }
    }

    #[test]
    fn terminal_order_inserts_missing_prefix() {
        let mut reply = Reply::default();
        reply.message("b".into()).push_str("second");
        assert_eq!(
            reply.finish(vec![
                ("a".into(), "first".into()),
                ("b".into(), "second".into())
            ]),
            "first\n\nsecond"
        );
    }

    #[test]
    fn terminal_order_reorders_streamed_items() {
        let mut reply = Reply::default();
        reply.message("b".into()).push_str("second");
        reply.message("stream-only".into()).push_str("middle");
        reply.message("a".into()).push_str("first");
        assert_eq!(
            reply.finish(vec![
                ("a".into(), "first".into()),
                ("b".into(), "second".into())
            ]),
            "first\n\nmiddle\n\nsecond"
        );
    }

    #[test]
    fn partial_terminal_snapshot_fills_missing_items_without_replacing_streamed_text() {
        let mut reply = Reply::default();
        reply.message("first".into()).push_str("early");
        reply.message("second".into()).push_str("streamed");
        assert_eq!(
            reply.finish(vec![
                ("second".into(), "streamed".into()),
                ("third".into(), "terminal only".into()),
            ]),
            "early\n\nstreamed\n\nterminal only"
        );
    }

    #[test]
    fn an_unreadable_end_names_the_limit_and_the_setting_bilingual() {
        let error = super::unreadable_end_failure();
        assert!(
            error.message.contains("reason not readable"),
            "{}",
            error.message
        );
        assert!(error.message.contains("讀不到原因"), "{}", error.message);
        assert!(
            error.message.contains("memory.worker="),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("memory.reviewer="),
            "{}",
            error.message
        );
        assert!(error.message.contains("審查者"), "{}", error.message);
    }

    #[test]
    fn limit_stop_failure_names_setting_and_command_bilingual() {
        use wefton_execution_ports::process::{LimitResource, LimitStop};
        // Every limit: the stable reason, the setting, the command, and
        // the remedy in both halves of the message.
        for (resource, reviewer, reason, setting, command, remedy, remedy_zh) in [
            (
                LimitResource::Memory,
                false,
                "worker_memory_exceeded",
                "policy.limits.memory.worker",
                "wefton project limits set 'memory.worker=<value>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::Memory,
                true,
                "worker_memory_exceeded",
                "policy.limits.memory.reviewer",
                "wefton project limits set 'memory.reviewer=<value>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::Processes,
                false,
                "worker_process_cap_exceeded",
                "sandbox pids_limit",
                "wefton project limits spaces",
                "lower the turn's fan-out",
                "降低回合的並行數",
            ),
            (
                LimitResource::Disk,
                false,
                "worker_disk_exceeded",
                "policy.limits.disk.worker",
                "wefton project limits set 'disk.worker=<value>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::Disk,
                true,
                "worker_disk_exceeded",
                "policy.limits.disk.reviewer",
                "wefton project limits set 'disk.reviewer=<value>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::Entries,
                false,
                "worker_disk_entries_exceeded",
                "policy.limits.entries.worker",
                "wefton project limits set 'entries.worker=<value>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::Entries,
                true,
                "worker_disk_entries_exceeded",
                "policy.limits.entries.reviewer",
                "wefton project limits set 'entries.reviewer=<value>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::KeptBuilds,
                false,
                "kept_builds_exceeded",
                "retention.build_cache_project_gb",
                "wefton project limits set 'retention.build_cache_project_gb=<GiB>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::KeptBuildEntries,
                false,
                "kept_build_entries_exceeded",
                "retention.build_cache_project_entries",
                "wefton project limits set 'retention.build_cache_project_entries=<count>'",
                "raise it with",
                "調高",
            ),
            (
                LimitResource::KeptBuildDepth,
                false,
                "kept_build_depth_exceeded",
                "build folder depth",
                "wefton project limits spaces --space seat",
                "the build folder is deeper than wefton can bound",
                "建置資料夾深度超出 wefton 可測量的上限",
            ),
            (
                LimitResource::KeptBuildUnreadable,
                false,
                "kept_build_unreadable",
                "unreadable build folders",
                "wefton project limits spaces --space seat",
                "the build folder could not be read",
                "無法讀取建置資料夾",
            ),
            (
                LimitResource::DiskFloor,
                false,
                "worker_disk_floor_reached",
                "data disk free space",
                "wefton project limits spaces",
                "free space on the data disk",
                "釋放資料磁碟空間",
            ),
            (
                LimitResource::DiskFloorUnseen,
                false,
                "worker_disk_floor_unseen",
                "data disk free space",
                "wefton project limits spaces",
                "free space on the data disk",
                "釋放資料磁碟空間",
            ),
        ] {
            let error = LimitStop {
                reviewer,
                space_id: "seat".into(),
                ..LimitStop::new(resource, Some(8192), Some(4096))
            }
            .failure();
            let what = format!("{resource:?} reviewer={reviewer}");
            assert_eq!(
                error.details.get("reason"),
                Some(&super::JsonValue::String(reason.into())),
                "{what}"
            );
            assert_eq!(
                error.details.get("setting"),
                Some(&super::JsonValue::String(setting.into())),
                "{what}"
            );
            assert_eq!(
                error.details.get("command"),
                Some(&super::JsonValue::String(command.into())),
                "{what}"
            );
            assert!(error.message.contains(setting), "{what}: {}", error.message);
            assert!(error.message.contains(command), "{what}: {}", error.message);
            assert!(
                error.message.contains("8192 / 4096"),
                "{what}: {}",
                error.message
            );
            assert!(
                error.message.contains("project limits spaces --space seat"),
                "{what}: {}",
                error.message
            );
            assert!(error.message.contains(remedy), "{what}: {}", error.message);
            assert!(
                error.message.contains(remedy_zh),
                "{what}: {}",
                error.message
            );
            assert!(
                error
                    .message
                    .contains(if reviewer { "審查者" } else { "工作者" }),
                "{what}: {}",
                error.message
            );
            assert!(
                !error.message.contains("sandbox set"),
                "{what}: {}",
                error.message
            );
        }
    }

    fn dead_session(
        queue: std::sync::Arc<crate::event_queue::EventQueue<DriverEvent>>,
        oom: bool,
    ) -> super::super::NativeSession {
        closed_session(queue, oom, true)
    }

    fn closed_session(
        queue: std::sync::Arc<crate::event_queue::EventQueue<DriverEvent>>,
        oom: bool,
        exited: bool,
    ) -> super::super::NativeSession {
        crate::event_queue::close_queue(&queue);
        super::super::NativeSession {
            verified_progress: true,
            driver: std::sync::Arc::new(FakeDriver {
                queue,
                exited,
                pending_oom: oom.into(),
                process_limit: None,
                processes: Default::default(),
            }),
            turn_lock: std::sync::Mutex::new(()),
            token_total: std::sync::Mutex::new(None),
            state: std::sync::Mutex::new(super::super::lifecycle::State::default()),
            changed: std::sync::Condvar::new(),
            closed: std::sync::Mutex::new(None),
            failure: std::sync::Arc::new(std::sync::Mutex::new(None)),
            stderr: Default::default(),
        }
    }

    fn dead_request() -> TurnRequest {
        TurnRequest {
            project_id: "p1".into(),
            agent_id: "a1".into(),
            message_id: "m1".into(),
            turn_id: "turn-1".into(),
            runtime_session_id: "thread-1".into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
            effort: None,
            text: "prompt".into(),
            prompt_member_ids: vec!["m1".into()],
            timeouts: default_turn_timeouts(),
            deadline: TurnDeadline {
                expires_at: Instant::now() + Duration::from_secs(30),
                cleanup_budget: Duration::from_secs(1),
            },
            cancellation_ref: "cancel".into(),
        }
    }

    fn failed_params(info: JsonValue, message: &str) -> JsonValue {
        let JsonValue::Object(mut fields) = turn_params("failed") else {
            panic!("fixture shape");
        };
        let Some(JsonValue::Object(turn)) = fields.remove("turn") else {
            panic!("fixture shape");
        };
        let mut turn = turn;
        turn.insert(
            "error".into(),
            JsonValue::Object(
                [
                    ("message".into(), textfield(message)),
                    ("codexErrorInfo".into(), info),
                ]
                .into_iter()
                .collect(),
            ),
        );
        fields.insert("turn".into(), JsonValue::Object(turn));
        JsonValue::Object(fields)
    }

    fn rate_limits_event(resets_at: u64) -> DriverEvent {
        account_event(100, resets_at)
    }

    fn account_event(used: u64, resets_at: u64) -> DriverEvent {
        use wefton_foundation::core_error::JsonNumber;
        let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
        let window = JsonValue::Object(
            [
                ("usedPercent".into(), number(used)),
                ("resetsAt".into(), number(resets_at)),
                ("windowDurationMins".into(), number(300)),
            ]
            .into_iter()
            .collect(),
        );
        driver_event(
            "account/rateLimits/updated",
            JsonValue::Object(
                [(
                    "rateLimits".into(),
                    JsonValue::Object(
                        [
                            ("limitId".into(), textfield("codex")),
                            ("primary".into(), window),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                )]
                .into_iter()
                .collect(),
            ),
        )
    }

    fn side_limits_event(model: &str, used: u64, resets_at: u64) -> DriverEvent {
        use wefton_foundation::core_error::JsonNumber;
        let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
        let window = JsonValue::Object(
            [
                ("usedPercent".into(), number(used)),
                ("resetsAt".into(), number(resets_at)),
                ("windowDurationMins".into(), number(300)),
            ]
            .into_iter()
            .collect(),
        );
        driver_event(
            "account/rateLimits/updated",
            JsonValue::Object(
                [(
                    "rateLimitsByLimitId".into(),
                    JsonValue::Object(
                        [(
                            model.into(),
                            JsonValue::Object([("primary".into(), window)].into()),
                        )]
                        .into(),
                    ),
                )]
                .into_iter()
                .collect(),
            ),
        )
    }

    /// A quota stop carries the typed kind and the windows the turn
    /// saw, so the host's one function ends the hold on the vendor's
    /// clock. An update from before the turn started counts too.
    #[test]
    fn rootfail_codex_quota_stop_carries_class_and_vendor_reset() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(&queue, rate_limits_event(1_800_000_000));
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(&queue, rate_limits_event(1_900_000_000));
        event_queue::push_event(
            &queue,
            driver_event(
                codex::TURN_COMPLETED,
                failed_params(textfield("usageLimitExceeded"), "limit hit"),
            ),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(result.failure_retry_after_ms, None);
        // Both updates have the same observation time in this fixture.
        // Only the later arrival for this window reaches the host.
        assert_eq!(result.quota_windows.len(), 1);
        let window = &result.quota_windows[0];
        assert_eq!(window.limit_id, "codex");
        assert_eq!(window.window, "primary");
        assert_eq!(window.model_scope, None);
        assert_eq!(window.used_percent, Some(100.0));
        assert_eq!(
            window.resets_at,
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(1_900_000_000))
        );
    }

    /// The vendor's quota answer wins over the exit that follows it: a
    /// used-up window and then a closed queue settle the turn as quota
    /// (the work waits, held), never as `process_exited` (failed).
    #[test]
    fn rootfail_codex_quota_then_exit_waits_held() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(&queue, rate_limits_event(1_900_000_000));
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert!(!result.ok);
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(result.reason.as_deref(), Some("quota_exhausted"));
        assert_eq!(result.quota_windows.len(), 1);
        assert_eq!(result.quota_windows[0].used_percent, Some(100.0));
        assert_eq!(
            result.quota_windows[0].resets_at,
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(1_900_000_000))
        );
    }

    /// The end of a side-limited turn waits held too: its own window at
    /// 100% with the account nearly empty still settles as quota (the
    /// work waits for its own window), never as `process_exited`.
    #[test]
    fn rootfail_codex_own_side_limit_then_exit_waits_held() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(&queue, account_event(10, 1_900_000_000));
        event_queue::push_event(
            &queue,
            side_limits_event("gpt-5.6-terra", 100, 1_900_000_000),
        );
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            Some("gpt-5.6-terra"),
        )
        .unwrap();
        assert!(!result.ok);
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(result.reason.as_deref(), Some("quota_exhausted"));
        assert_eq!(
            result.cleanup,
            wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
        );
        assert_eq!(result.quota_windows.len(), 2);
    }

    /// A full window of another model never turns a real end into quota:
    /// only the other model's side window full settles as `process_exited`.
    #[test]
    fn rootfail_codex_other_side_limit_then_exit_stays_a_real_end() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(&queue, account_event(10, 1_900_000_000));
        event_queue::push_event(
            &queue,
            side_limits_event("gpt-5.6-mini", 100, 1_900_000_000),
        );
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        let error = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            Some("gpt-5.6-terra"),
        )
        .expect_err("another model's full window must not win over the exit");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("process_exited".into())),
            "{error:?}"
        );
    }

    /// The quota answer stands on a closed queue, but the stop is verified
    /// only after the driver really went away.
    #[test]
    fn rootfail_codex_quota_closed_without_exit_is_unconfirmed() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(&queue, rate_limits_event(1_900_000_000));
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        let result = run(
            &closed_session(queue, false, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.failure_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(result.reason.as_deref(), Some("quota_exhausted"));
        assert_eq!(
            result.cleanup,
            wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed
        );
    }

    /// A real host limit stop (memory/OOM or process limit) must never be
    /// masked as `quota_exhausted`, even when an account window is at 100%.
    #[test]
    fn rootfail_codex_oom_and_process_limit_win_over_full_window() {
        use crate::xport_native_rpc::codex;
        use wefton_execution_ports::process::ProcessLimitEvidence;
        let run_case = |oom: bool, process_limit: Option<ProcessLimitEvidence>, closed: bool| {
            let queue = std::sync::Arc::new(event_queue::new_event_queue());
            event_queue::push_event(&queue, rate_limits_event(1_900_000_000));
            event_queue::push_event(
                &queue,
                driver_event(codex::TURN_STARTED, turn_params("inProgress")),
            );
            if closed {
                event_queue::close_queue(&queue);
            }
            let session = super::super::NativeSession {
                verified_progress: true,
                driver: std::sync::Arc::new(FakeDriver {
                    queue,
                    exited: true,
                    pending_oom: oom.into(),
                    process_limit,
                    processes: Default::default(),
                }),
                turn_lock: std::sync::Mutex::new(()),
                token_total: std::sync::Mutex::new(None),
                state: std::sync::Mutex::new(super::super::lifecycle::State::default()),
                changed: std::sync::Condvar::new(),
                closed: std::sync::Mutex::new(None),
                failure: std::sync::Arc::new(std::sync::Mutex::new(None)),
                stderr: Default::default(),
            };
            run(
                &session,
                &dead_request(),
                &NeverCancelled,
                &FakeClock,
                &wefton_foundation::redact::held_value_registry(),
                &mut |_| Ok(()),
                &mut |_| {},
                &mut |_| {},
                Some("gpt-5.6-terra"),
            )
        };
        for closed in [true, false] {
            let oom_err =
                run_case(true, None, closed).expect_err("OOM must not become quota_exhausted");
            assert_eq!(
                oom_err.details.get("reason"),
                Some(&JsonValue::String("worker_memory_exceeded".into())),
                "{oom_err:?}"
            );
        }
        let pids_err = run_case(
            false,
            Some(ProcessLimitEvidence {
                tasks: 8,
                stopped_by_host: true,
            }),
            true,
        )
        .expect_err("process limit must not become quota_exhausted");
        assert_eq!(
            pids_err.details.get("reason"),
            Some(&JsonValue::String("worker_process_limit".into())),
            "{pids_err:?}"
        );
    }

    /// A signed-out Codex still gives the sign-in reason, now from the
    /// typed field instead of from words.
    #[test]
    fn rootfail_codex_auth_stop_keeps_sign_in_reason() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(
            &queue,
            driver_event(
                codex::TURN_COMPLETED,
                failed_params(textfield("unauthorized"), "401 Unauthorized"),
            ),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, Some(FailureClass::AuthFailed));
        assert_eq!(
            result.reason.as_deref(),
            Some("runtime_authentication_required")
        );
    }

    /// The vendor's model stop names the model (stable API only: this
    /// test also runs against the base, where the reason is "failed").
    #[test]
    fn rootfail_red_codex_model_info_names_model() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(
            &queue,
            driver_event(
                codex::TURN_COMPLETED,
                failed_params(textfield("modelNotFound"), "no such model"),
            ),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some("model_not_found"));
    }

    /// An unknown error value is no class, kept for display in the
    /// reason; the vendor's words stay for the one table to read.
    #[test]
    fn rootfail_codex_unknown_info_is_no_class() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(
            &queue,
            driver_event(
                codex::TURN_COMPLETED,
                failed_params(textfield("frobnicateExceeded"), "frobnicated"),
            ),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, None);
        assert_eq!(result.reason.as_deref(), Some("frobnicateExceeded"));
        assert_eq!(result.failure_detail.as_deref(), Some("frobnicated"));
    }

    /// Null is absent: a null error info carries no typed value, so the
    /// vendor's message falls back to the one table.
    #[test]
    fn rootfail_codex_null_info_is_absent() {
        use crate::xport_native_rpc::codex;
        use wefton_contracts::vendor_fault::VendorFault;
        use wefton_session_rules::runtime_failure::classify_fault;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(
            &queue,
            driver_event(
                codex::TURN_COMPLETED,
                failed_params(JsonValue::Null, "usage limit reached"),
            ),
        );
        let result = run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, None);
        assert_eq!(result.reason.as_deref(), Some("failed"));
        assert_eq!(
            classify_fault(&VendorFault::from_turn(&result)).class,
            FailureClass::Unknown
        );
    }

    /// The task's poison words are masked out of the terminal error
    /// the word readers see (stable API only: base shows them raw).
    #[test]
    fn rootfail_red_codex_task_quote_masked_from_terminal_error() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(
            &queue,
            driver_event(
                codex::TURN_COMPLETED,
                failed_params(
                    textfield("badRequest"),
                    "bad request: handle usage limit reached, 401 and blocked items",
                ),
            ),
        );
        let mut request = dead_request();
        request.text = "Handle usage limit reached, 401 and blocked items".into();
        let mut terminal = Vec::new();
        run(
            &dead_session(queue, false),
            &request,
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |event| {
                if let TurnEventKind::Progress { detail } = event.event
                    && let JsonValue::Object(fields) = &detail
                    && matches!(fields.get("kind"), Some(JsonValue::String(kind)) if kind == "native_rpc_terminal")
                    && let Some(JsonValue::String(message)) = fields.get("error_message")
                {
                    terminal.push(message.clone());
                }
            },
            &mut |_| {},
        None,
        )
        .unwrap();
        assert_eq!(terminal.len(), 1);
        for poison in ["usage limit reached", "401", "blocked"] {
            assert!(
                !terminal[0].to_ascii_lowercase().contains(poison),
                "quote masked: {}",
                terminal[0]
            );
        }
    }

    #[test]
    fn turn_end_reports_only_new_processes() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_COMPLETED, turn_params("completed")),
        );
        let session = super::super::NativeSession {
            verified_progress: true,
            driver: std::sync::Arc::new(FakeDriver {
                queue,
                exited: false,
                pending_oom: false.into(),
                process_limit: None,
                processes: std::sync::Mutex::new(std::collections::VecDeque::from([
                    vec![(7, "server".into()), (9, "shell".into())],
                    vec![
                        (7, "server".into()),
                        (8, "cargo".into()),
                        (9, "rustc".into()),
                    ],
                ])),
            }),
            turn_lock: std::sync::Mutex::new(()),
            token_total: std::sync::Mutex::new(None),
            state: std::sync::Mutex::new(super::super::lifecycle::State::default()),
            changed: std::sync::Condvar::new(),
            closed: std::sync::Mutex::new(None),
            failure: std::sync::Arc::new(std::sync::Mutex::new(None)),
            stderr: Default::default(),
        };
        let mut emitted = Vec::new();
        let result = run(
            &session,
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |event| emitted.push(event.event),
            &mut |_| {},
            None,
        )
        .unwrap();
        assert_eq!(result.status, TurnStatus::Completed);
        assert!(emitted.iter().any(
            |event| matches!(event, TurnEventKind::Progress { detail: JsonValue::Object(fields) }
            if fields.get("names") == Some(&JsonValue::Array(vec![textfield("cargo"), textfield("rustc")])))
        ));
    }

    #[test]
    fn quotaread_session_quota_progress_preserves_model_and_drops_private_fields() {
        use crate::xport_native_rpc::codex;
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n));
        let clean = std::collections::BTreeMap::from([
            ("windowDurationMins".into(), number(300)),
            ("usedPercent".into(), number(34)),
            ("resetsAt".into(), number(1900000000)),
        ]);
        let mut extra = clean.clone();
        extra.insert("plan".into(), textfield("private"));
        let method = "account/rateLimits/updated";
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_STARTED, turn_params("inProgress")),
        );
        for id in ["other", "gpt-5.3-codex-spark", "codex"] {
            let limits = JsonValue::Object(
                [
                    ("limitId".into(), textfield(id)),
                    ("balance".into(), number(99)),
                    ("primary".into(), JsonValue::Object(extra.clone())),
                ]
                .into(),
            );
            event_queue::push_event(
                &queue,
                driver_event(
                    method,
                    JsonValue::Object(
                        [
                            ("rateLimits".into(), limits),
                            ("accountId".into(), textfield("private")),
                        ]
                        .into(),
                    ),
                ),
            );
        }
        event_queue::push_event(
            &queue,
            driver_event(codex::TURN_COMPLETED, turn_params("completed")),
        );
        let mut events = Vec::new();
        run(
            &dead_session(queue, false),
            &dead_request(),
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |event| {
                if let TurnEventKind::Progress { detail } = event.event {
                    events.push(detail)
                }
            },
            &mut |_| {},
            None,
        )
        .unwrap();
        let expected = |id: Option<&str>| {
            let mut fields = std::collections::BTreeMap::from([(
                "primary".into(),
                JsonValue::Object(clean.clone()),
            )]);
            if let Some(id) = id {
                fields.insert("limitId".into(), textfield(id));
                fields.insert("limitName".into(), textfield(id));
            }
            let limits = JsonValue::Object(fields);
            let (key, limits) = match id {
                Some(id) => (
                    "rateLimitsByLimitId",
                    JsonValue::Object([(id.into(), limits)].into()),
                ),
                None => ("rateLimits", limits),
            };
            JsonValue::Object(
                [
                    ("kind".into(), textfield(method)),
                    (
                        "payload".into(),
                        JsonValue::Object([(key.into(), limits)].into()),
                    ),
                ]
                .into(),
            )
        };
        assert_eq!(
            events,
            vec![expected(Some("gpt-5.3-codex-spark")), expected(None)]
        );
    }

    #[test]
    fn dead_process_without_oom_keeps_process_exited() {
        let queue = std::sync::Arc::new(event_queue::new_event_queue());
        let session = dead_session(queue, false);
        let request = dead_request();
        let error = run(
            &session,
            &request,
            &NeverCancelled,
            &FakeClock,
            &wefton_foundation::redact::held_value_registry(),
            &mut |_| Ok(()),
            &mut |_| {},
            &mut |_| {},
            None,
        )
        .expect_err("dead process must fail");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("process_exited".into())),
            "{error:?}"
        );
    }

    #[test]
    fn loginrenew_codex_untyped_signed_out_prose_is_auth_failed() {
        use crate::xport_native_rpc::codex;
        let failed = |info: JsonValue, message: &str, task: &str| {
            let queue = std::sync::Arc::new(event_queue::new_event_queue());
            event_queue::push_event(
                &queue,
                driver_event(codex::TURN_STARTED, turn_params("inProgress")),
            );
            event_queue::push_event(
                &queue,
                driver_event(codex::TURN_COMPLETED, failed_params(info, message)),
            );
            let mut request = dead_request();
            request.text = task.into();
            run(
                &dead_session(queue, false),
                &request,
                &NeverCancelled,
                &FakeClock,
                &wefton_foundation::redact::held_value_registry(),
                &mut |_| Ok(()),
                &mut |_| {},
                &mut |_| {},
                None,
            )
            .unwrap()
        };
        let result = failed(
            JsonValue::Null,
            "no Codex credentials were found. Run `codex login` or provide an API key.",
            "do the thing",
        );
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.failure_class, Some(FailureClass::AuthFailed));
        assert_eq!(
            result.reason.as_deref(),
            Some("runtime_authentication_required")
        );
        // The sentence quoted from the task text classifies nothing:
        // word readers never see task words.
        let result = failed(
            JsonValue::Null,
            "what does 'no Codex credentials were found' mean: frobnicated",
            "what does 'no Codex credentials were found' mean",
        );
        assert_eq!(result.failure_class, None);
    }
}

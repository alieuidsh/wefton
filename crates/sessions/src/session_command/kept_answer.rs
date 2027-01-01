//! One turn intent holds an answer until the reply and its effects are durable.
use super::research_report::intent::{COLLECTION, Intent};
use super::*;
use crate::turn_admission::TurnAdmissionKey;
use wefton_contracts::turn_contract::{TurnRequest, TurnResult};
use wefton_feature_ports::{messages::MAX_SETTLEMENT_REPLY_BYTES, projects::ProjectService};
use wefton_state_ports::store::{AuditedChange, Bounded, InsertRecord, StorePort, StoredRecord};

pub(super) fn record(
    intent: &Intent,
    turn: &TurnRequest,
    key: &TurnAdmissionKey,
    result: &TurnResult,
    at: std::time::SystemTime,
    limit: Option<&super::turn_limit::LimitEnd>,
    run_id: &str,
) -> Result<AuditedChange, WeftonError> {
    let mut end = result.clone();
    end.reply = None;
    let metadata = serde_json::to_string(&(
        end,
        &key.runtime_plugin_id,
        &key.model,
        key.attempt,
        at,
        &turn.prompt_member_ids,
        limit.map(super::turn_limit::LimitEnd::observation),
    ))
    .map_err(|_| unreadable())?;
    let mut fields = intent.fields(stall_dispatch::epoch_ms(at));
    fields.insert("end".into(), JsonValue::String(metadata));
    fields.insert("runId".into(), JsonValue::String(run_id.into()));
    if wefton_contracts::turn_text::turn_ended_final(result) {
        let addressed = crate::turn_dispatch::correlate_reply(turn, result);
        fields.insert(
            "addressed".into(),
            JsonValue::Array(addressed.into_iter().map(JsonValue::String).collect()),
        );
    }
    Ok(AuditedChange::Insert {
        collection: COLLECTION.into(),
        record: InsertRecord {
            id: turn.turn_id.clone(),
            fields,
        },
    })
}

pub(super) fn early_members(turn: &TurnRequest) -> Vec<String> {
    let mut ids = turn.prompt_member_ids.clone();
    ids.retain(|id| !id.is_empty());
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        ids.push(turn.message_id.clone());
    }
    ids
}

type Metadata = (
    TurnResult,
    String,
    Option<String>,
    u32,
    std::time::SystemTime,
    Vec<String>,
    Option<super::turn_limit::LimitObservation>,
);

fn unreadable() -> WeftonError {
    turn_context_error(
        ErrorCode::IntegrityFailure,
        "turn_answer_checkpoint_unreadable",
    )
}

fn decode(row: &StoredRecord, intent: &Intent) -> Result<Option<Metadata>, WeftonError> {
    let Some(JsonValue::String(end)) = row.fields.get("end") else {
        return Ok(None);
    };
    let mut decoded: Metadata = serde_json::from_str(end).map_err(|_| unreadable())?;
    decoded.0.reply = (!intent.reply.is_empty()).then(|| intent.reply.clone());
    Ok(Some(decoded))
}

pub(super) fn read(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
) -> Result<TurnResult, WeftonError> {
    let row = coordinator
        ._store
        .project_store(&turn.project_id)?
        .get(COLLECTION, &turn.turn_id)?
        .ok_or_else(unreadable)?;
    let intent = Intent::read(&row).ok_or_else(unreadable)?;
    decode(&row, &intent)?
        .map(|saved| saved.0)
        .ok_or_else(unreadable)
}

pub(super) fn display(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: Option<&str>,
    reply: &str,
) -> Result<String, WeftonError> {
    use wefton_feature_ports::messages::bound_settlement_reply;
    if reply.len() <= MAX_SETTLEMENT_REPLY_BYTES {
        return Ok(reply.to_owned());
    }
    let saved = super::research_report::save_full_reply(
        coordinator._store.as_ref(),
        coordinator._held.as_ref(),
        turn,
        task,
        reply,
        coordinator._clock.now(),
    );
    match saved {
        Ok(saved) => Ok(bound_settlement_reply(reply, Some(&saved), None)),
        Err(reason) if wefton_messages::reply_evidence::write_refused(reason) => {
            terminal_notice::deliver_reply_evidence_failure(coordinator, turn, reason);
            Err(turn_context_error(ErrorCode::IoError, reason))
        }
        Err(reason @ wefton_feature_ports::messages::reply_evidence::BUSY) => {
            Err(turn_context_error(ErrorCode::IoError, reason))
        }
        Err(reason) => Ok(bound_settlement_reply(reply, None, Some(reason))),
    }
}

pub(super) fn prepare_completed(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    task: Option<&str>,
    result: &TurnResult,
) -> Result<wefton_feature_ports::messages::ReplySettlement, WeftonError> {
    let Some(reply) = result
        .reply
        .as_deref()
        .filter(|reply| reply.len() > MAX_SETTLEMENT_REPLY_BYTES)
    else {
        return crate::turn_dispatch::prepare_reply_with_saver(turn, result, None);
    };
    let mut bounded = result.clone();
    bounded.reply = Some(display(coordinator, turn, task, reply)?);
    crate::turn_dispatch::prepare_reply_with_saver(turn, &bounded, None)
}

pub(super) struct EarlySettlement {
    pub(super) hold: Option<WeftonError>,
    pub(super) already_held: bool,
    pub(super) evidence: Result<(), WeftonError>,
    pub(super) keep: bool,
    pub(super) requeue_rate_limited: bool,
}

pub(super) enum RequestRun {
    Ahead {
        reason: &'static str,
        until: Option<u64>,
    },
    Ended,
    Terminal,
}

fn field<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

/// Read the request and its seat from the settlement snapshot. A reset
/// makes queued work eligible, so a cleared hold alone never ends it.
pub(super) fn request_run(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    key: &TurnAdmissionKey,
    turn: &TurnRequest,
) -> Result<RequestRun, WeftonError> {
    use wefton_usage::runtime_holds::HoldKind;
    let Some(message) = store.get("messages", &turn.message_id)? else {
        return Ok(RequestRun::Terminal);
    };
    let delivery = field(&message, "delivery_state");
    if matches!(
        delivery,
        Some("ACKNOWLEDGED" | "FAILED" | "EXPIRED" | "WITHDRAWN")
    ) {
        return Ok(RequestRun::Ended);
    }
    let Some(seat) = store.get("agents", &turn.agent_id)? else {
        return Ok(RequestRun::Terminal);
    };
    if field(&message, "to") != Some(turn.agent_id.as_str())
        || field(&message, "project_id") != Some(turn.project_id.as_str())
    {
        return Ok(RequestRun::Terminal);
    }
    if let Some(task) = field(&message, "task_id")
        && store.get("tasks", task)?.is_some_and(|task| {
            matches!(field(&task, "state"), Some("DONE" | "FAILED" | "CANCELLED"))
        })
    {
        return Ok(RequestRun::Ended);
    }
    if delivery == Some("QUEUED")
        && field(&seat, "role") == Some("reviewer")
        && let Some(task) = field(&message, "task_id")
        && let Some(JsonValue::Object(body)) = message.fields.get("body")
        && matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "review_request")
        && let Some(JsonValue::Number(revision)) = body.get("reportRevision")
        && let Some(revision) = revision.as_u64()
        && !verdict_intake::still_waits(store, turn, task, revision)?
    {
        return Ok(RequestRun::Ended);
    }
    let now = stall_dispatch::epoch_ms(coordinator._clock.now());
    let global = coordinator._store.store();
    let checkpoint = store.get(COLLECTION, &turn.turn_id)?;
    let stopped = match checkpoint.as_ref() {
        Some(row) => Intent::read(row)
            .map(|intent| decode(row, &intent))
            .transpose()?
            .flatten(),
        None => None,
    };
    let pool = host_runtime_holds::turn_pool(coordinator, key, &turn.turn_id)?.with_report(
        stopped.as_ref().and_then(|(result, ..)| {
            result
                .usage
                .as_ref()
                .and_then(|usage| usage.model.as_deref())
        }),
    );
    let held = crate::runtime_pool_holds::covering_hold(global, &pool, now, |_| true)?;
    if let Some(hold) = held {
        let (reason, until) = match hold.kind {
            HoldKind::Quota { reset_at } => ("runtime_quota_held", reset_at),
            HoldKind::Rate {
                next_eligible,
                retry_after,
                ..
            } => (
                "runtime_rate_held",
                Some(next_eligible.max(retry_after.unwrap_or(0))),
            ),
        };
        return Ok(RequestRun::Ahead { reason, until });
    }
    if let Some((result, _, _, _, at, _, _)) = stopped {
        use wefton_contracts::turn_contract::{
            API_ROUTE_BEGAN, API_ROUTE_DAY_LIMIT, API_ROUTE_TURN_LIMIT, RouteBusy,
        };
        use wefton_session_rules::runtime_failure::{FailureClass, turn_failure};
        let failure = turn_failure(
            &wefton_contracts::vendor_fault::VendorFault::from_turn(&result),
            &result.quota_windows,
            key.model.as_deref(),
            result.failure_retry_after_ms,
            at,
        );
        let reason = result.reason.as_deref().unwrap_or_default();
        let reason = reason.strip_prefix(API_ROUTE_BEGAN).unwrap_or(reason);
        let wait = match failure.class {
            // Read-only: forced renewal runs at the next turn's START
            // (`prepare_codex_start` in `session_host_service.rs`), never
            // during settlement, status reads, or sweeps.
            FailureClass::AuthFailed => Some((auth_follow_up(store, turn, coordinator, key), None)),
            // The deadline can pass before interrupted-message recovery
            // has returned the request to the queue.
            FailureClass::QuotaExhausted if matches!(delivery, Some("ROUTED" | "INJECTED")) => {
                Some(("request_retry_pending", None))
            }
            FailureClass::RateLimited if matches!(delivery, Some("ROUTED" | "INJECTED")) => {
                Some(("runtime_rate_held", None))
            }
            _ if reason == API_ROUTE_DAY_LIMIT
                || reason.starts_with(API_ROUTE_TURN_LIMIT)
                || RouteBusy::of_reason(reason).is_some() =>
            {
                Some(("api_route_held", None))
            }
            _ => None,
        };
        if let Some((reason, until)) = wait {
            return Ok(RequestRun::Ahead { reason, until });
        }
    }
    if !wefton_agents::runner_svc::wake::seat_can_retry(&seat, &message) {
        return Ok(RequestRun::Terminal);
    }
    let dispatch_queued = if let Some(id) = field(&message, "dispatch_id") {
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(store, &turn.project_id);
        ledger.read_liveness_snapshot(id)?.is_some_and(|snapshot| {
            let dispatch = snapshot.dispatch;
            dispatch.phase == wefton_contracts::stall_zero::DispatchPhase::Queued
                && dispatch.message_id.as_deref() == Some(turn.message_id.as_str())
                && dispatch
                    .target
                    .strip_prefix("agent:")
                    .unwrap_or(&dispatch.target)
                    == turn.agent_id
        })
    } else {
        false
    };
    if (delivery == Some("QUEUED") || dispatch_queued)
        && field(&message, "from") != Some(turn.agent_id.as_str())
        && field(&message, "type") != Some("HEARTBEAT")
    {
        let empty = std::collections::BTreeMap::new();
        let body = match message.fields.get("body") {
            Some(JsonValue::Object(body)) => body,
            _ => &empty,
        };
        if wefton_feature_ports::notice_policy::starts_turn(body) {
            let waiting = store.get(
                "runner-waiting",
                &format!("{}:{}", turn.project_id, turn.agent_id),
            )?;
            let (reason, until) = match waiting.as_ref() {
                Some(row) if field(row, "reason") == Some("sign_in_required") => {
                    ("sign_in_required", None)
                }
                _ => ("request_retry_pending", None),
            };
            return Ok(RequestRun::Ahead { reason, until });
        }
    }
    let run_id = checkpoint.as_ref().and_then(|row| field(row, "runId"));
    let runs = store.list_bounded(
        "runs",
        &|row| {
            field(row, "requestMessageId") == Some(turn.message_id.as_str())
                && field(row, "agentId") == Some(turn.agent_id.as_str())
                && field(row, "projectId") == Some(turn.project_id.as_str())
                && run_id.is_none_or(|id| row.id != id && field(row, "runId") != Some(id))
                && matches!(field(row, "status"), Some("queued" | "pending"))
        },
        1,
        20_000,
    )?;
    if !matches!(runs, Bounded::Complete(rows) if rows.is_empty()) {
        return Ok(RequestRun::Ahead {
            reason: "request_retry_pending",
            until: None,
        });
    }
    Ok(RequestRun::Terminal)
}

/// What the request row says about its last failed sign-in attempt: the
/// content fingerprint that failed, and whether Codex's one forced renewal is
/// already spent for this request.
fn auth_state(store: &dyn StorePort, message_id: &str) -> Option<(String, bool)> {
    let row = store.get("messages", message_id).ok()??;
    let fingerprint = field(&row, "loginAuthFp")?.to_owned();
    let spent = row.fields.get("loginForcedSpent") == Some(&JsonValue::Bool(true));
    Some((fingerprint, spent))
}

fn set_message_field(
    store: &dyn StorePort,
    message_id: &str,
    name: &str,
    value: JsonValue,
) -> Result<(), WeftonError> {
    store.update("messages", message_id, None, &mut |row| {
        row.fields.insert(name.into(), value.clone());
        Ok(None)
    })?;
    Ok(())
}

/// What follows a mid-turn sign-in refusal, READ ONLY: no renewal and no
/// vendor check runs here. A request whose forced renewal is unspent
/// tries once more — the renewal (way A), or the wait for another seat's
/// take-back (private copies), runs BEFORE launch at that turn's start
/// (`prepare_codex_start`). Spent or any other vendor is
/// `sign_in_required` at once.
pub(super) fn auth_follow_up(
    store: &dyn StorePort,
    turn: &TurnRequest,
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
) -> &'static str {
    let one_way = coordinator
        ._retained_planner
        .as_ref()
        .is_some_and(|planner| planner.sign_in_one_way(&key.runtime_plugin_id));
    let state = auth_state(store, &turn.message_id);
    auth_follow_up_decision(
        one_way,
        state.is_some(),
        state.is_some_and(|(_, spent)| spent),
    )
}

/// The read-only follow-up decision, pure for its test.
pub(super) fn auth_follow_up_decision(one_way: bool, failed: bool, spent: bool) -> &'static str {
    if one_way && failed && !spent {
        "request_retry_pending"
    } else {
        "sign_in_required"
    }
}

/// Record a broken `AuthFailed` attempt on its request (all vendors).
/// Returns `(true, Some(fp_or_empty))` when `failure.class == AuthFailed`.
/// No renewal runs here — nothing renews outside a start.
pub(super) fn record_auth_failure(
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
    turn: &TurnRequest,
    store: &dyn StorePort,
    result: &TurnResult,
    at: std::time::SystemTime,
) -> Option<String> {
    use wefton_session_rules::runtime_failure::{FailureClass, turn_failure};
    let failure = turn_failure(
        &wefton_contracts::vendor_fault::VendorFault::from_turn(result),
        &result.quota_windows,
        key.model.as_deref(),
        result.failure_retry_after_ms,
        at,
    );
    if failure.class != FailureClass::AuthFailed {
        return None;
    }
    let planner = coordinator._retained_planner.as_ref();
    let fingerprint = store
        .get("messages", &turn.message_id)
        .ok()
        .flatten()
        .and_then(|row| field(&row, "loginAttemptFp").map(str::to_owned))
        .or_else(|| planner.and_then(|p| p.sign_in_fingerprint(&key.runtime_plugin_id)))
        .unwrap_or_default();
    if !fingerprint.is_empty() {
        let _ = set_message_field(
            store,
            &turn.message_id,
            "loginAuthFp",
            JsonValue::String(fingerprint.clone()),
        );
    }
    let _ = set_message_field(
        store,
        &turn.message_id,
        "loginAuthRuntime",
        JsonValue::String(key.runtime_plugin_id.clone()),
    );
    Some(fingerprint)
}

/// The START gate decision, pure for its test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CodexStart {
    /// No failed attempt, or holder bytes changed since: go on.
    Go,
    /// Same holder bytes, Codex forced renewal unspent: renew once before launch.
    Renew,
    /// Renewal spent or refused: hold `sign_in_required` without launching.
    Held,
    /// Could not ask the vendor (no network, missing program, timeout, busy):
    /// do not spend `loginForcedSpent` or hold `sign_in_required`; retry later.
    CouldNotAsk,
}

pub(super) fn codex_start_decision(
    auth_fingerprint: Option<&str>,
    now_fingerprint: Option<&str>,
    spent: bool,
) -> CodexStart {
    let Some(auth) = auth_fingerprint else {
        return CodexStart::Go;
    };
    if now_fingerprint.is_some_and(|now| now != auth) {
        return CodexStart::Go;
    }
    if spent {
        CodexStart::Held
    } else {
        CodexStart::Renew
    }
}

fn start_renewal_step(result: crate::retained_plan::StartRenewal) -> (bool, CodexStart) {
    use crate::retained_plan::StartRenewal;
    match result {
        StartRenewal::Renewed => (true, CodexStart::Go),
        StartRenewal::ValidUnchanged => (false, CodexStart::Go),
        StartRenewal::SignInRequired => (true, CodexStart::Held),
        StartRenewal::CouldNotAsk => (false, CodexStart::CouldNotAsk),
    }
}

/// Run the sign-in start gate BEFORE `host_launch_runtime::launch` (before
/// `check_login`, seat seed, and bubblewrap spawn).
///
/// - For all vendors with a holder fingerprint, records `loginAttemptFp` with `?`.
/// - If a prior `AuthFailed` fingerprint now differs from the holder on disk
///   (person re-signed in or another seat renewed), clears hold fields and goes on.
/// - For way A (Codex, `StrippedCopy`) with same holder bytes:
///   - Calls `renew_sign_in_at_start`.
///   - On `StartRenewal::Renewed`, persists `loginForcedSpent = true` and
///     updates `loginAttemptFp` with `?` to the NEW fingerprint so a
///     subsequent failure records `fp_2`, not `fp_1`.
///   - On `StartRenewal::ValidUnchanged`, leaves `loginForcedSpent` unset and
///     goes on with the existing token.
///   - On `StartRenewal::SignInRequired`, persists `loginForcedSpent = true`,
///     commits `commit_release_and_hold` + ONE notice
///     (`<message_id>:sign_in_required`) and returns `CodexStart::Held`.
///   - On `StartRenewal::CouldNotAsk`, leaves `loginForcedSpent` unset and
///     returns `CodexStart::CouldNotAsk` so the runner retries with growing pauses.
/// - For private copies (Muse, Grok, Copilot) with same holder bytes:
///   no vendor is ever asked; the request is Held (`sign_in_required`)
///   until the holder's fingerprint moves (another seat's take-back or
///   the person), then one retry with the fresh copy passes by itself.
pub(super) fn prepare_codex_start(
    coordinator: &SessionCoordinator,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    actor: &str,
    message_id: &str,
) -> Result<CodexStart, WeftonError> {
    let Some(planner) = coordinator._retained_planner.as_ref() else {
        return Ok(CodexStart::Go);
    };
    let store = coordinator._store.project_store(&work.project_id)?;
    let now_fp = planner.sign_in_fingerprint(&work.runtime_id);
    let one_way = planner.sign_in_one_way(&work.runtime_id);
    if !one_way {
        if let Some(fp) = &now_fp {
            set_message_field(
                store,
                message_id,
                "loginAttemptFp",
                JsonValue::String(fp.clone()),
            )?;
        }
        return Ok(CodexStart::Go);
    }
    let Some((auth_fingerprint, spent)) = auth_state(store, message_id) else {
        if let Some(fp) = &now_fp {
            set_message_field(
                store,
                message_id,
                "loginAttemptFp",
                JsonValue::String(fp.clone()),
            )?;
        }
        return Ok(CodexStart::Go);
    };
    if now_fp.as_deref().is_some_and(|now| now != auth_fingerprint) {
        store.update("messages", message_id, None, &mut |row| {
            wefton_messages::request::clear_sign_in_hold_fields(&mut row.fields);
            if let Some(fp) = &now_fp {
                row.fields
                    .insert("loginAttemptFp".into(), JsonValue::String(fp.clone()));
            }
            Ok(None)
        })?;
        return Ok(CodexStart::Go);
    }
    if let Some(fp) = &now_fp {
        set_message_field(
            store,
            message_id,
            "loginAttemptFp",
            JsonValue::String(fp.clone()),
        )?;
    }
    let key = TurnAdmissionKey {
        project_id: work.project_id.clone(),
        runtime_plugin_id: work.runtime_id.clone(),
        agent_id: work.agent_id.clone(),
        actor: actor.to_owned(),
        model: None,
        attempt: 0,
        ignore_quota: false,
    };
    match codex_start_decision(Some(&auth_fingerprint), now_fp.as_deref(), spent) {
        CodexStart::Go | CodexStart::CouldNotAsk => Ok(CodexStart::Go),
        CodexStart::Held => {
            hold_sign_in_required(
                coordinator,
                &key,
                &work.project_id,
                message_id,
                store,
                Some(&auth_fingerprint),
            )?;
            Ok(CodexStart::Held)
        }
        CodexStart::Renew => {
            let Some(res) =
                planner.renew_sign_in_at_start(&work.runtime_id, Some(&auth_fingerprint))
            else {
                return Ok(CodexStart::Go);
            };
            let (mark_spent, next) = start_renewal_step(res);
            if mark_spent {
                set_message_field(store, message_id, "loginForcedSpent", JsonValue::Bool(true))?;
            }
            match next {
                CodexStart::Go => {
                    // Record the post-renewal fingerprint WITH `?` so a
                    // second failure records fp_2, not fp_1.
                    if let Some(new_fp) = planner.sign_in_fingerprint(&work.runtime_id) {
                        set_message_field(
                            store,
                            message_id,
                            "loginAttemptFp",
                            JsonValue::String(new_fp),
                        )?;
                    }
                    Ok(CodexStart::Go)
                }
                CodexStart::Held => {
                    hold_sign_in_required(
                        coordinator,
                        &key,
                        &work.project_id,
                        message_id,
                        store,
                        Some(&auth_fingerprint),
                    )?;
                    Ok(CodexStart::Held)
                }
                CodexStart::CouldNotAsk => Ok(CodexStart::CouldNotAsk),
                CodexStart::Renew => Ok(CodexStart::Go),
            }
        }
    }
}

/// Atomically release and hold the request `sign_in_required`, and emit ONE
/// notice under `<message_id>:sign_in_required`.
fn hold_sign_in_required(
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
    project_id: &str,
    message_id: &str,
    store: &dyn StorePort,
    auth_fp: Option<&str>,
) -> Result<(), WeftonError> {
    use wefton_contracts::request::Hold;
    use wefton_state_ports::store::project_lock::ProjectLock;
    if let Some(message) = store.get("messages", message_id)? {
        let lock = ProjectLock::acquire(store, project_id)?;
        let now = stall_dispatch::epoch_ms(coordinator._clock.now());
        let mut extras = vec![(
            "loginAuthRuntime",
            JsonValue::String(key.runtime_plugin_id.clone()),
        )];
        if let Some(fp) = auth_fp.filter(|fp| !fp.is_empty()) {
            extras.push(("loginAuthFp", JsonValue::String(fp.to_owned())));
        }
        let mut writes = Vec::new();
        wefton_messages::request::commit_release_and_hold(
            store,
            &lock,
            &message,
            Hold {
                cause: "sign_in_required".into(),
                until_ms: None,
            },
            &extras,
            now,
            &mut writes,
        )?;
        if !writes.is_empty() {
            store.commit_batch(&writes)?;
        }
        lock.release()?;
    }
    let subject = format!("{message_id}:sign_in_required");
    terminal_notice::tell_early_ids(
        coordinator,
        key,
        project_id,
        &key.agent_id,
        message_id,
        "early-request-held",
        &subject,
        &wait_text(
            message_id,
            "sign_in_required",
            None,
            &key.runtime_plugin_id,
            None,
        ),
    )
}

fn wait_text(
    message: &str,
    reason: &str,
    until: Option<u64>,
    runtime: &str,
    draft: Option<(&str, &str)>,
) -> String {
    let (when, when_zh) = match until {
        Some(ms) => {
            let time = wefton_foundation::local_time::local_text(ms / 1000);
            (format!(" until {time}"), format!("，等待至 {time}"))
        }
        None if reason == "sign_in_required" => {
            let command = wefton_contracts::runtime_list::aliases::login_command(runtime)
                .unwrap_or("wefton login codex");
            (
                format!(" until sign-in is restored; run `{command}`"),
                format!("，請執行 `{command}` 恢復登入"),
            )
        }
        None => (String::new(), String::new()),
    };
    let (evidence, evidence_zh) = match draft {
        Some((reply, turn)) => (
            format!("Draft reply {reply} is kept in turn {turn}."),
            format!("回覆草稿 {reply} 已保留在回合 {turn}。"),
        ),
        None => (
            "The turn ended before the runtime produced a draft.".into(),
            "回合結束時，執行環境尚未產生草稿。".into(),
        ),
    };
    format!(
        "Request {message} waits ({reason}){when}. {evidence}\n請求 {message} 暫停中（{reason}）{when_zh}。{evidence_zh}"
    )
}

#[test]
fn held_request_names_the_draft_or_repair_in_both_languages() {
    let draft = wait_text(
        "m1",
        "runtime_rate_held",
        Some(60000),
        "runtime",
        Some(("r1", "t1")),
    );
    assert!(draft.contains("Draft reply r1 is kept in turn t1"));
    assert!(draft.contains("等待至") && draft.contains("回覆草稿 r1 已保留在回合 t1"));
    let empty = wait_text("m1", "sign_in_required", None, "openai.codex", None);
    assert!(
        empty.contains("尚未產生草稿") && empty.contains("before the runtime produced a draft")
    );
    assert_eq!(empty.matches("wefton login codex").count(), 2);
}

pub(super) fn announce_wait(
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
    turn: &TurnRequest,
    reason: &str,
    until: Option<u64>,
    draft: &str,
) -> Result<(), WeftonError> {
    let has_draft = !draft.trim().is_empty();
    if reason == "request_retry_pending" {
        // Silent single retry before asking the person to sign in.
        return Ok(());
    }
    if !has_draft && matches!(reason, "runtime_quota_held" | "api_route_held") {
        // The existing quota/route notice already explains this hold.
        return Ok(());
    }
    let reply_id =
        wefton_feature_ports::messages::settled_reply_id(&turn.runtime_session_id, &turn.turn_id);
    // `sign_in_required` has its OWN notice key, so a
    // `request_retry_pending` notice can never swallow the later
    // `wefton login codex` notice; every other reason keeps the one
    // shared held-notice key per request.
    let subject = if reason == "sign_in_required" {
        format!("{}:sign_in_required", turn.message_id)
    } else {
        turn.message_id.clone()
    };
    terminal_notice::tell_early(
        coordinator,
        key,
        turn,
        "early-request-held",
        &subject,
        &wait_text(
            &turn.message_id,
            reason,
            until,
            &key.runtime_plugin_id,
            has_draft.then_some((&reply_id, &turn.turn_id)),
        ),
    )
}

/// The host and the runner apply the same follow-up to a stopped turn.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish_early(
    coordinator: &SessionCoordinator,
    key: &TurnAdmissionKey,
    pool: &wefton_contracts::model_ids::SeatPool,
    turn: &TurnRequest,
    outcome: &Result<TurnResult, WeftonError>,
    counts: &host_run_record::EventCounts,
    intent: &Intent,
    at: std::time::SystemTime,
) -> Result<EarlySettlement, WeftonError> {
    let result = outcome.as_ref().map_err(Clone::clone)?;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let current = store.get(COLLECTION, &turn.turn_id)?;
    let flag = |name| {
        current
            .as_ref()
            .is_some_and(|row| row.fields.get(name) == Some(&JsonValue::Bool(true)))
    };
    let followed_up = flag("followedUp");
    let hold = if followed_up {
        None
    } else {
        let limits = coordinator
            ._services
            .effective_project_limits(&key.project_id)?;
        // A held draft has a request notice with the deadline and evidence.
        let tell_quota =
            intent.reply.trim().is_empty() || store.get("messages", &turn.message_id)?.is_none();
        host_runtime_holds::record_failure_at(
            coordinator,
            key,
            pool,
            &limits,
            turn,
            outcome,
            at,
            tell_quota,
        )?
    };
    let auth_fp = if !followed_up {
        record_auth_failure(coordinator, key, turn, store, result, at)
    } else {
        None
    };
    let run = request_run(coordinator, store, key, turn)?;
    let delivered = terminal_notice::early_evidence_delivered(store, turn)?;
    let mut evidence = if delivered {
        Ok(None)
    } else {
        terminal_notice::deliver_kept_answer(coordinator, key, turn, outcome, counts)
    };
    if matches!(run, RequestRun::Ended)
        && evidence.is_err()
        && !terminal_notice::settled_for_turn(store, turn)?
    {
        evidence = archive_draft(coordinator, turn, &intent.reply).map(|()| None);
    }
    let already_held = if matches!(
        run,
        RequestRun::Ahead {
            reason: "sign_in_required",
            ..
        }
    ) && hold.is_none()
    {
        hold_sign_in_required(
            coordinator,
            key,
            &turn.project_id,
            &turn.message_id,
            store,
            auth_fp.as_deref(),
        )?;
        true
    } else {
        false
    };
    let wait_notice = match run {
        RequestRun::Ahead { reason, until } if hold.is_none() && !already_held => {
            announce_wait(coordinator, key, turn, reason, until, &intent.reply)
        }
        _ => Ok(()),
    };
    let terminal = matches!(run, RequestRun::Terminal) && hold.is_none();
    // If the process died before an answer, the same request must keep
    // its part. No failed verdict, vendor rotation or separate follow-up.
    let interrupted = terminal
        && intent.reply.trim().is_empty()
        && terminal_notice::exited(result)
        && wefton_feature_ports::request::load(store, &turn.message_id)?
            .is_some_and(|row| row.turn.as_deref() == Some(&turn.turn_id));
    let unanswered = Some(intent.unanswered.as_str()).filter(|reason| !reason.is_empty());
    let continued = unanswered
        .filter(|_| terminal && !followed_up && !interrupted)
        .map_or(Ok(false), |reason| {
            research_report::intent::continue_early(coordinator, intent, turn, reason)
        });
    let notice = if terminal {
        // Evidence only fails when there is an answer to deliver: just
        // delivered, or still owed while the text stays kept.
        let kept = match evidence.as_ref() {
            Ok(display) if !delivered => match display.as_deref() {
                Some(reply) => terminal_notice::SettleReply::Kept(reply),
                None => terminal_notice::SettleReply::Absent,
            },
            Ok(_) | Err(_) => terminal_notice::SettleReply::Withheld,
        };
        terminal_notice::deliver_terminal_notice(
            !matches!(continued, Ok(true)),
            coordinator,
            key,
            turn,
            outcome,
            counts,
            kept,
        )
    } else {
        Ok(())
    };
    let review = if terminal
        && !interrupted
        && !followed_up
        && intent.role == "reviewer"
        && result.cleanup == wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
    {
        verdict_intake::after_early_end(coordinator, turn, unanswered, &counts.running_processes)
    } else {
        Ok(())
    };
    continued?;
    notice?;
    review?;
    let keep = matches!(run, RequestRun::Ahead { .. })
        || hold.is_some()
        || evidence.is_err()
        || matches!(
            request_run(coordinator, store, key, turn)?,
            RequestRun::Ahead { .. }
        );
    if keep && !followed_up {
        // Recovery may requeue the request while evidence is still owed.
        store.update(COLLECTION, &turn.turn_id, None, &mut |row| {
            row.fields
                .insert("followedUp".into(), JsonValue::Bool(true));
            Ok(None)
        })?;
    }
    let requeue_rate_limited = matches!(
        run,
        RequestRun::Ahead {
            reason: "runtime_rate_held",
            ..
        }
    );
    let hold = hold.or_else(|| match run {
        RequestRun::Ahead {
            reason: "sign_in_required",
            ..
        } => Some(turn_context_error(ErrorCode::Conflict, "sign_in_required")),
        _ => None,
    });
    Ok(EarlySettlement {
        hold,
        already_held,
        evidence: evidence.map(drop).and(wait_notice),
        keep,
        requeue_rate_limited,
    })
}

/// What settling the kept draft found: the reply id it settled as, or a
/// request another turn already settled.
pub(super) enum EarlySettled {
    Settled(String),
    AlreadySettled,
    EvidenceOnly,
    Waiting,
}

fn archive_draft(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    reply: &str,
) -> Result<(), WeftonError> {
    let task = terminal_notice::request_sender(coordinator, &turn.project_id, &turn.message_id)?
        .and_then(|(_, task)| task);
    research_report::save_full_reply(
        coordinator._store.as_ref(),
        coordinator._held.as_ref(),
        turn,
        task.as_deref(),
        reply,
        coordinator._clock.now(),
    )
    .map(drop)
    .map_err(|reason| turn_context_error(ErrorCode::IoError, reason))
}

pub(super) fn checkpoint_request(
    coordinator: &SessionCoordinator,
    row: &StoredRecord,
    intent: &Intent,
) -> Result<(TurnAdmissionKey, TurnRequest), WeftonError> {
    let Some((_, runtime, model, attempt, _, members, _)) = decode(row, intent)? else {
        return Err(unreadable());
    };
    let mut turn = intent.turn(coordinator)?;
    turn.prompt_member_ids = members;
    let key = TurnAdmissionKey {
        project_id: intent.project_id.clone(),
        agent_id: intent.agent_id.clone(),
        actor: format!("agent:{}", intent.agent_id),
        runtime_plugin_id: runtime,
        model,
        attempt,
        ignore_quota: false,
    };
    Ok((key, turn))
}

/// Settles the kept draft of a dead turn after its evidence never landed:
/// the request settles with the text marked as early, so no directive
/// reader takes it. The full text is bounded exactly like the live path,
/// so the row is settled only when nothing is lost by removing it.
pub(super) fn settle_kept_early(
    coordinator: &SessionCoordinator,
    row: &StoredRecord,
    intent: &Intent,
) -> Result<EarlySettled, WeftonError> {
    let (key, turn) = checkpoint_request(coordinator, row, intent)?;
    let store = coordinator._store.project_store(&turn.project_id)?;
    let run = request_run(coordinator, store, &key, &turn)?;
    if let RequestRun::Ahead { reason, until } = run {
        announce_wait(coordinator, &key, &turn, reason, until, &intent.reply)?;
        return Ok(EarlySettled::Waiting);
    }
    if terminal_notice::settled_for_turn(store, &turn)? {
        return Ok(EarlySettled::Settled(
            wefton_feature_ports::messages::settled_reply_id(
                &turn.runtime_session_id,
                &turn.turn_id,
            ),
        ));
    }
    if matches!(run, RequestRun::Ended) {
        // The request ended independently. Publish the draft as evidence
        // before dropping its checkpoint, even if the inbox is still down.
        archive_draft(coordinator, &turn, &intent.reply)?;
        return Ok(EarlySettled::EvidenceOnly);
    }
    if terminal_notice::settled_for_request(store, &turn.message_id)? {
        return Ok(EarlySettled::AlreadySettled);
    }
    let task = terminal_notice::request_sender(coordinator, &turn.project_id, &turn.message_id)?
        .and_then(|(_, task)| task);
    let display = display(coordinator, &turn, task.as_deref(), &intent.reply)?;
    terminal_notice::settle_under_reply_key(coordinator, &key, &turn, &display)
}

pub(super) fn replay(
    coordinator: &SessionCoordinator,
    row: &StoredRecord,
    intent: &Intent,
) -> Result<bool, WeftonError> {
    let Some((result, runtime, model, attempt, at, members, limit)) = decode(row, intent)? else {
        return Ok(false);
    };
    let key = TurnAdmissionKey {
        project_id: intent.project_id.clone(),
        agent_id: intent.agent_id.clone(),
        actor: format!("agent:{}", intent.agent_id),
        runtime_plugin_id: runtime,
        model,
        attempt,
        ignore_quota: false,
    };
    let mut turn = intent.turn(coordinator)?;
    turn.prompt_member_ids = members;
    let store = coordinator._store.project_store(&key.project_id)?;
    let early = !wefton_contracts::turn_text::turn_ended_final(&result);
    if early {
        let limit = limit.and_then(|seen| {
            super::turn_limit::LimitEnd::from_observation(&result, intent.role == "reviewer", seen)
        });
        let outcome = Ok(result);
        let counts = host_run_record::EventCounts {
            limit,
            running_processes: intent.processes.clone(),
            ..Default::default()
        };
        let pool = host_runtime_holds::turn_pool(coordinator, &key, &turn.turn_id)?;
        let ended = finish_early(
            coordinator,
            &key,
            &pool,
            &turn,
            &outcome,
            &counts,
            intent,
            at,
        )?;
        ended.evidence?;
        if !ended.keep {
            super::research_report::intent::remove(coordinator, &key.project_id, &turn.turn_id);
        }
        return Ok(true);
    }
    if !terminal_notice::settled_for_turn(store, &turn)? {
        // The managed route settles its final answer together with its owner,
        // dispatch and wake. The report sweep resumes effects after that commit.
        if store
            .get("messages", &turn.message_id)?
            .is_some_and(|message| {
                field(
                    &message,
                    wefton_messages::tasks_messages::route_owner::ROUTE_TURN,
                ) == Some(turn.turn_id.as_str())
                    && matches!(
                        field(&message, "delivery_state"),
                        Some("ROUTED" | "INJECTED")
                    )
            })
        {
            return Ok(true);
        }
        let task =
            terminal_notice::request_sender(coordinator, &turn.project_id, &turn.message_id)?
                .and_then(|(_, task)| task);
        let reply = result.reply.as_deref().ok_or_else(unreadable)?;
        let prepared = prepare_completed(coordinator, &turn, task.as_deref(), &result)?;
        coordinator
            ._messages
            .stage_reply_with_text(&prepared, reply)?;
        coordinator._messages.settle_reply(&prepared)?;
    }
    if !result.refusals.is_empty() {
        terminal_notice::record_pending_refusals_note(
            store,
            &terminal_notice::PendingRefusalsNote {
                agent_id: key.agent_id.clone(),
                message_id: turn.message_id.clone(),
                attempt: u64::from(key.attempt),
                refusals: result.refusals.clone(),
            },
        )?;
        terminal_notice::deliver_refusals_note(coordinator, &key, &turn, &result.refusals);
    }
    if intent.role == "other" {
        super::research_report::intent::remove(coordinator, &key.project_id, &turn.turn_id);
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod loginrenew_b3_tests {
    /// The read-only follow-up — a retried request
    /// (way A or a private copy) with an unspent forced renewal goes
    /// once more (the renewal, or the wait for another seat's
    /// take-back, runs at that start); spent is `sign_in_required` at
    /// once, so a second `AuthFailed` after a forced renewal is Held
    /// without another vendor call. Runtimes outside the retry set
    /// always sign-in.
    #[test]
    fn loginrenew_r9_follow_up_reads_the_request_row_only() {
        assert_eq!(
            super::auth_follow_up_decision(true, true, false),
            "request_retry_pending"
        );
        assert_eq!(
            super::auth_follow_up_decision(true, true, true),
            "sign_in_required"
        );
        assert_eq!(
            super::auth_follow_up_decision(true, false, false),
            "sign_in_required"
        );
        assert_eq!(
            super::auth_follow_up_decision(false, true, false),
            "sign_in_required"
        );
    }

    /// The START gate — somebody already renewed goes on
    /// without a vendor call; the same holder renews once; spent is
    /// Held at once.
    #[test]
    fn loginrenew_r9_codex_start_gate() {
        use super::CodexStart;
        // No failed attempt: ordinary start.
        assert_eq!(
            super::codex_start_decision(None, Some("a"), false),
            CodexStart::Go
        );
        // (a) Broken turn, holder since renewed by somebody else: go.
        assert_eq!(
            super::codex_start_decision(Some("a"), Some("b"), false),
            CodexStart::Go
        );
        // Same holder, unspent: the one forced renewal at this start.
        assert_eq!(
            super::codex_start_decision(Some("a"), Some("a"), false),
            CodexStart::Renew
        );
        // (c) Renewed once, failed again (spent): Held at once.
        assert_eq!(
            super::codex_start_decision(Some("a"), Some("a"), true),
            CodexStart::Held
        );
        // Leader signed in meanwhile (holder moved): go, even spent.
        assert_eq!(
            super::codex_start_decision(Some("a"), Some("b"), true),
            CodexStart::Go
        );
    }

    #[test]
    fn f5_could_not_ask_does_not_spend_forced_renewal() {
        use super::CodexStart;
        use crate::retained_plan::StartRenewal;
        assert_eq!(
            super::start_renewal_step(StartRenewal::CouldNotAsk),
            (false, CodexStart::CouldNotAsk)
        );
        assert_eq!(
            super::start_renewal_step(StartRenewal::SignInRequired),
            (true, CodexStart::Held)
        );
        assert_eq!(
            super::start_renewal_step(StartRenewal::Renewed),
            (true, CodexStart::Go)
        );
    }

    #[test]
    fn r4_step6_valid_unchanged_goes_on_and_gives_back_forced_attempt() {
        use super::CodexStart;
        use crate::retained_plan::StartRenewal;
        assert_eq!(
            super::start_renewal_step(StartRenewal::ValidUnchanged),
            (false, CodexStart::Go)
        );
    }
}

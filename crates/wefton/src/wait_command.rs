use crate::n01_commands::shared::{
    Flags, canonical_actor_of, failure, not_found_refusal, with_services,
};
use std::collections::BTreeMap;
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const USAGE: &str = "usage: wefton wait --project <id> --actor <actor> [--agent <id>] [--for message|run|any] [--since <cursor>] [--timeout <seconds 1-3600> | --timeout-min <minutes 1-60>] [--json] / 用法：wefton wait --project <id> --actor <actor> [--agent <id>] [--for message|run|any] [--since <cursor>] [--timeout <秒數 1-3600> | --timeout-min <分鐘數 1-60>] [--json]";

fn usage() -> WeftonError {
    failure(ErrorCode::InvalidInput, USAGE, "usage_error")
}

pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if args.first().map(String::as_str) != Some("wait") {
        return Err(usage());
    }
    use wefton_feature_ports::commands::flags::{WAIT, find};
    let flags = Flags::parse_with(
        args.get(1..).unwrap_or_default(),
        |name| {
            if cfg!(all(target_os = "linux", feature = "stall-zero-a"))
                && matches!(name, "dispatch" | "request-id")
            {
                Some(true)
            } else {
                find(WAIT, name).map(|flag| flag.value.is_some())
            }
        },
        |name| find(WAIT, name).is_some_and(|flag| flag.repeatable),
    )
    .map_err(|_| usage())?;
    if !flags.words.is_empty() {
        return Err(usage());
    }
    let project = flags.project_required(context).map_err(|_| usage())?;
    let actor = flags.actor(context).map_err(|_| usage())?;
    if flags.value("timeout").is_some() && flags.value("timeout-min").is_some() {
        return Err(usage());
    }
    let timeout_ms = match (flags.value("timeout"), flags.value("timeout-min")) {
        (Some(seconds), None) => {
            let seconds: u64 = seconds.parse().map_err(|_| usage())?;
            if !(1..=wefton_messages::wait_events::max_wait_timeout_s()).contains(&seconds) {
                return Err(usage());
            }
            seconds * 1000
        }
        (None, Some(minutes)) => {
            let minutes: u64 = minutes.parse().map_err(|_| usage())?;
            if !(1..=wefton_messages::wait_events::max_wait_timeout_s() / 60).contains(&minutes) {
                return Err(usage());
            }
            minutes * 60_000
        }
        (None, None) => wefton_messages::wait_events::default_wait_timeout_s() * 1000,
        (Some(_), Some(_)) => return Err(usage()),
    };
    let for_kinds = flags.value("for").unwrap_or("any");
    #[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
    if for_kinds == "events"
        || flags.value("dispatch").is_some()
        || flags.value("request-id").is_some()
    {
        return run_dispatch_wait(context, &project, &actor, &flags, timeout_ms, out);
    }
    if !["message", "run", "any"].contains(&for_kinds) {
        return Err(usage());
    }
    let json = flags.has("json");
    let since_flag = flags.value("since").map(str::to_owned);
    // Reject a malformed cursor before the first blocking slice renews the lease.
    wefton_messages::wait_events::parse_wait_cursor(since_flag.as_deref())?;
    let shown_hash = wefton_messages::wait_events::cursor_open_hash(since_flag.as_deref());
    with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
        let messages = match bound_service(handles, ServiceSlot::Messages)? {
            BoundService::Messages(messages) => messages,
            _ => {
                return Err(failure(
                    ErrorCode::IntegrityFailure,
                    "the messages slot holds another service",
                    "slot_mismatch",
                ));
            }
        };
        // A notice wakes the waiter without claiming it. The final
        // snapshot is authoritative, including any change of leadership.
        let principal = crate::commands::inbox::inbox_command::principal(&actor);
        if matches!(principal, wefton_policy_rules::rbac::Principal::Invalid) {
            return Err(failure(
                ErrorCode::Forbidden, "Wait reader refused / 無法讀取等待事件", "wait_forbidden",
            ));
        }
        let state = set.state_inputs().ok_or_else(usage)?.state.clone();
        let agent = flags.value("agent")
            .map(|name| watched_agent(state.project_store(&project)?, &project, name))
            .transpose()?;
        let request = |since: Option<String>,
                       timeout_ms: u64|
         -> wefton_feature_ports::messages::WaitRequest {
            wefton_feature_ports::messages::WaitRequest {
                project_id: project.clone(),
                actor_ref: actor.to_owned(),
                agent: agent.clone(),
                for_kinds: for_kinds.to_owned(),
                since,
                timeout_ms,
                poll_ms: wefton_messages::wait_events::default_wait_poll_ms(),
            }
        };
        let read = || read_open(&state, &project, &actor, &principal, agent.as_deref(), context);
        let before = read()?;
        let mut shown = shown_hash;
        let mut since = since_flag.clone();
        let mut first = true;
        let started = std::time::Instant::now();
        let mut last_open = None;
        let mut open_read_yet = false;
        let mut last_sign = store_tip(set);
        let mut last_open_at = std::time::Instant::now();
        let mut reset_ahead = false;
        let (mut value, mut after) = loop {
            let unseen = first
                && before
                    .as_ref()
                    .is_some_and(|open| Some(open.hash.as_str()) != shown.as_deref());
            let waited_ms: u64 = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            let remaining = timeout_ms.saturating_sub(waited_ms).max(1);
            // Unseen open work returns at once; otherwise one slice of
            // the wait, then the open list is read again.
            let slice = if unseen {
                1
            } else {
                // Only a blocking poll needs a lease slice. Work ready to
                // print must reach the pipe before taking the receipt lock.
                remaining.min(renew_waiter_lease(set, &project, &actor))
            };
            first = false;
            let result = match messages.wait_for_events(&request(since.clone(), slice)) {
                Err(error) if is_ahead_cursor(&error) => {
                    since = None;
                    shown = None;
                    first = true;
                    reset_ahead = true;
                    continue;
                }
                Err(error) => return Err(error),
                Ok(result) => result,
            };
            let sign = store_tip(set);
            if open_reread_due(
                open_read_yet,
                last_sign,
                sign,
                last_open_at.elapsed().as_millis(),
            ) {
                last_open = read()?;
                open_read_yet = true;
                last_sign = sign;
                last_open_at = std::time::Instant::now();
            }
            let timed_out = !matches!(
                result_field(&result, "timeout"),
                Some(JsonValue::Bool(false))
            ) && result_field(&result, "events").is_none_or(
                |events| matches!(events, JsonValue::Array(events) if events.is_empty()),
            );
            let changed = last_open.as_ref().map(|open| open.hash.as_str())
                != before.as_ref().map(|open| open.hash.as_str());
            if unseen || !timed_out || changed || started.elapsed().as_millis() >= u128::from(timeout_ms) {
                let open = if unseen || changed { last_open } else { read()? };
                break (result, open);
            }
            if let Some(JsonValue::String(cursor)) = result_field(&result, "cursor") {
                since = Some(cursor.clone());
            }
        };
        if reset_ahead {
            push_warning(&mut value, CURSOR_RESET_WARNING);
        }
        // Queued office mail and notices have exactly one home on
        // the screen. A cursor replay must never bypass its cap.
        let reader = crate::commands::inbox::inbox_command::reader(&state, &project, &principal)?;
        let open_now = after.as_ref().filter(|_| reader.may_read(None));
        if let JsonValue::Object(fields) = &mut value
            && let Some(JsonValue::Array(events)) = fields.get_mut("events")
        {
            events.retain(|event| readable_event(event, &reader));
            for event in events {
                if let JsonValue::Object(event) = event
                    && let Some(JsonValue::String(text)) = event.get_mut("text")
                {
                    if after.as_ref().is_some_and(|open| open.shown.iter().any(|item| item.state.starts_with("batch:")))
                        && text.contains("review promote --task")
                        && let Some((verdict,_))=text.split_once(". Next: `")
                    {
                        *text=format!("{verdict}. See the combined check below / 請見下方合併檢查");
                    }
                    *text = Screen::steps(text, &|cmd| crate::next_commands::command_at_data_dir(
                        cmd, &context.data_dir, &context.data_source
                    ));
                    // Keep the audit event and cursor, but show the scope
                    // question only once. Never shorten a hidden question.
                    if let Some(item) = open_now.and_then(|open| open.shown.iter().find(|item| {
                        item.kind == "question" && text.starts_with(&item.text)
                            && wefton_feature_ports::task_wait::too_big(&item.text)
                    })) {
                        let id = Screen::label(Outside::read(&item.item_id));
                        *text = format!("Task {id} needs a scope decision. See open below. / 任務 {id} 的範圍待決，請見下方待辦。");
                    }
                }
            }
        }
        // The short report or verdict rides on the event text, for a
        // reader of the open list only; delivery still goes whole.
        if reader.may_read(None) {
            let store = state.project_store(&project)?;
            let show = |id: &str| {
                wefton_foundation::next_command::command(&crate::next_commands::show_words(
                    id,
                    &project,
                    &actor,
                    &context.data_dir,
                    &context.data_source,
                ))
            };
            add_answers(&mut value, after.as_mut(), store, &show)?;
        }
        let open_now = after.as_ref().filter(|_| reader.may_read(None));
        attach_open(&mut value, open_now, json && reader.may_mark());
        let fields = match &value {
            JsonValue::Object(fields) => fields,
            _ => {
                return Err(failure(
                    ErrorCode::IntegrityFailure,
                    "wait returned no object",
                    "wait_result_invalid",
                ));
            }
        };
        let text = |key: &str| match fields.get(key) {
            Some(JsonValue::String(text)) => Ok(text.clone()),
            _ => Err(failure(
                ErrorCode::IntegrityFailure,
                "wait returned no field",
                "wait_result_invalid",
            )),
        };
        for warning in match fields.get("warnings") {
            Some(JsonValue::Array(warnings)) => warnings.clone(),
            _ => Vec::new(),
        } {
            if let JsonValue::String(line) = warning {
                let line = Screen::words(Outside::read(line),None,usize::MAX);
                wefton_foundation::eprintln_clean!("{line}");
            }
        }
        crate::agent_output::reset_shortened();
        if json {
            writeln!(
                out,
                "{}",
                Screen::json(&wefton_storage::st_audit_log::canonical_json(&value))
            )
            .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
        } else {
            let events = match fields.get("events") {
                Some(JsonValue::Array(events)) => events.clone(),
                _ => {
                    return Err(failure(
                        ErrorCode::IntegrityFailure,
                        "wait returned no events",
                        "wait_result_invalid",
                    ));
                }
            };
            if events.is_empty() {
                let timeout = match fields.get("timeout") {
                    Some(JsonValue::Bool(timeout)) => *timeout,
                    _ => {
                        return Err(failure(
                            ErrorCode::IntegrityFailure,
                            "wait returned no timeout",
                            "wait_result_invalid",
                        ));
                    }
                };
                if timeout {
                    writeln!(out, "no events").map_err(|error| {
                        failure(ErrorCode::IoError, &error.to_string(), "io_error")
                    })?;
                }
            }
            for event in &events {
                let line = match event {
                    JsonValue::Object(event) => {
                        let part = |key: &str| match event.get(key) {
                            Some(JsonValue::String(text)) => text.clone(),
                            _ => String::new(),
                        };
                        let text = part("text");
                        Screen::event(Outside::read(part("seq")),&part("kind"),Outside::read(part("agent")),&text)
                    }
                    _ => {
                        return Err(failure(
                            ErrorCode::IntegrityFailure,
                            "wait returned no event",
                            "wait_result_invalid",
                        ));
                    }
                };
                writeln!(out, "{line}")
                    .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
            }
            if let Some(open) = open_now.as_ref() {
                for line in crate::leader_queue::open_text_lines(open) {
                    writeln!(out, "{line}").map_err(|error| {
                        failure(ErrorCode::IoError, &error.to_string(), "io_error")
                    })?;
                }
            }
            writeln!(out, "next --since {}", text("cursor")?)
                .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
        }
        // Collect, write, flush, check, then mark, in this one
        // command: a failed, flushed-short or compacted output marks
        // nothing, and a kill between the flush and this commit shows
        // the messages again on the next wait.
        out.flush()
            .map_err(|error| failure(ErrorCode::IoError, &error.to_string(), "io_error"))?;
        if crate::agent_output::output_shortened() {
            return Err(failure(
                ErrorCode::IoError,
                "wait output was shortened before it was shown, so nothing was marked read / wait 輸出在顯示前被縮短，因此沒有任何訊息被標記為已讀",
                "output_shortened",
            ));
        }
        if let Some(open) = open_now {
            crate::leader_queue::mark_shown(&state,&project,&principal,open)?;
        }
        renew_waiter_lease(set, &project, &actor);
        let timeout = matches!(fields.get("timeout"), Some(JsonValue::Bool(true)));
        Ok(if timeout {
            ExitCode::NotBuilt
        } else {
            ExitCode::Success
        })
    })
    .map_err(not_found_refusal)
}

/// Resolve a seat name once for both scans. An exact id wins, and an
/// unknown id can still match a notice about a seat that failed to start.
fn watched_agent(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    name: &str,
) -> Result<String, WeftonError> {
    if store.get("agents", name)?.is_some() {
        return Ok(name.into());
    }
    let lower = name.to_lowercase();
    let matches = wefton_messages::reader::rows(store, "agents", &|row| {
        use wefton_state_ports::reminders::text;
        text(&row.fields, "projectId") == Some(project)
            && text(&row.fields, "name").is_some_and(|n| n.to_lowercase() == lower)
    })?;
    match matches.as_slice() {
        [] => Ok(name.into()),
        [seat] => Ok(seat.id.clone()),
        _ => Err(failure(
            ErrorCode::InvalidInput,
            "More than one seat has this name. Use --agent with the ID. / 多個席位同名，請用 --agent 指定編號。",
            "name_ambiguous",
        )),
    }
}

fn readable_event(event: &JsonValue, reader: &wefton_messages::reader::Reader<'_>) -> bool {
    let Some(JsonValue::String(seq)) = result_field(event, "seq") else {
        return false;
    };
    if seq.starts_with('i') {
        return false;
    }
    if !seq.starts_with('m') {
        return reader.may_read(None);
    }
    let Some(JsonValue::Object(record)) = result_field(event, "record") else {
        return false;
    };
    let row = wefton_state_ports::store::StoredRecord {
        id: String::new(),
        fields: record.clone(),
        version: 0,
    };
    reader.may_read(Some(&row))
        && !(reader.to_office(&row)
            && matches!(record.get("delivery_state"), Some(JsonValue::String(s)) if s=="QUEUED"))
}

/// While a wait runs, the event scan still runs every slice, so an
/// event-visible change ends the wait at once. `open` is the
/// expensive read (a whole task scan); it is re-read only when the
/// audit tip moved since its last reading, or every
/// `OPEN_REREAD_MAX_MS` at the latest for the rest (a hold expiring,
/// a notice taken elsewhere), so no lost event can hide open work.
const OPEN_POLL_MS: u64 = 3000;
const OPEN_REREAD_MAX_MS: u64 = 30_000;

/// Show each result once, to the leader, after the final bounded poll.
fn add_answers(
    value: &mut JsonValue,
    open: Option<&mut crate::leader_queue::WaitOpen>,
    store: &dyn wefton_state_ports::store::StorePort,
    show: &dyn Fn(&str) -> String,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::task_wait::{current_review, review_by_request};
    use wefton_state_ports::reminders::{number, text};
    let mut shown = std::collections::BTreeSet::new();
    let mut append = |line: &mut String,
                      id: &str,
                      row: &wefton_state_ports::store::StoredRecord,
                      replaced_report: bool| {
        let Some(summary) = text(&row.fields, "summary").filter(|s| !s.trim().is_empty()) else {
            return;
        };
        if !shown.insert((row.id.clone(), row.version)) {
            return;
        }
        // Redact before cutting so the boundary cannot reveal part of a secret.
        let clean = wefton_contracts::outside_text::OutsideText::new(summary).plain_for_person(
            &wefton_foundation::redact::held_value_registry(),
            wefton_contracts::outside_text::PersonStyle::OneLine,
            241,
        );
        line.push_str(" — ");
        if let Some((cut, _)) = clean.char_indices().nth(240) {
            line.push_str(&clean[..cut]);
            line.push_str(&format!(
                "… (first 240 characters / 前 240 字) {}",
                show(id)
            ));
        } else {
            line.push_str(&clean);
            if replaced_report {
                line.push(' ');
                line.push_str(&show(id));
            }
        }
    };
    if let JsonValue::Object(fields) = value
        && let Some(JsonValue::Array(events)) = fields.get_mut("events")
    {
        for event in events {
            let JsonValue::Object(event) = event else {
                continue;
            };
            if !matches!(text(event, "kind"), Some("task_reported" | "run_done")) {
                continue;
            }
            let Some(JsonValue::Object(record)) = event.get("record") else {
                continue;
            };
            let Some(JsonValue::Object(data)) = record.get("data") else {
                continue;
            };
            let Some(id) = text(data, "taskId").or_else(|| match record.get("scope") {
                Some(JsonValue::Object(scope)) => text(scope, "taskId"),
                _ => None,
            }) else {
                continue;
            };
            let report = text(record, "action") == Some("task.report");
            let row = if report {
                let Some(row) = store.get("tasks", id)? else {
                    continue;
                };
                // An older audit must never quote a newer report on this task.
                if let Some(result) = text(data, "resultId")
                    && number(&row.fields, "reportRevision")
                        .is_none_or(|n| result != format!("report:{id}:{n}"))
                {
                    continue;
                }
                Some(row)
            } else if let Some(review) = text(data, "reviewId") {
                store.get("review-records", review)?
            } else if let Some(request) = text(data, "requestMessageId") {
                review_by_request(store, request)?
            } else {
                None
            };
            let id = id.to_owned();
            if let Some(row) = row
                && let Some(JsonValue::String(line)) = event.get_mut("text")
            {
                if report && text(&row.fields, "summary").is_some_and(|s| !s.trim().is_empty()) {
                    *line = format!("task {id} REPORTED / 已回報");
                }
                append(line, &id, &row, report);
            }
        }
    }
    if let Some(open) = open {
        for item in &mut open.shown {
            if item.kind == "reported"
                && let Some(task) = store.get("tasks", &item.item_id)?
            {
                let review = current_review(store, &task)?;
                append(
                    &mut item.text,
                    &task.id,
                    review.as_ref().unwrap_or(&task),
                    false,
                );
            }
        }
    }
    Ok(())
}

fn read_open(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: &str,
    actor: &str,
    principal: &wefton_policy_rules::rbac::Principal,
    agent: Option<&str>,
    context: &GlobalContext,
) -> Result<Option<crate::leader_queue::WaitOpen>, WeftonError> {
    let _global_reads = state.store().hold_read_connection();
    let reader = crate::commands::inbox::inbox_command::reader(state, project, principal)?;
    if !reader.may_read(None) {
        return Ok(None);
    }
    let store = state.project_store(project)?;
    let _project_reads = store.hold_read_connection();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    let items = crate::leader_queue::collect_open(
        state.store(),
        store,
        project,
        Some(actor),
        agent,
        now_ms,
        &reader,
        &context.data_dir,
    );
    if items.is_empty() {
        return Ok(None);
    }
    let mut open = crate::leader_queue::wait_open(items, project, actor);
    crate::leader_queue::at_data_dir(&mut open.shown, &context.data_dir, &context.data_source);
    open.more_command = crate::next_commands::command_at_data_dir(
        open.more_command,
        &context.data_dir,
        &context.data_source,
    );
    Ok(Some(open))
}

/// Keep the waiter's leader lease alive while the wait blocks. Same
/// rule as `keep_acting_leader`: the holder agent by its seat, a human
/// by the principal on the lease. Best effort: errors are swallowed,
/// so a wait never fails because the renewal did.
fn renew_waiter_lease(set: &wefton_cli::compose::ServiceSet, project: &str, actor: &str) -> u64 {
    // A bound process renews only for the seat it is bound to.
    match wefton_cli::caller::binding() {
        wefton_cli::caller::Binding::Broken(_) => return OPEN_POLL_MS,
        wefton_cli::caller::Binding::Agent(id) if actor != format!("agent:{id}") => {
            return OPEN_POLL_MS;
        }
        _ => {}
    }
    let Some(state) = set.state_inputs().map(|inputs| inputs.state.clone()) else {
        return OPEN_POLL_MS;
    };
    let leases = match wefton_agents::lease_store::lease_store(
        state,
        std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
    ) {
        Ok(leases) => leases,
        Err(_) => return OPEN_POLL_MS,
    };
    let now = std::time::SystemTime::now;
    use wefton_agents::lease_store::{renew_for_actor_outcome, renew_for_holder_outcome};
    let outcome = match wefton_policy_rules::rbac::agent_id_of(actor) {
        Some(agent) => renew_for_holder_outcome(&leases, project, &agent, now),
        None => renew_for_actor_outcome(&leases, project, actor, now),
    };
    // Every slice gives the full time again. Poll at least four times
    // per lifetime, so a live lease never lapses between slices.
    match outcome {
        Ok(held) if held.live => (held.ttl.as_millis() / 4).clamp(1, OPEN_POLL_MS.into()) as u64,
        _ => OPEN_POLL_MS,
    }
}

/// The newest audit position: one small read. Task, review and
/// notice changes are audited, so a still tip means the open list
/// cannot have moved for those; new messages wake through the event
/// scan itself. `None` when the tip cannot be read; the caller then
/// re-reads, so a broken tip only costs reads, never a lost wake.
fn store_tip(set: &wefton_cli::compose::ServiceSet) -> Option<u64> {
    let state = set.state_inputs()?.state.clone();
    state
        .audit()
        .read_tail(1, &mut |_| {})
        .ok()?
        .last()
        .map(|record| record.seq)
}

/// True when the open list is due for another read: the first slice
/// always reads, then only a moved (or unreadable) audit tip, or the
/// backstop when the tip stands still.
fn open_reread_due(
    read_yet: bool,
    last_sign: Option<u64>,
    sign: Option<u64>,
    elapsed_ms: u128,
) -> bool {
    !read_yet || sign.is_none() || sign != last_sign || elapsed_ms >= u128::from(OPEN_REREAD_MAX_MS)
}

fn is_ahead_cursor(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason)) if reason == "wait_cursor_ahead"
    )
}

/// A well-formed cursor past the project's heads says where the wait
/// went on from. It carries no reason token: the wait was not refused.
const CURSOR_RESET_WARNING: &str = "the wait cursor was ahead of this project, restarted from the head / 等待游標已超前此專案，已從起點重新開始";

/// Append one warning line to a wait answer, in text and in `--json`.
fn push_warning(value: &mut JsonValue, warning: &str) {
    let JsonValue::Object(fields) = value else {
        return;
    };
    match fields.get_mut("warnings") {
        Some(JsonValue::Array(warnings)) => {
            warnings.push(JsonValue::String(warning.to_string()));
        }
        _ => {
            fields.insert(
                "warnings".to_string(),
                JsonValue::Array(vec![JsonValue::String(warning.to_string())]),
            );
        }
    }
}

fn result_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

/// Splice the open list into a wait answer: the `open` array, the
/// hidden count, and the hash of what was printed on the cursor.
fn attach_open(
    value: &mut JsonValue,
    open: Option<&crate::leader_queue::WaitOpen>,
    delivery_events: bool,
) {
    let JsonValue::Object(fields) = value else {
        return;
    };
    match open {
        Some(open) => {
            if let Some(JsonValue::String(cursor)) = fields.get("cursor").cloned() {
                fields.insert(
                    "cursor".to_string(),
                    JsonValue::String(wefton_messages::wait_events::with_open_hash(
                        &cursor, &open.hash,
                    )),
                );
            }
            // The installed JSON contract delivers a leader's notices
            // as events. Project only the final capped list and never
            // repeat the same occurrence in open.
            let mut delivered = Vec::new();
            let items = open.shown.iter().filter(|item| {
                if delivery_events && let Some(event) = item.notice_event() {
                    delivered.push(event);
                    return false;
                }
                true
            });
            fields.insert("open".to_string(), open_json(items));
            if !delivered.is_empty() {
                if let Some(JsonValue::Array(events)) = fields.get_mut("events") {
                    events.extend(delivered);
                } else {
                    fields.insert("events".into(), JsonValue::Array(delivered));
                }
                fields.insert("timeout".into(), JsonValue::Bool(false));
            }
            fields.insert(
                "openMore".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    open.more,
                )),
            );
        }
        None => {
            fields.insert("open".to_string(), JsonValue::Array(Vec::new()));
            fields.insert(
                "openMore".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
            );
        }
    }
}

fn open_json<'a>(items: impl Iterator<Item = &'a crate::leader_queue::QueueItem>) -> JsonValue {
    JsonValue::Array(
        items
            .map(|item| {
                JsonValue::Object(BTreeMap::from([
                    ("kind".to_string(), JsonValue::String(item.kind.to_string())),
                    ("id".to_string(), JsonValue::String(item.item_id.clone())),
                    ("since".to_string(), JsonValue::String(item.since.clone())),
                    ("text".to_string(), JsonValue::String(item.text.clone())),
                    (
                        "next".to_string(),
                        item.next
                            .as_deref()
                            .map(str::to_string)
                            .map(JsonValue::String)
                            .unwrap_or(JsonValue::Null),
                    ),
                ]))
            })
            .collect(),
    )
}

#[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
fn run_dispatch_wait(
    context: &GlobalContext,
    project: &str,
    actor: &str,
    flags: &Flags,
    timeout_ms: u64,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use std::time::Duration;
    use wefton_contracts::stall_zero::{DispatchObservation, DispatchSelector};
    use wefton_feature_ports::stall_zero::DispatchEventsPort;

    let selector = match (
        flags.all("dispatch").as_slice(),
        flags.all("request-id").as_slice(),
    ) {
        ([id], []) => Some(DispatchSelector::Dispatch(id.clone())),
        ([], [id]) => Some(DispatchSelector::RequestId(id.clone())),
        ([], []) => None,
        _ => return Err(usage()),
    };
    if flags.value("agent").is_some()
        || (selector.is_some() && (flags.value("for").is_some() || flags.value("since").is_some()))
        || flags.all("since").len() > 1
    {
        return Err(usage());
    }
    let cursor = flags
        .value("since")
        .map(|raw| {
            raw.strip_prefix('e')
                .filter(|seq| !seq.is_empty() && seq.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|seq| seq.parse::<u64>().ok())
                .ok_or_else(usage)
        })
        .transpose()?;
    use crate::n01_session_command::with_services_no_bootstrap;
    with_services_no_bootstrap(context, Some(project), |set, handles| {
        let actor = canonical_actor_of(handles.as_ref(), actor, Some(project));
        let (state, execution) = crate::n01_commands::imp::inputs_of(set)?;
        let clock = execution.clock.as_ref();
        let budget = Duration::from_millis(timeout_ms);
        let port = wefton_messages::wait_events::dispatch_event_reader_with_owner(
            state.state.as_ref(),
            clock,
            handles.as_ref(),
        );
        let (timeout, value) = match selector {
            Some(selector) => {
                match port.wait_dispatch(project, &actor, selector, clock.now() + budget)? {
                    DispatchObservation::End(end) => {
                        (false, serde_json::json!({"timeout": false, "end": end}))
                    }
                    DispatchObservation::ObservationTimeout => {
                        (true, serde_json::json!({"timeout": true, "end": null}))
                    }
                }
            }
            None => {
                let mut after = match cursor {
                    Some(after) => after,
                    None => port.read_dispatch_events(project, &actor, 0)?.through,
                };
                let elapsed = clock.elapsed_origin();
                loop {
                    let page = port.read_dispatch_events(project, &actor, after)?;
                    after = page.through;
                    let remaining = budget.saturating_sub(elapsed());
                    let timeout = page.events.is_empty() && remaining.is_zero();
                    if timeout || !page.events.is_empty() {
                        break (
                            timeout,
                            serde_json::json!({"timeout": timeout, "cursor": format!("e{after}"), "events": page.events}),
                        );
                    }
                    clock.sleep(remaining.as_millis().clamp(1, 100) as u64);
                }
            }
        };
        let rendered = wefton_foundation::redact::scrub_secrets(
            &value.to_string(),
            &wefton_foundation::redact::held_value_registry(),
        );
        writeln!(out, "{}", Screen::json(&rendered))
            .map_err(crate::n01_commands::imp::io_failure)?;
        Ok(if timeout {
            ExitCode::NotBuilt
        } else {
            ExitCode::Success
        })
    })
}

#[cfg(test)]
mod open_reread_tests {
    use super::{OPEN_REREAD_MAX_MS, open_reread_due};

    #[test]
    fn reread_schedule() {
        // The first slice always reads.
        assert!(open_reread_due(false, None, None, 0));
        assert!(open_reread_due(false, Some(7), Some(7), 0));
        // A still tip and a fresh read: no re-read.
        assert!(!open_reread_due(true, Some(7), Some(7), 0));
        // A moved tip re-reads.
        assert!(open_reread_due(true, Some(7), Some(8), 0));
        // An unreadable tip re-reads: fail open, never a lost wake,
        // even when the last tip was unreadable too.
        assert!(open_reread_due(true, None, None, 0));
        assert!(open_reread_due(true, Some(7), None, 0));
        // The backstop re-reads even when the tip stands still.
        assert!(open_reread_due(
            true,
            Some(7),
            Some(7),
            u128::from(OPEN_REREAD_MAX_MS)
        ));
        assert!(!open_reread_due(
            true,
            Some(7),
            Some(7),
            u128::from(OPEN_REREAD_MAX_MS) - 1
        ));
    }
}

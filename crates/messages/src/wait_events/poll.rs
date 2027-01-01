use super::scan;
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

pub fn wait_for_events(
    waiter: &crate::wait_events::EventWaiter,
    request: &crate::wait_events::WaitRequest,
) -> Result<crate::wait_events::WaitResult, wefton_foundation::core_error::WeftonError> {
    if request.timeout_ms == 0 || request.timeout_ms > 3_600_000 {
        return Err(scan::refusal(
            ErrorCode::InvalidInput,
            "invalid_timeout",
            "wait timeout is 1 to 3600 seconds / 等待逾時為 1 至 3600 秒",
        ));
    }
    let poll_ms = if request.poll_ms == 0 {
        crate::wait_events::default_wait_poll_ms()
    } else {
        request.poll_ms
    };
    let tick = waiter._clock.elapsed_origin();
    let start = tick();
    let budget_ms = u128::from(request.timeout_ms);
    let state = &waiter._state;
    let project_store = state.project_store(&request.project_id)?;
    let given = crate::wait_events::parse_wait_cursor(request.since.as_deref())?;
    let heads = crate::wait_events::WaitCursor {
        message_seq: Some(scan::message_head(
            project_store,
            &request.project_id,
            given.message_seq,
        )?),
        audit_seq: Some(scan::audit_head(state.audit())?),
        run_ended_ms: Some(scan::run_head(project_store, waiter._clock.as_ref())?),
    };
    let mut cursor = crate::wait_events::WaitCursor {
        message_seq: Some(given.message_seq.or(heads.message_seq).unwrap_or(0)),
        audit_seq: Some(given.audit_seq.or(heads.audit_seq).unwrap_or(0)),
        run_ended_ms: Some(given.run_ended_ms.or(heads.run_ended_ms).unwrap_or(0)),
    };
    if cursor.message_seq > heads.message_seq
        || cursor.audit_seq > heads.audit_seq
        // Run records can be pruned, so the current run head may move
        // backwards. Only a timestamp beyond the clock is certainly future.
        || cursor.run_ended_ms > Some(scan::system_ms(waiter._clock.now()))
    {
        return Err(scan::ahead(&heads));
    }
    let principal = wefton_policy_rules::rbac::parse_principal(&request.actor_ref);
    let mut warnings = Vec::new();
    let mut warned_gap = false;
    loop {
        // Share connections, never a snapshot. Release both before writing
        // notices or sleeping so an idle waiter cannot keep the WAL open.
        let mut reads = Some((
            state.store().hold_read_connection(),
            project_store.hold_read_connection(),
        ));
        let now_ms = scan::system_ms(waiter._clock.now());
        let reader =
            crate::reader::Reader::load(project_store, &request.project_id, &principal, || {
                waiter._agents.current_leader(&request.project_id)
            })?;
        let mut events = Vec::new();
        let mut live_decision = false;
        if request.for_kinds != crate::wait_events::WaitKind::Run {
            let leader = wefton_state_ports::leader_inbox::office_leader(
                project_store,
                &request.project_id,
                waiter._clock.now(),
            )?;
            if reader.may_read(None) {
                let previous = warnings.len();
                warnings.extend(
                    crate::task_lifecycle::dependency_choices(state.as_ref(), &request.project_id)
                        .map_err(|e| crate::reader::read_error("tasks", e))?
                        .into_iter()
                        .filter(|choice| {
                            request.agent.as_ref().is_none_or(|agent| {
                                &choice.agent == agent || Some(agent.as_str()) == leader.as_deref()
                            })
                        })
                        .map(|choice| choice.text),
                );
                live_decision = warnings.len() > previous;
                if live_decision {
                    drop(reads.take());
                    crate::task_lifecycle::queue_dependency_choices(
                        state.as_ref(),
                        &request.project_id,
                        waiter._clock.now(),
                    )?;
                }
            }
            // A poll may wake for a notice, but only the writer knows
            // which occurrences made it through the final flush.
            let notices: Vec<_> = if reader.may_read(None) {
                wefton_state_ports::leader_inbox::peek_matching(
                    project_store,
                    &request.project_id,
                    |n| {
                        request.agent.as_deref().is_none_or(|want| {
                            n.agent == want
                                && (!reader.may_mark()
                                    || request.actor_ref.strip_prefix("agent:") == Some(want))
                        })
                    },
                )
                .map_err(|e| crate::reader::read_error("leader-inbox", e))?
                .0
                .into_iter()
                .take(20)
                .collect()
            } else {
                Vec::new()
            };
            if !notices.is_empty() {
                warnings.retain(|line| !notices.iter().any(|notice| notice.text == *line));
                if request.since.is_none() {
                    events.extend(notices.into_iter().map(super::scan::leader_notice));
                }
            }
            events.extend(scan::scan_messages(
                project_store,
                request.agent.as_deref(),
                cursor.message_seq.unwrap_or(0),
                &request.project_id,
                &request.actor_ref,
                &reader,
                // A fresh wait names no cursor: unread BLOCKERs come
                // along at once, never "no events" while one lies unread.
                request.since.as_deref(),
            )?);
        }
        let mut gap = None;
        if reader.may_read(None) && request.for_kinds != crate::wait_events::WaitKind::Message {
            let tip = std::cell::OnceCell::new();
            let main = || {
                tip.get_or_init(|| waiter.project_main(&request.project_id))
                    .clone()
            };
            let (audit_events, audit_gap) = scan::scan_audit(
                state.audit(),
                project_store,
                &request.project_id,
                request.agent.as_deref(),
                &cursor,
                &request.actor_ref,
                now_ms,
                &main,
            )?;
            gap = audit_gap;
            events.extend(audit_events);
            events.extend(crate::wait_events::runs::scan_runs(
                project_store,
                request.agent.as_deref(),
                cursor.run_ended_ms.unwrap_or(0),
                now_ms,
                &request.project_id,
                &request.actor_ref,
                &main,
            )?);
        }
        if let Some(first) = gap
            && !warned_gap
        {
            warned_gap = true;
            warnings.push(format!(
                "events before a{first} were archived / 早於 a{first} 的事件已封存"
            ));
        }
        events.sort_by(|left, right| {
            (
                scan::event_ms(left),
                scan::event_rank(left),
                scan::event_seq(left),
            )
                .cmp(&(
                    scan::event_ms(right),
                    scan::event_rank(right),
                    scan::event_seq(right),
                ))
        });
        if !events.is_empty() || live_decision {
            for event in &events {
                let Ok(number) = event.seq[1..].parse::<u64>() else {
                    continue;
                };
                if event.seq.starts_with('m') {
                    cursor.message_seq = cursor.message_seq.max(Some(number));
                } else if event.seq.starts_with('a') {
                    cursor.audit_seq = cursor.audit_seq.max(Some(number));
                } else if event.seq.starts_with('r') {
                    cursor.run_ended_ms = cursor.run_ended_ms.max(Some(number));
                }
            }
            return Ok(crate::wait_events::WaitResult {
                timeout: false,
                events,
                cursor: crate::wait_events::format_wait_cursor(&cursor),
                warnings,
            });
        }
        drop(reads);
        let spent_ms = tick().saturating_sub(start).as_millis();
        if spent_ms >= budget_ms {
            return Ok(crate::wait_events::WaitResult {
                timeout: true,
                events: Vec::new(),
                cursor: crate::wait_events::format_wait_cursor(&cursor),
                warnings,
            });
        }
        let remaining = budget_ms.saturating_sub(spent_ms).min(u64::MAX as u128) as u64;
        waiter._clock.sleep(poll_ms.min(remaining.max(1)));
    }
}

pub fn wait_lines(result: &crate::wait_events::WaitResult) -> Vec<String> {
    let mut lines: Vec<String> = result
        .events
        .iter()
        .map(|event| {
            use wefton_contracts::outside_text::{Outside, Screen};
            Screen::event(
                Outside::read(&event.seq),
                scan::kind_label(&event.kind),
                Outside::read(&event.agent),
                &event.text,
            )
        })
        .collect();
    if result.timeout {
        lines.push("no events".to_string());
    }
    lines.push(format!("next --since {}", result.cursor));
    lines
}

pub(super) fn event_json(event: &crate::wait_events::WaitEvent) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("seq".to_string(), JsonValue::String(event.seq.clone())),
        (
            "kind".to_string(),
            JsonValue::String(scan::kind_label(&event.kind).to_string()),
        ),
        ("agent".to_string(), JsonValue::String(event.agent.clone())),
        ("text".to_string(), JsonValue::String(event.text.clone())),
        (
            "at_ms".to_string(),
            event
                .at
                .map(|at| {
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        scan::system_ms(at),
                    ))
                })
                .unwrap_or(JsonValue::Null),
        ),
        ("record".to_string(), event.record.clone()),
    ]))
}

pub fn wait_json(result: &crate::wait_events::WaitResult) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("timeout".to_string(), JsonValue::Bool(result.timeout)),
        (
            "cursor".to_string(),
            JsonValue::String(result.cursor.clone()),
        ),
        (
            "events".to_string(),
            JsonValue::Array(result.events.iter().map(event_json).collect()),
        ),
        (
            "warnings".to_string(),
            JsonValue::Array(
                result
                    .warnings
                    .iter()
                    .map(|warning| JsonValue::String(warning.clone()))
                    .collect(),
            ),
        ),
    ]))
}

pub(super) struct DispatchEventReader<'a> {
    pub(super) state: &'a dyn wefton_state_ports::store::StatePorts,
    pub(super) projects: Option<&'a dyn wefton_feature_ports::projects::ProjectService>,
    pub(super) clock: &'a dyn wefton_execution_ports::clock::ClockPort,
}

impl wefton_feature_ports::stall_zero::DispatchEventsPort for DispatchEventReader<'_> {
    fn wait_dispatch(
        &self,
        project: &str,
        principal: &str,
        selector: wefton_contracts::stall_zero::DispatchSelector,
        deadline: std::time::SystemTime,
    ) -> Result<
        wefton_contracts::stall_zero::DispatchObservation,
        wefton_foundation::core_error::WeftonError,
    > {
        use std::time::Duration;
        use wefton_contracts::stall_zero::DispatchObservation;
        use wefton_state_ports::stall_zero::DispatchLedger;

        self.authorize_feed(project, principal)?;
        let store = self.state.project_store(project)?;
        let ledger = DispatchLedger::new(store, project);
        let dispatch = ledger.lookup(principal, &selector)?.ok_or_else(|| {
            scan::refusal(
                ErrorCode::NotFound,
                "dispatch_not_found",
                "dispatch not found / 找不到派送",
            )
        })?;
        if let Some(end) = ledger.end(&dispatch.dispatch_id)? {
            return Ok(DispatchObservation::End(Box::new(end)));
        }
        let mut after = ledger.event_head()?;
        if let Some(end) = ledger.end(&dispatch.dispatch_id)? {
            return Ok(DispatchObservation::End(Box::new(end)));
        }
        let budget = deadline
            .duration_since(self.clock.now())
            .unwrap_or_default();
        let elapsed = self.clock.elapsed_origin();
        loop {
            let remaining = budget.saturating_sub(elapsed());
            if remaining.is_zero() {
                return Ok(DispatchObservation::ObservationTimeout);
            }
            self.clock
                .sleep(remaining.min(Duration::from_millis(100)).as_millis().max(1) as u64);
            self.authorize_feed(project, principal)?;
            let through = ledger.event_head()?;
            if after != through
                && ledger
                    .read_events(after, through, principal, false)?
                    .iter()
                    .any(|event| {
                        event.kind == wefton_contracts::stall_zero::ProjectEventKind::TurnEnd
                            && event.dispatch_id.as_deref() == Some(&dispatch.dispatch_id)
                    })
                && let Some(end) = ledger.end(&dispatch.dispatch_id)?
            {
                return Ok(DispatchObservation::End(Box::new(end)));
            }
            after = through;
        }
    }

    fn read_dispatch_events(
        &self,
        project: &str,
        principal: &str,
        after: u64,
    ) -> Result<
        wefton_feature_ports::stall_zero::EventPageV1,
        wefton_foundation::core_error::WeftonError,
    > {
        self.authorize_feed(project, principal)?;
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(
            self.state.project_store(project)?,
            project,
        );
        let through = ledger.event_head()?;
        if after > through {
            return Err(scan::refusal(
                ErrorCode::Conflict,
                "wait_cursor_ahead",
                "event cursor ahead of source head / 事件游標超出目前範圍",
            ));
        }
        Ok(wefton_feature_ports::stall_zero::EventPageV1 {
            through,
            events: if after == through {
                Vec::new()
            } else {
                let owner = if principal.starts_with("human:") {
                    self.projects
                        .map(|projects| projects.project_owner(project))
                        .transpose()?
                        .flatten()
                        .as_deref()
                        == Some(principal)
                } else {
                    false
                };
                ledger.read_events(after, through, principal, owner)?
            },
        })
    }
}

impl DispatchEventReader<'_> {
    fn authorize_feed(
        &self,
        project: &str,
        principal: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_policy_rules::rbac::{Principal, parse_principal};
        let denied = || {
            scan::refusal(
                ErrorCode::Forbidden,
                "dispatch_feed_forbidden",
                "dispatch feed access forbidden / 無權存取派送事件",
            )
        };
        if principal.chars().any(char::is_control) {
            return Err(denied());
        }
        match parse_principal(principal) {
            Principal::Human(_) => Ok(()),
            Principal::Agent(id) => {
                let row = self
                    .state
                    .project_store(project)?
                    .get("agents", &id)?
                    .ok_or_else(denied)?;
                let field = |key| row.fields.get(key).and_then(scan::text_of);
                if field("projectId") == Some(project)
                    && matches!(field("status"), Some("IDLE" | "BUSY"))
                    && matches!(row.fields.get("retiredAt"), None | Some(JsonValue::Null))
                    && matches!(
                        row.fields.get("revoked"),
                        None | Some(JsonValue::Bool(false))
                    )
                {
                    Ok(())
                } else {
                    Err(denied())
                }
            }
            Principal::Invalid => Err(denied()),
        }
    }
}

//! ONE answer to "can this seat start now".
//!
//! Turn start (`launch_preflight.rs` on Linux, `session_host_service.rs` on
//! Windows), the dispatcher pack (`role_pack.rs`), and host `DISPATCH`
//! validation (`compose_dispatch.rs` via `SessionService::check_seat_start`)
//! all call [`can_seat_start_now`] so they cannot disagree.
//!
//! A seat that is only `BUSY` can start (busy is orthogonal to startability).

use super::{SessionCoordinator, model_check, model_retirement};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::sessions::SeatStartStatus;
use wefton_feature_ports::usage::UsageService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_usage::runtime_holds::HoldKind;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatStartMode {
    ReadOnly,
    TurnStart,
}

pub(super) struct SeatStartCheck<'a> {
    pub(super) project_id: &'a str,
    pub(super) agent_id: &'a str,
    pub(super) agent: &'a JsonValue,
    pub(super) model_override: Option<&'a str>,
    pub(super) effort_override: Option<&'a str>,
    pub(super) ignore_quota: bool,
    pub(super) check_login: bool,
    pub(super) mode: SeatStartMode,
    /// The named flags were replayed from an accepted turn record (a
    /// recovery restart), not typed for this run: the model was
    /// accepted before, so a refusal says gone, never unknown.
    pub(super) replayed: bool,
}

impl<'a> SeatStartCheck<'a> {
    pub(super) fn pin(&self) -> Option<&'a str> {
        str_field(self.agent, "modelId")
            .or_else(|| str_field(self.agent, "model"))
            .filter(|model| *model != "runtime-default")
    }

    pub(super) fn pinned_cli_id(&self) -> Option<&'a str> {
        let JsonValue::Object(fields) = self.agent else {
            return None;
        };
        let choice = fields.get("choiceRecord")?;
        (str_field(choice, "model") == self.pin())
            .then(|| str_field(choice, "cliId"))
            .flatten()
    }

    pub(super) fn retired_pin(&self) -> Option<&'a str> {
        str_field(self.agent, "retiredModelId")
    }

    pub(super) fn runtime(&self) -> &'a str {
        str_field(self.agent, "runtimePluginId").unwrap_or_default()
    }

    pub(super) fn role(&self) -> String {
        str_field(self.agent, "role")
            .unwrap_or("worker")
            .to_ascii_lowercase()
    }

    pub(super) fn pinned_effort(&self) -> Option<&'a str> {
        str_field(self.agent, "effort")
    }

    pub(super) fn retirement_hold(&self) -> Option<&'a str> {
        str_field(
            self.agent,
            wefton_state_ports::stall_zero::MODEL_RETIREMENT_HOLD,
        )
    }

    pub(super) fn retirement_list_revision(&self) -> Option<u64> {
        u64_field(
            self.agent,
            wefton_state_ports::stall_zero::MODEL_RETIREMENT_LIST,
        )
    }

    pub(super) fn settings(&self) -> (Option<&'a str>, Option<&'a str>) {
        (
            self.model_override.or(self.pin()),
            self.effort_override.or_else(|| self.pinned_effort()),
        )
    }

    /// Where the judged model name comes from. A replayed turn, an
    /// unnamed turn, and a name that stands in the seat's own record
    /// (even when typed again on this command) were accepted before:
    /// stored, so a refusal says gone. Only a freshly typed name the
    /// seat does not hold is typed, so a name nobody ever offered
    /// says unknown.
    pub(super) fn model_origin(&self) -> wefton_contracts::launch_answer::ModelOrigin {
        use wefton_contracts::launch_answer::ModelOrigin;
        if self.replayed
            || self
                .model_override
                .is_none_or(|asked| Some(asked) == self.pin())
        {
            ModelOrigin::Stored
        } else {
            ModelOrigin::Typed
        }
    }
}

fn str_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn u64_field(value: &JsonValue, key: &str) -> Option<u64> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
            Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Some(*n as u64),
            _ => None,
        },
        _ => None,
    }
}

fn bool_field(value: &JsonValue, key: &str) -> bool {
    matches!(
        value,
        JsonValue::Object(fields) if fields.get(key) == Some(&JsonValue::Bool(true))
    )
}

pub(super) fn format_utc_iso_ms(ms: u64) -> String {
    let total_secs = ms / 1_000;
    let days = (total_secs / 86_400) as i64;
    let seconds = total_secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

pub(super) fn format_utc_iso_system(time: SystemTime) -> Option<String> {
    let dur = time.duration_since(UNIX_EPOCH).ok()?;
    let ms = u64::try_from(dur.as_millis()).ok()?;
    Some(format_utc_iso_ms(ms))
}

/// UTC `HH:MMZ`, rounded up to the minute so the stated time is really free.
pub(super) fn format_utc_hhmm_ms(ms: u64) -> String {
    let secs = (ms.saturating_add(59_999) / 60_000).saturating_mul(60) % 86_400;
    format!("{:02}:{:02}Z", secs / 3600, (secs % 3600) / 60)
}

pub(super) fn single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ").trim().to_owned()
}

pub(super) struct SeatStartDecision {
    pub(super) status: SeatStartStatus,
    /// Preserves the exact refusal error (repair command, error code) when
    /// turn start refuses.
    pub(super) error: Option<WeftonError>,
}

fn evaluate_seat_start(
    coordinator: &SessionCoordinator,
    input: &SeatStartCheck<'_>,
    model: Option<&Result<model_check::Selection, WeftonError>>,
    login_cache: Option<&mut BTreeMap<String, Result<(), WeftonError>>>,
) -> Result<SeatStartDecision, WeftonError> {
    let deny = |code: &str, reason: String, ends_at: Option<String>, error: WeftonError| {
        Ok(SeatStartDecision {
            status: SeatStartStatus::Cannot {
                code: code.to_owned(),
                reason: single_line(&reason),
                ends_at,
            },
            error: Some(error),
        })
    };

    let runtime = input.runtime();
    // Hosted turns carry the decision from preflight into the lock.
    let selection = if let Some(model) = model {
        let selection = match model {
            Ok(selection) => selection,
            Err(err) => {
                let code = match err.details.get("reason") {
                    Some(JsonValue::String(reason)) => reason.clone(),
                    _ => "model_unavailable".to_owned(),
                };
                return deny(&code, err.message.clone(), None, err.clone());
            }
        };
        use model_check::PinAvailability;
        let reason = match &selection.availability {
            PinAvailability::GoneWithoutFollower { pin, repair, .. } => {
                Some(model_retirement::hold_notice(
                    coordinator,
                    &super::host_resolution::HostIdentity {
                        project_id: input.project_id.into(),
                        agent_id: input.agent_id.into(),
                        runtime_plugin_id: runtime.into(),
                    },
                    pin,
                    repair.as_ref(),
                )?)
            }
            _ if selection.holds(input) => input.retirement_hold().map(str::to_owned),
            _ => None,
        };
        if let Some(reason) = reason {
            let code = "model_retirement_hold";
            return deny(
                code,
                reason.clone(),
                None,
                model_retirement::held_error(reason, false),
            );
        }
        if let Err(error) = model_check::require_runtime_role(input) {
            return deny(
                wefton_contracts::launch_answer::REASON_ROLE,
                error.message.clone(),
                None,
                error,
            );
        }
        Some(selection)
    } else {
        None
    };

    // 1. Paused after failures.
    if bool_field(input.agent, "paused") {
        let count = u64_field(input.agent, "consecutiveFailures").unwrap_or(0);
        let reason = if count > 0 {
            format!("paused after failures ({count} consecutive)")
        } else {
            "paused after failures".to_owned()
        };
        let err = WeftonError {
            code: ErrorCode::Conflict,
            message: format!("agent {} cannot start: {reason}", input.agent_id),
            details: [("reason".into(), JsonValue::String("agent_paused".into()))].into(),
        };
        return deny("agent_paused", reason, None, err);
    }
    if let Some(selection) = selection {
        let turn_model = selection.wire.as_deref();
        let now_system = coordinator._clock.now();
        let now_ms = now_system
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0);

        if let Err(err) = super::host_runtime_holds::peek_admit_agent(
            coordinator,
            Some(input.project_id),
            input.agent_id,
            runtime,
            turn_model,
            input.ignore_quota,
            input.mode == SeatStartMode::TurnStart,
        ) {
            let code = match err.details.get("reason") {
                Some(JsonValue::String(r)) => r.clone(),
                _ => "runtime_held".to_owned(),
            };
            let ends_at = match err
                .details
                .get("next_eligible_ms")
                .or_else(|| err.details.get("reset_at_ms"))
            {
                Some(JsonValue::Number(JsonNumber::Unsigned(ms))) => Some(format_utc_iso_ms(*ms)),
                Some(JsonValue::Number(JsonNumber::Signed(ms))) if *ms >= 0 => {
                    Some(format_utc_iso_ms(*ms as u64))
                }
                _ => None,
            };
            let is_api_route = matches!(
                err.details.get("window"),
                Some(JsonValue::String(w)) if w == "api-route"
            );
            let reason = if is_api_route && ends_at.is_none() {
                let en = err
                    .message
                    .split_once(" / ")
                    .map_or(err.message.as_str(), |(left, _)| left);
                single_line(en)
            } else if code == "runtime_quota_held" {
                match &ends_at {
                    Some(t) => format!("quota used up until {t}"),
                    None => "quota used up".to_owned(),
                }
            } else if code == "runtime_rate_held" {
                match &ends_at {
                    Some(t) => format!("runtime held until {t}"),
                    None => "runtime held".to_owned(),
                }
            } else {
                single_line(&err.message)
            };
            return deny(&code, reason, ends_at, err);
        }

        let root = coordinator._store.store();
        let accounts = wefton_usage::vendor_accounts::ordered(root, runtime)?;
        let peek = |pool: &wefton_contracts::model_ids::SeatPool| {
            if input.ignore_quota {
                return Ok(None);
            }
            match coordinator._services.quota_peek(
                input.project_id,
                Some(input.agent_id),
                pool,
                now_system,
            ) {
                Err(error) if error.code == ErrorCode::Unsupported => Ok(None),
                result => result,
            }
        };

        if !accounts.is_empty() {
            let store = coordinator._store.project_store(input.project_id)?;
            let holds = wefton_usage::runtime_holds::peek_all(root, now_ms)?;
            let catalog = wefton_feature_ports::launch_judge::pool_catalog(
                wefton_state_ports::store::RecordReader::Store(root),
            );
            let mut all_held = true;
            let mut all_quota = true;
            let mut ledger_held = false;
            let mut earliest: Option<SystemTime> = None;
            for acc in &accounts {
                let pool = wefton_feature_ports::launch_judge::peek_account_pool(
                    store,
                    input.agent_id,
                    runtime,
                    &acc.label,
                    turn_model.or(input.pin()),
                )?;
                // A daily marker only steers failover during admission. A new
                // admission clears it and asks the ledger at today's limit.
                let mut active = holds
                    .iter()
                    .filter(|hold| {
                        pool.covers_hold(&catalog, hold.pool(), hold.quota_group())
                            && !(matches!(hold.kind, HoldKind::Quota { .. })
                                && (input.ignore_quota
                                    || hold.reason == super::host_runtime_holds::DAILY_COUNT))
                    })
                    .peekable();
                let until = if active.peek().is_some() {
                    // All holds on one account have to expire before it can
                    // start. Any free account suffices for the whole seat.
                    let mut latest = Some(0u64);
                    for hold in active {
                        all_quota &= matches!(hold.kind, HoldKind::Quota { .. });
                        latest = latest
                            .zip(wefton_usage::runtime_holds::deadline(hold))
                            .map(|(prev, next)| prev.max(next));
                    }
                    latest
                        .and_then(|ms| UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms)))
                } else if let Some(hold) = peek(&pool)? {
                    ledger_held = true;
                    hold.resets_at
                } else {
                    all_held = false;
                    break;
                };
                if let Some(at) = until {
                    earliest = Some(earliest.map_or(at, |cur| cur.min(at)));
                }
            }
            if all_held {
                let ends_at = earliest.and_then(format_utc_iso_system);
                let (code, reason) = if all_quota {
                    let msg = match &ends_at {
                        Some(t) => format!("quota used up until {t}"),
                        None => "quota used up".to_owned(),
                    };
                    (
                        if ledger_held {
                            "turn_quota_held"
                        } else {
                            "runtime_quota_held"
                        },
                        msg,
                    )
                } else {
                    let msg = match &ends_at {
                        Some(t) => format!("runtime held until {t}"),
                        None => "runtime held".to_owned(),
                    };
                    ("runtime_rate_held", msg)
                };
                let err = WeftonError {
                    code: ErrorCode::Conflict,
                    message: reason.clone(),
                    details: [("reason".into(), JsonValue::String(code.into()))].into(),
                };
                return deny(code, reason, ends_at, err);
            }
        }

        if !input.ignore_quota && accounts.is_empty() {
            match peek(&wefton_contracts::model_ids::SeatPool::new(
                runtime, None, turn_model, None,
            ))? {
                Some(hold)
                    if hold.exhausted
                        && input.mode == SeatStartMode::TurnStart
                        && coordinator._services.extra_plan_headroom(
                            input.project_id,
                            Some(input.agent_id),
                            &wefton_contracts::model_ids::SeatPool::new(
                                runtime, None, turn_model, None,
                            ),
                            true,
                            now_system,
                        )? => {}
                Some(hold) => {
                    let ends_at = hold.resets_at.and_then(format_utc_iso_system);
                    let reason = match &ends_at {
                        _ if !hold.exhausted => hold.hint.clone(),
                        Some(t) => format!("quota used up until {t}"),
                        None => format!("quota used up ({})", hold.pool),
                    };
                    let err = WeftonError {
                        code: ErrorCode::Conflict,
                        message: reason.clone(),
                        details: [("reason".into(), JsonValue::String("turn_quota_held".into()))]
                            .into(),
                    };
                    return deny(
                        "turn_quota_held",
                        reason,
                        ends_at,
                        super::with_ledger_details(err, &hold),
                    );
                }
                None => {}
            }
        }
    }

    // 4. Runtime signed out.
    if !runtime.is_empty()
        && input.check_login
        && let Some(planner) = coordinator._retained_planner.as_ref()
    {
        let check = || {
            for (cond, res) in planner.launch_conditions(input.project_id, runtime) {
                if cond == wefton_session_rules::launch_conditions::Condition::LoginApproved {
                    res?;
                }
            }
            planner.check_login(runtime, None)
        };
        let result = match login_cache {
            Some(cache) => {
                if let Some(cached) = cache.get(runtime) {
                    cached.clone()
                } else {
                    let outcome = check();
                    cache.insert(runtime.to_owned(), outcome.clone());
                    outcome
                }
            }
            None => check(),
        };
        if let Err(err) = result {
            let reason = format!("runtime signed out ({})", single_line(&err.message));
            return deny("runtime_sign_in_required", reason, None, err);
        }
    }

    Ok(SeatStartDecision {
        status: SeatStartStatus::CanStart,
        error: None,
    })
}

pub(super) fn can_seat_start_now(
    coordinator: &SessionCoordinator,
    input: &SeatStartCheck<'_>,
    login_cache: Option<&mut BTreeMap<String, Result<(), WeftonError>>>,
) -> Result<SeatStartStatus, WeftonError> {
    Ok(predict_start(coordinator, input, login_cache)?.0)
}

pub(super) fn predict_start(
    coordinator: &SessionCoordinator,
    input: &SeatStartCheck<'_>,
    login_cache: Option<&mut BTreeMap<String, Result<(), WeftonError>>>,
) -> Result<(SeatStartStatus, Option<model_check::Selection>), WeftonError> {
    let model = (!input.runtime().is_empty() && input.mode == SeatStartMode::ReadOnly)
        .then(|| model_check::for_seat(coordinator, input));
    let status = evaluate_seat_start(coordinator, input, model.as_ref(), login_cache)?.status;
    Ok((status, model.and_then(Result::ok)))
}

pub(super) fn can_seat_start_by_id(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
) -> Result<SeatStartStatus, WeftonError> {
    let agent = coordinator._services.get_agent(agent_id)?;
    let input = SeatStartCheck {
        project_id,
        agent_id,
        agent: &agent,
        model_override: None,
        effort_override: None,
        ignore_quota: false,
        check_login: coordinator._retained_planner.is_some(),
        mode: SeatStartMode::ReadOnly,
        replayed: false,
    };
    can_seat_start_now(coordinator, &input, None)
}

pub(super) fn require_can_start(
    coordinator: &SessionCoordinator,
    input: &SeatStartCheck<'_>,
) -> Result<(), WeftonError> {
    match evaluate_seat_start(coordinator, input, None, None)? {
        SeatStartDecision {
            status: SeatStartStatus::CanStart,
            ..
        } => Ok(()),
        SeatStartDecision {
            status: SeatStartStatus::Cannot { code, reason, .. },
            error,
        } => Err(error.unwrap_or_else(|| WeftonError {
            code: ErrorCode::Conflict,
            message: format!("agent {} cannot start: {reason}", input.agent_id),
            details: [("reason".into(), JsonValue::String(code))].into(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::{format_utc_hhmm_ms, format_utc_iso_ms};

    #[test]
    fn utc_iso_formats_epoch_and_known_date() {
        assert_eq!(format_utc_iso_ms(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_iso_ms(86_400_000), "1970-01-02T00:00:00Z");
        assert_eq!(format_utc_iso_ms(1_766_707_200_000), "2025-12-26T00:00:00Z");
        assert_eq!(format_utc_hhmm_ms(14 * 3_600_000 + 20 * 60_000), "14:20Z");
        assert_eq!(
            format_utc_hhmm_ms(14 * 3_600_000 + 20 * 60_000 + 1_000),
            "14:21Z"
        );
    }
}

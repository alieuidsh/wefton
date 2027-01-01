pub fn query_timeout_seconds() -> u64 {
    45
}

#[derive(Clone)]
pub struct ReadQuery {
    _isolation: std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _read_state: std::sync::Arc<crate::read_state::ReadState>,
    _health: std::sync::Arc<crate::health::HealthEpisodes>,
    pub(crate) authorize: Option<std::sync::Arc<SourceAuthorization>>,
    recovery: Option<HoldRecovery>,
    #[cfg(test)]
    source: Option<std::sync::Arc<dyn wefton_isolation::usage_source::UsageSourcePort>>,
}

/// Whether a usage source may be launched for this binding: `None` allows
/// it, `Some(cause)` refuses it with the cause code (recorded with the
/// failed read, shown to the person through `answers::failure_text`).
pub type SourceAuthorization =
    dyn Fn(&wefton_contracts::usage_records::UsageBinding) -> Option<String> + Send + Sync;

#[derive(Clone)]
struct HoldRecovery {
    projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    clear: std::sync::Arc<ClearHold>,
}

type ClearHold = dyn Fn(
        &wefton_contracts::model_ids::SeatPool,
        std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>
    + Send
    + Sync;

impl ReadQuery {
    pub(crate) fn with_hold_clear(
        mut self,
        projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
        clear: std::sync::Arc<ClearHold>,
    ) -> Self {
        self.recovery = Some(HoldRecovery { projects, clear });
        self
    }

    #[cfg(test)]
    pub(crate) fn with_test_source(
        mut self,
        source: std::sync::Arc<dyn wefton_isolation::usage_source::UsageSourcePort>,
    ) -> Self {
        self.source = Some(source);
        self
    }

    pub(crate) fn stored(&self) -> &std::sync::Arc<crate::read_state::ReadState> {
        &self._read_state
    }
}

pub fn read_query(
    _isolation: std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    _read_state: std::sync::Arc<crate::read_state::ReadState>,
    _health: std::sync::Arc<crate::health::HealthEpisodes>,
) -> crate::read_query::ReadQuery {
    crate::read_query::ReadQuery {
        _isolation,
        _backend,
        _read_state,
        _health,
        authorize: None,
        recovery: None,
        #[cfg(test)]
        source: None,
    }
}

pub fn run_scoped_query(
    query: &crate::read_query::ReadQuery,
    launch: &wefton_contracts::usage_records::UsageLaunchContext,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
) -> Result<
    wefton_usage_rules::read_parse::NormalizedRead,
    wefton_foundation::core_error::WeftonError,
> {
    run_scoped_query_with_timeout(
        query,
        launch,
        binding,
        family,
        std::time::Duration::from_secs(query_timeout_seconds()),
    )
}

pub fn run_scoped_query_with_timeout(
    query: &crate::read_query::ReadQuery,
    launch: &wefton_contracts::usage_records::UsageLaunchContext,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    timeout: std::time::Duration,
) -> Result<
    wefton_usage_rules::read_parse::NormalizedRead,
    wefton_foundation::core_error::WeftonError,
> {
    run_scoped_query_for_turn(query, launch, binding, family, timeout, None).map(|(read, _)| read)
}

/// The launch of a usage command, saying whether it is to hold the sign-in.
fn with_sign_in_need(
    launch: &wefton_contracts::usage_records::UsageLaunchContext,
    beside_turns: bool,
) -> wefton_contracts::usage_records::UsageLaunchContext {
    let mut launch = launch.clone();
    if beside_turns {
        launch
            .access_requirements
            .push("login-beside-turns".to_string());
    }
    launch
}

fn run_scoped_query_for_turn(
    query: &crate::read_query::ReadQuery,
    launch: &wefton_contracts::usage_records::UsageLaunchContext,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    timeout: std::time::Duration,
    turn: Option<&wefton_contracts::usage_records::UsageTurn>,
) -> Result<
    (
        wefton_usage_rules::read_parse::NormalizedRead,
        Option<crate::read_state::Whole>,
    ),
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_foundation::core_error::ErrorCode;
    if binding.project_id.is_empty()
        || binding.runtime_or_route_id.is_empty()
        || binding.opaque_source_binding.is_empty()
        || family.runtime != binding.runtime_or_route_id
        || launch.effective_os_identity.is_empty()
        || launch.launch_context_ref.is_empty()
    {
        return Err(query_error(
            ErrorCode::InvalidInput,
            "Usage query binding is invalid",
            "usage_query_binding_invalid",
        ));
    }
    let (beside_turns, why) =
        wefton_usage_rules::read_parse::probe_beside_turns(&binding.runtime_or_route_id);
    let between_turns =
        wefton_usage_rules::read_parse::read_between_turns(&binding.runtime_or_route_id);
    if between_turns && !beside_turns && binding.current_turn.is_some() {
        return Err(query_error(
            ErrorCode::Unsupported,
            &format!(
                "The usage of {} is read between turns, not during one: {why} / {} 的用量只在回合之間讀取",
                family.label, family.label
            ),
            "usage_probe_between_turns_only",
        ));
    }
    let refusal = query.authorize.as_ref().and_then(|check| check(binding));
    if query.authorize.is_none() || refusal.is_some() {
        let message = if cfg!(target_os = "linux") && !beside_turns && !between_turns {
            format!(
                "The usage of {} comes from its turns: {why} / {} 的用量由回合回報",
                family.label, family.label
            )
        } else {
            "Usage source is unverified / 用量來源未驗證".to_string()
        };
        let mut error = query_error(
            ErrorCode::Unsupported,
            &message,
            "usage_scoped_launcher_unavailable",
        );
        if let Some(cause) = refusal {
            error.details.insert(
                "cause".into(),
                wefton_foundation::core_error::JsonValue::String(cause),
            );
        }
        return Err(error);
    }
    let mut launch = with_sign_in_need(launch, beside_turns);
    if between_turns && !beside_turns && binding.current_turn.is_none() {
        launch
            .access_requirements
            .push("login-between-turns".to_string());
    }
    let launch = &launch;
    let port = wefton_isolation::usage_source::BackendUsageSource {
        backend: query._backend.as_ref(),
    };
    let executable = binding
        .statuses
        .get("executable")
        .map(String::as_str)
        .filter(|path| !path.is_empty())
        .unwrap_or(&family.command);
    let command = wefton_isolation::usage_source::UsageSourceCommand {
        executable,
        args: &family.args,
        stdin: &family.stdin,
        until: family.until.as_deref(),
        runtime: &binding.runtime_or_route_id,
        digest: binding.statuses.get("digest").map(String::as_str),
        turn,
    };
    #[cfg(test)]
    let source: &dyn wefton_isolation::usage_source::UsageSourcePort =
        query.source.as_deref().unwrap_or(&port);
    #[cfg(not(test))]
    let source = &port;
    let output = wefton_isolation::usage_source::launch_usage_source_with_timeout(
        source,
        launch,
        &command,
        launch.credential_reference.as_deref(),
        timeout,
    )?;
    // A source asked between turns answers for the whole account, and its
    // failures have names; keep them with the failed read.
    if wefton_usage_rules::read_parse::read_between_turns(&binding.runtime_or_route_id) {
        let answer = wefton_usage_rules::answers::read_answer(family, &output).map_err(|code| {
            query_error(
                ErrorCode::IoError,
                "The source did not tell its usage / 來源未提供用量",
                &code,
            )
        })?;
        // An answer in which a needed field is missing or unreadable is a
        // failed reading with its cause, never fresh, and it never clears
        // an earlier failure: nothing stored is replaced.
        if let Some(first) = answer.unreadable.first() {
            return Err(query_error(
                ErrorCode::IoError,
                "The source did not tell its usage / 來源未提供用量",
                &format!("not_readable:{}", first.field),
            ));
        }
        let mut windows: Vec<String> = answer.rows.iter().map(|row| row.window.clone()).collect();
        windows.sort();
        windows.dedup();
        let mut read = wefton_usage_rules::read_parse::normalize_read(
            binding,
            &windows,
            &wefton_usage_rules::read_parse::ParseOutcome::Windows(answer.rows),
        );
        read.reason = None;
        read.stage = None;
        if answer.unlimited {
            // An unlimited entitlement is a complete answer of its own:
            // success with no windows, never unreadable.
            read.completeness = wefton_contracts::usage_records::ReadingCompleteness::Complete;
        }
        let whole = crate::read_state::Whole {
            unreadable: answer.unreadable,
            billing: answer.billing,
            used_cents: answer.used_cents,
            unlimited: answer.unlimited,
        };
        return Ok((read, Some(whole)));
    }
    let parsed = wefton_usage_rules::read_parse::parse_source_output(family, &output);
    let mut applicable: Vec<_> =
        wefton_usage_rules::default_pools::windows(&binding.runtime_or_route_id)
            .iter()
            .map(|name| name.to_string())
            .collect();
    if applicable.is_empty()
        && let wefton_usage_rules::read_parse::ParseOutcome::Windows(rows) = &parsed
    {
        applicable = rows.iter().map(|row| row.window.clone()).collect();
    }
    Ok((
        wefton_usage_rules::read_parse::normalize_read(binding, &applicable, &parsed),
        None,
    ))
}

#[cfg_attr(not(test), allow(dead_code))]
fn normalize_output(
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    output: &str,
) -> wefton_usage_rules::read_parse::NormalizedRead {
    let parsed = wefton_usage_rules::read_parse::parse_source_output(family, output);
    wefton_usage_rules::read_parse::normalize_read(binding, &[], &parsed)
}

/// Like [`collect_binding`], but a source that only its turns report gives
/// what they reported last.
pub(crate) fn collect_or_saved(
    query: &crate::read_query::ReadQuery,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    now: std::time::SystemTime,
) -> Result<
    wefton_contracts::usage_records::UsageReadSnapshot,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_feature_ports::usage_reading::UsageRead;
    match collect_binding(query, binding, family, now) {
        Err(error)
            if cfg!(target_os = "linux")
                && error.code == wefton_foundation::core_error::ErrorCode::Unsupported
                && !wefton_usage_rules::read_parse::probe_beside_turns(&family.runtime).0 =>
        {
            query._read_state.snapshot(binding)
        }
        read => read,
    }
}

pub fn collect_binding(
    query: &crate::read_query::ReadQuery,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    now: std::time::SystemTime,
) -> Result<
    wefton_contracts::usage_records::UsageReadSnapshot,
    wefton_foundation::core_error::WeftonError,
> {
    collect_binding_with_timeout(
        query,
        binding,
        family,
        std::time::Duration::from_secs(query_timeout_seconds()),
        now,
    )
}

pub fn collect_binding_with_timeout(
    query: &crate::read_query::ReadQuery,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    timeout: std::time::Duration,
    now: std::time::SystemTime,
) -> Result<
    wefton_contracts::usage_records::UsageReadSnapshot,
    wefton_foundation::core_error::WeftonError,
> {
    collect_binding_for_turn(query, binding, family, timeout, now, None)
}

/// Record a failed attempt with time and cause, unless it is no reader
/// failure at all: a probe that was never asked because another probe
/// already runs goes away without a record, never as a vendor failure;
/// a caller asking mid-turn, or a bad binding, records nothing either.
fn record_failed_attempt(
    query: &crate::read_query::ReadQuery,
    binding: &wefton_contracts::usage_records::UsageBinding,
    error: &wefton_foundation::core_error::WeftonError,
    now: std::time::SystemTime,
    ticket: Option<u64>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::usage_records::ReadingCompleteness;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_usage_rules::read_parse::{NormalizedRead, ReadFailureReason};
    let cause = match error
        .details
        .get("cause")
        .or_else(|| error.details.get("reason"))
    {
        Some(JsonValue::String(code)) => Some(code.as_str()),
        _ => None,
    };
    if cause.is_some_and(wefton_isolation::usage_source::is_probe_contention_reason) {
        return Ok(());
    }
    // A reader asked between turns that gives no answer (missing,
    // unverified, not signed in, launcher down) is a recorded failure
    // with its cause.
    let asked_between_turns = error.code == ErrorCode::Unsupported
        && wefton_usage_rules::read_parse::read_between_turns(&binding.runtime_or_route_id)
        && !matches!(
            error.details.get("reason"),
            Some(JsonValue::String(reason)) if reason == "usage_probe_between_turns_only"
        );
    if (error.code != ErrorCode::Unsupported && error.code != ErrorCode::InvalidInput)
        || asked_between_turns
    {
        let failure_reason = if matches!(
            error.details.get("reason"),
            Some(JsonValue::String(r)) if r == "usage_source_timed_out"
        ) {
            ReadFailureReason::Timeout
        } else {
            ReadFailureReason::ReadFailure
        };
        let failed = NormalizedRead {
            windows: Vec::new(),
            completeness: ReadingCompleteness::Unknown,
            missing: Vec::new(),
            reason: Some(failure_reason),
            stage: None,
        };
        let kept = crate::read_state::record_query_failure(
            &query._read_state,
            binding,
            &failed,
            now,
            cause,
            ticket,
        );
        // A question asked before the stored answer says nothing now.
        if !matches!(kept, Ok(false)) {
            match ticket {
                Some(number) => {
                    let _ = crate::health::record_attempt_with_ticket(
                        &query._health,
                        binding,
                        &failed,
                        now,
                        number,
                    );
                }
                None => {
                    let _ = crate::health::record_attempt(&query._health, binding, &failed, now);
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn collect_binding_for_turn(
    query: &crate::read_query::ReadQuery,
    binding: &wefton_contracts::usage_records::UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    timeout: std::time::Duration,
    now: std::time::SystemTime,
    turn: Option<&wefton_contracts::usage_records::UsageTurn>,
) -> Result<
    wefton_contracts::usage_records::UsageReadSnapshot,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_foundation::core_error::ErrorCode;

    if binding.project_id.is_empty()
        || binding.runtime_or_route_id.is_empty()
        || binding.opaque_source_binding.is_empty()
        || family.runtime != binding.runtime_or_route_id
    {
        return Err(query_error(
            ErrorCode::InvalidInput,
            "Usage query binding is invalid",
            "usage_query_binding_invalid",
        ));
    }
    // A whole question takes its ticket when it is about to be asked: one
    // versioned write raises the account's asked number by one. The ticket
    // travels with the question to where its answer is stored. It is taken
    // before the launch context, so a failure there is recorded too.
    let ticket = if wefton_usage_rules::read_parse::read_between_turns(&binding.runtime_or_route_id)
    {
        Some(crate::read_state::take_asked_ticket(
            &query._read_state,
            binding,
        )?)
    } else {
        None
    };
    let launch = match query._isolation.launch_context(&binding.project_id) {
        Ok(launch) => launch,
        Err(error) => {
            let error = if error.code == ErrorCode::Unsupported
                && error.message == "launch_context not available in this build"
            {
                query_error(
                    error.code,
                    "Scoped usage launcher is unavailable",
                    "usage_scoped_launcher_unavailable",
                )
            } else {
                error
            };
            // Every failed attempt is recorded with time and cause, also
            // one that fails before the program is started.
            record_failed_attempt(query, binding, &error, now, ticket)?;
            return Err(error);
        }
    };

    let read = match run_scoped_query_for_turn(query, &launch, binding, family, timeout, turn) {
        Ok(read) => read,
        Err(error) => {
            record_failed_attempt(query, binding, &error, now, ticket)?;
            return Err(error);
        }
    };
    let (read, whole) = read;
    let snapshot = match &whole {
        Some(whole) => {
            // A whole answer only comes from a whole question, which took a
            // ticket above.
            let number = ticket.expect("whole answer without a whole question ticket");
            let (stored, taken) = crate::read_state::record_whole(
                &query._read_state,
                binding,
                &read,
                now,
                whole,
                number,
            )?;
            if !taken {
                return Ok(stored);
            }
            stored
        }
        None => {
            let (stored, taken) = crate::read_state::store_read(
                &query._read_state,
                binding,
                &read,
                now,
                false,
                None,
                None,
                None,
            )?;
            if !taken {
                return Ok(stored);
            }
            stored
        }
    };
    match ticket {
        Some(number) => {
            crate::health::record_attempt_with_ticket(&query._health, binding, &read, now, number)?;
        }
        None => {
            crate::health::record_attempt(&query._health, binding, &read, now)?;
        }
    }
    if read.reason.is_none()
        && read.missing.is_empty()
        && let Some(recovery) = &query.recovery
    {
        if whole.as_ref().is_some_and(|answer| answer.unlimited)
            && binding.runtime_or_route_id == "github.copilot"
        {
            // Copilot's unlimited entitlement is a complete account-wide
            // answer even though it carries no windows or model scopes.
            (recovery.clear)(
                &wefton_contracts::model_ids::SeatPool::new("github.copilot", None, None, None),
                now,
            )?;
        } else {
            recovery.clear_positive(binding, &read, &snapshot, &query._read_state, now)?;
        }
    }
    Ok(snapshot)
}

impl HoldRecovery {
    fn clear_positive(
        &self,
        binding: &wefton_contracts::usage_records::UsageBinding,
        read: &wefton_usage_rules::read_parse::NormalizedRead,
        snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
        state: &crate::read_state::ReadState,
        now: std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use std::collections::BTreeSet;
        use wefton_contracts::model_ids::{SeatPool, scope_models};
        use wefton_foundation::core_error::JsonValue;
        use wefton_usage_rules::{default_pools, pacing_settings};
        let JsonValue::Object(limits) = self
            .projects
            .effective_project_limits(&binding.project_id)?
        else {
            return Ok(());
        };
        let settings = pacing_settings::resolve_usage_settings(limits.get("usage"))?;
        let runtime = &binding.runtime_or_route_id;
        let reserve = f64::from(pacing_settings::reserve_percent_for(
            &settings.pacing,
            runtime,
        ));
        let catalog = state.pool_catalog();
        let scopes: BTreeSet<_> = read
            .windows
            .iter()
            .flat_map(|row| {
                let scope = row.quota.model_scope.as_deref();
                scope_models(scope)
                    .map(Some)
                    .chain(scope.is_none().then_some(None))
            })
            .collect();
        for scope in scopes {
            let pool = SeatPool::new(runtime, None, scope, None);
            // Room on one allowance can only release that allowance.
            // Admission still checks all holds covering the seat.
            let same_limit = |other: Option<&str>| {
                scope.is_some() == other.is_some() && pool.matches_quota_scope(&catalog, other)
            };
            let positive = read
                .windows
                .iter()
                .filter(|w| same_limit(w.quota.model_scope.as_deref()))
                .all(|w| fresh_positive(w, now) && release_room(w, now));
            let held = snapshot
                .last_good_readings
                .iter()
                .filter(|row| same_limit(row.quota.model_scope.as_deref()))
                .any(|row| {
                    default_pools::window_hold(
                        &row.quota,
                        row.used_percent,
                        row.remaining_percent,
                        row.reset_at_utc,
                        reserve,
                        // Pacing is evaluated separately at admission.
                        false,
                        now,
                    )
                    .is_some()
                });
            if positive && !held {
                (self.clear)(&pool, now)?;
            }
        }
        Ok(())
    }
}

fn fresh_positive(
    window: &wefton_usage_rules::read_parse::NormalizedWindow,
    now: std::time::SystemTime,
) -> bool {
    window.basis == wefton_contracts::usage_records::MeasurementBasis::Measured
        && window
            .remaining_percent
            .is_some_and(|remaining| remaining.is_finite() && remaining > 0.0)
        && window.reset_at_utc.is_none_or(|reset| reset > now)
}

/// Early release of a quota hold needs real room on a window whose
/// reset is still ahead: a little room is not a reset.
fn release_room(
    window: &wefton_usage_rules::read_parse::NormalizedWindow,
    now: std::time::SystemTime,
) -> bool {
    match window.reset_at_utc {
        Some(reset) if reset > now => window.remaining_percent.is_some_and(|remaining| {
            remaining.is_finite()
                && remaining >= wefton_usage_rules::default_pools::QUOTA_RELEASE_ROOM_PERCENT
        }),
        _ => true,
    }
}

fn query_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::UNIX_EPOCH;
    use wefton_contracts::usage_records::{ReadingCompleteness, UsageBinding};
    use wefton_usage_rules::read_parse::{ReadFailureReason, select_family, source_families};

    #[test]
    fn only_a_runtime_safe_beside_turns_asks_for_its_sign_in() {
        let launch = wefton_contracts::usage_records::UsageLaunchContext {
            effective_os_identity: "user".into(),
            launch_context_ref: "context".into(),
            credential_reference: None,
            access_requirements: vec!["isolated-usage-query".into()],
        };
        let asks = |runtime: &str| {
            let (beside, _) = wefton_usage_rules::read_parse::probe_beside_turns(runtime);
            with_sign_in_need(&launch, beside)
                .access_requirements
                .iter()
                .any(|need| need == "login-beside-turns")
        };
        assert!(asks("openai.codex"));
        for runtime in ["meta.muse", "xai.grok", "google.agy", "github.copilot"] {
            assert!(!asks(runtime), "{runtime}");
        }
    }

    #[test]
    fn normalized_output_retains_binding_and_unknown_applicability() {
        let binding = UsageBinding {
            project_id: "p".into(),
            runtime_or_route_id: "meta.muse".into(),
            opaque_source_binding: "opaque".into(),
            pool_model_associations: vec![],
            selected_at: UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        };
        let family = select_family(&source_families().unwrap(), "meta.muse").unwrap();
        let read = normalize_output(
            &binding,
            &family,
            r#"{"allowance":{"window":{"usedPercent":100,"resetsAtMs":1793000000000}}}"#,
        );
        assert_eq!(read.windows.len(), 1);
        assert_eq!(read.windows[0].quota.opaque_source_id, "opaque");
        assert_eq!(read.windows[0].quota.project_id, "p");
        assert_eq!(read.windows[0].remaining_percent, Some(0.0));
        assert_eq!(read.completeness, ReadingCompleteness::Unknown);
        assert!(read.missing.is_empty());
        let empty = normalize_output(&binding, &family, "");
        assert_eq!(empty.reason, Some(ReadFailureReason::NoData));
        assert!(empty.windows.is_empty());
        assert!(!fresh_positive(&read.windows[0], UNIX_EPOCH));
        let mut positive = read.clone();
        positive.windows[0].remaining_percent = Some(1.0);
        positive.windows[0].basis = wefton_contracts::usage_records::MeasurementBasis::Measured;
        assert!(fresh_positive(&positive.windows[0], UNIX_EPOCH));
        positive.windows[0].basis = wefton_contracts::usage_records::MeasurementBasis::Estimated;
        assert!(!fresh_positive(&positive.windows[0], UNIX_EPOCH));
    }
}

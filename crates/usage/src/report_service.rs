use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::WeftonError;
use wefton_usage_rules::aggregate::{TaskAllocation, task_allocation};
use wefton_usage_rules::report::{
    AccountingReceipt, ObservationCompleteness, ReportQuery, select_receipt,
};

mod selection;
pub(crate) use selection::token_snapshot;
#[derive(Clone)]
pub struct ReportService {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _receipts: std::sync::Arc<crate::accounting::ReceiptStore>,
    _budget: std::sync::Arc<crate::budget::BudgetLedger>,
    _query: std::sync::Arc<crate::read_query::ReadQuery>,
}

impl ReportService {
    pub(crate) fn budget(&self) -> &crate::budget::BudgetLedger {
        &self._budget
    }
    pub fn query(&self) -> &crate::read_query::ReadQuery {
        &self._query
    }
}

pub mod command_owner;

#[cfg(test)]
mod int_f_usage_27_projection_tests;

pub fn report_service(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _receipts: std::sync::Arc<crate::accounting::ReceiptStore>,
    _budget: std::sync::Arc<crate::budget::BudgetLedger>,
    _query: std::sync::Arc<crate::read_query::ReadQuery>,
) -> crate::report_service::ReportService {
    crate::report_service::ReportService {
        _state,
        _agents,
        _messages,
        _plugins,
        _receipts,
        _budget,
        _query,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRequest {
    pub runtime: Option<String>,
    pub lang: wefton_contracts::usage_check_records::Language,
    pub sandbox: Option<std::path::PathBuf>,
    pub project: Option<String>,
    pub actor: String,
}

pub fn query_usage(
    service: &crate::report_service::ReportService,
    request: &crate::report_service::UsageRequest,
    now: std::time::SystemTime,
) -> Result<
    Vec<wefton_contracts::usage_records::UsageReadSnapshot>,
    wefton_foundation::core_error::WeftonError,
> {
    use std::collections::BTreeMap;
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    // Every refusal names what to do next, in both
    // languages; the reason codes stay stable for machine readers.
    let unavailable = |reason: &str, message: &str| WeftonError {
        code: ErrorCode::Unsupported,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    };
    let Some(project) = request.project.as_deref() else {
        return Err(unavailable(
            "usage_project_context_unavailable",
            "Usage query context is unavailable: name a project: wefton usage --project <id> / 用量查詢沒有可用的上下文：請指定專案：wefton usage --project <id>",
        ));
    };
    if request.sandbox.is_some() {
        return Err(unavailable(
            "usage_sandbox_context_unavailable",
            "Usage query context is unavailable: sandbox queries are not supported / 用量查詢沒有可用的上下文：不支援沙盒查詢",
        ));
    }
    crate::status_tokens::authorize_usage(service._agents.as_ref(), project, &request.actor)?;
    // The registry used to refuse unknown projects while listing seats;
    // usage without seats refuses them itself, with the same error.
    if service._state.store().get("projects", project)?.is_none() {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "project not found".into(),
            details: BTreeMap::from([("id".into(), JsonValue::String(project.to_owned()))]),
        });
    }
    let manifests = service._plugins.manifest_inventory()?;
    let families = wefton_usage_rules::read_parse::source_families()?;
    let requested = request.runtime.as_deref().filter(|id| *id != "all");
    // Usage belongs to the sign-in of a runtime on this computer, one
    // per runtime: every set-up runtime answers, whether no seat, one
    // or ten seats use it. Seats play no part in the choice. A set-up
    // runtime that is not ready answers too, with the reason it is
    // not ready; only rows that were never set up (discovered) or
    // were removed stay out.
    let mut setup: Vec<String> = manifests
        .iter()
        .filter(|entry| {
            !matches!(entry.state, PluginState::Discovered | PluginState::Removed)
                && (entry.id == PI_RUNTIME
                    || wefton_usage_rules::read_parse::select_family(&families, &entry.id)
                        .is_some())
        })
        .map(|entry| entry.id.clone())
        .collect();
    setup.sort();
    setup.dedup();
    if let Some(id) = requested
        && !setup.contains(&id.to_owned())
    {
        // The command layer turns this into the true cause and the
        // next command; the set-up runtimes tell "nothing set up" from
        // "that runtime is not set up".
        let mut error = unavailable(
            "usage_runtime_not_setup",
            &format!(
                "Usage query context is unavailable: runtime {id} is not set up / 用量查詢沒有可用的上下文：執行環境 {id} 尚未設定"
            ),
        );
        error
            .details
            .insert("runtime".into(), JsonValue::String(id.to_owned()));
        error.details.insert(
            "setup".into(),
            JsonValue::Array(setup.into_iter().map(JsonValue::String).collect()),
        );
        return Err(error);
    }
    let runtimes: Vec<String> = match requested {
        Some(id) => vec![id.to_owned()],
        None => setup,
    };
    if runtimes.is_empty() {
        return Err(unavailable(
            "usage_no_runtime_setup",
            "Usage query context is unavailable: no runtime is set up / 用量查詢沒有可用的上下文：尚未設定任何執行環境",
        ));
    }
    let mut snapshots = Vec::with_capacity(runtimes.len().min(MAX_USAGE_RUNTIMES_PER_QUERY));
    for runtime in runtimes.into_iter().take(MAX_USAGE_RUNTIMES_PER_QUERY) {
        let manifest = manifests
            .iter()
            .find(|entry| entry.id == runtime && entry.state == PluginState::Ready)
            .or_else(|| manifests.iter().find(|entry| entry.id == runtime))
            .expect("a selected runtime has its manifest");
        let binding = signin_binding(project, &runtime, manifest, now);
        if manifest.state != PluginState::Ready {
            snapshots.push(not_ready_snapshot(&binding, manifest.state.clone(), now));
            continue;
        }
        if runtime == PI_RUNTIME {
            // pi has no sign-in and no usage source: its answer is the
            // limits of the person's API routes, read from the route
            // state, never launched.
            snapshots.push(pi_snapshot(&service._state, &binding, now)?);
            continue;
        }
        let family = wefton_usage_rules::read_parse::select_family(&families, &runtime)
            .expect("a selected runtime has its source family");
        let readable = runtime_readable(service._agents.as_ref(), &runtime)?;
        let snapshot = if readable {
            if wefton_usage_rules::read_parse::read_between_turns(&runtime) {
                // A fresh read when due, bounded; inside its retry pause the
                // stored answer stands and nothing waits for the reader.
                if requested.is_some()
                    || crate::pacing_compose::read_due(&service._state, &binding, now)
                {
                    crate::read_now::read_now(
                        &service._query,
                        &binding,
                        &family,
                        std::time::Duration::from_secs(crate::read_query::query_timeout_seconds()),
                        now,
                    )
                    .snapshot()
                    .clone()
                } else {
                    stored_only(&service._state, &binding, now)
                }
            } else {
                match crate::read_query::collect_or_saved(&service._query, &binding, &family, now) {
                    Ok(snapshot) => snapshot,
                    Err(error) => stored_or_failed(&service._state, &binding, &error, now),
                }
            }
        } else {
            stored_or_failed(
                &service._state,
                &binding,
                &unavailable(
                    "usage_capability_unconfirmed",
                    &format!(
                        "Usage query context is unavailable: runtime {runtime} cannot report usage / 用量查詢沒有可用的上下文：執行環境 {runtime} 無法回報用量"
                    ),
                ),
                now,
            )
        };
        snapshots.push(snapshot);
    }
    Ok(snapshots)
}

/// At most this many runtimes answer one usage query; the inventory is
/// small (one row per set-up runtime), this only bounds a corrupt one.
const MAX_USAGE_RUNTIMES_PER_QUERY: usize = 64;

/// A saved reading older than this is re-read before a dispatch choice,
/// when the vendor can be read without a model turn: the dispatcher
/// decides from the same live numbers `usage` shows, never from a
/// day-old saving (live 12-28: a 15-hour-old reading chose the emptier
/// pool while `usage` knew both resets).
pub const ROUTING_REFRESH_STALE_SECS: u64 = 1800;

/// What a dispatch-time re-read of one runtime did: landed, or why not
/// (a cause code; the dispatch boundary renders it bilingual).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingRefresh {
    pub refreshed: bool,
    pub note: Option<String>,
}

/// Whether a runtime's saved readings need a re-read before dispatch:
/// any quota window whose newest reading is older than
/// [`ROUTING_REFRESH_STALE_SECS`]. Each window's own age counts, so a
/// vendor with a fresh day window and a stale week window still
/// refreshes. Empty means nothing saved (not stale here; the caller
/// keeps the saved state, age named at the boundary).
pub(crate) fn runtime_readings_stale(
    saved: &[wefton_contracts::usage_records::QuotaReading],
    now: std::time::SystemTime,
) -> bool {
    if saved.is_empty() {
        return false;
    }
    let mut newest_by_window: std::collections::BTreeMap<
        (String, String, String, Option<String>),
        std::time::SystemTime,
    > = std::collections::BTreeMap::new();
    for row in saved {
        let key = (
            row.quota.opaque_source_id.clone(),
            row.quota.pool.clone(),
            row.quota.window.clone(),
            row.quota.model_scope.clone(),
        );
        newest_by_window
            .entry(key)
            .and_modify(|old| *old = (*old).max(row.observed_at_utc))
            .or_insert(row.observed_at_utc);
    }
    newest_by_window.values().any(|observed| {
        now.duration_since(*observed)
            .is_ok_and(|age| age.as_secs() > ROUTING_REFRESH_STALE_SECS)
    })
}

/// Re-read every set-up runtime with any quota window whose newest
/// saved reading is older than [`ROUTING_REFRESH_STALE_SECS`] and that
/// can be read without a model turn, so the dispatch choice below reads
/// the same live state
/// `usage` shows. One source: the fresh reads land in the saved state
/// that routing reads next. Never fails the caller: every failure is
/// a per-runtime note, and the choice falls back to the saved reading
/// with its age named.
pub fn refresh_stale_for_routing(
    service: &ReportService,
    project: &str,
    now: std::time::SystemTime,
) -> std::collections::BTreeMap<String, RoutingRefresh> {
    use std::collections::BTreeMap;
    use wefton_contracts::proto_vocab::PluginState;
    let mut outcomes = BTreeMap::new();
    let failed = |cause: &str| RoutingRefresh {
        refreshed: false,
        note: Some(cause.to_owned()),
    };
    let Ok(manifests) = service._plugins.manifest_inventory() else {
        return outcomes;
    };
    let Ok(families) = wefton_usage_rules::read_parse::source_families() else {
        return outcomes;
    };
    let mut setup: Vec<String> = manifests
        .iter()
        .filter(|entry| {
            !matches!(entry.state, PluginState::Discovered | PluginState::Removed)
                && entry.id != PI_RUNTIME
                && wefton_usage_rules::read_parse::select_family(&families, &entry.id).is_some()
        })
        .map(|entry| entry.id.clone())
        .collect();
    setup.sort();
    setup.dedup();
    for runtime in setup.into_iter().take(MAX_USAGE_RUNTIMES_PER_QUERY) {
        // Only a vendor readable without a model turn is re-read here;
        // the rest keep their saved reading, age named at the boundary.
        if !wefton_usage_rules::read_parse::probe_beside_turns(&runtime).0 {
            continue;
        }
        let manifest = manifests
            .iter()
            .find(|entry| entry.id == runtime && entry.state == PluginState::Ready)
            .or_else(|| manifests.iter().find(|entry| entry.id == runtime));
        let Some(manifest) = manifest else {
            continue;
        };
        if manifest.state != PluginState::Ready {
            continue;
        }
        let saved =
            crate::read_state::saved_runtime_readings(service._state.as_ref(), project, &runtime)
                .unwrap_or_default();
        if !runtime_readings_stale(&saved, now) {
            continue;
        }
        if !runtime_readable(service._agents.as_ref(), &runtime).unwrap_or(false) {
            outcomes.insert(runtime, failed("usage_capability_unconfirmed"));
            continue;
        }
        let family = wefton_usage_rules::read_parse::select_family(&families, &runtime);
        let Some(family) = family else {
            continue;
        };
        let binding = signin_binding(project, &runtime, manifest, now);
        match crate::read_query::collect_or_saved(&service._query, &binding, &family, now) {
            Ok(_) => {
                outcomes.insert(
                    runtime,
                    RoutingRefresh {
                        refreshed: true,
                        note: None,
                    },
                );
            }
            Err(error) => {
                let cause = error
                    .details
                    .get("cause")
                    .or_else(|| error.details.get("reason"))
                    .and_then(|code| match code {
                        wefton_foundation::core_error::JsonValue::String(code) => {
                            Some(code.clone())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| "usage_read_failed".to_owned());
                outcomes.insert(runtime, failed(&cause));
            }
        }
    }
    outcomes
}

/// The API route runtime: no sign-in, no usage source.
const PI_RUNTIME: &str = "pi.pi";

/// At most this many API routes one pi answer names; the route list is
/// small, this only bounds a corrupt one.
const MAX_PI_ROUTES_PER_ANSWER: usize = 64;

/// pi's answer: one day window per API route of the person, with what
/// today used of the route's day limit, resetting at local midnight.
/// No routes: an empty answer carrying the cause for the rendering.
fn pi_snapshot(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    binding: &wefton_contracts::usage_records::UsageBinding,
    now: std::time::SystemTime,
) -> Result<
    wefton_contracts::usage_records::UsageReadSnapshot,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus,
        ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBindingHealth,
        UsageReadSnapshot, UsageSourceEvidence,
    };
    let store = state.store();
    let routes = crate::api_route::all(store)?;
    let now_secs = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    let reset_at_utc = std::time::UNIX_EPOCH
        + std::time::Duration::from_secs(wefton_foundation::local_time::next_local_day(now_secs));
    let mut readings = Vec::new();
    for route in routes.iter().take(MAX_PI_ROUTES_PER_ANSWER) {
        let day = crate::api_route::day_use(store, &route.name, now_secs)?;
        let (used_percent, remaining_percent) = match route.day.tokens() {
            Some(limit) if limit > 0 => {
                let used = day.used as f64 * 100.0 / limit as f64;
                (Some(used), Some((100.0 - used).max(0.0)))
            }
            _ => (None, None),
        };
        readings.push(QuotaReading {
            quota: QuotaIdentity {
                project_id: binding.project_id.clone(),
                runtime_or_route_id: PI_RUNTIME.to_owned(),
                opaque_source_id: binding.opaque_source_binding.clone(),
                pool: route.name.clone(),
                window: "day".to_owned(),
                model_scope: None,
            },
            record_id: String::new(),
            sequence: 0,
            observed_at_utc: now,
            used_percent,
            remaining_percent,
            reset_at_utc: Some(reset_at_utc),
            reset_semantics: ResetSemantics::FixedReset,
            quota_episode_id: String::new(),
            source_evidence: UsageSourceEvidence {
                source_id: PI_RUNTIME.to_owned(),
                source_version: None,
                runtime_version: None,
                probed_at: Some(now),
                evidence_refs: Vec::new(),
            },
            basis: Some(if day.estimated > 0 {
                MeasurementBasis::Estimated
            } else {
                MeasurementBasis::Measured
            }),
            completeness: ReadingCompleteness::Complete,
            validity: ReadingValidity::Valid,
            reason: None,
            history_incomplete: false,
        });
    }
    let (status, reason) = if readings.is_empty() {
        (
            ReadAttemptStatus::Failed,
            Some("api_route_not_configured".to_owned()),
        )
    } else {
        (ReadAttemptStatus::Success, None)
    };
    let succeeded = status == ReadAttemptStatus::Success;
    Ok(UsageReadSnapshot {
        binding: binding.clone(),
        readings,
        last_good_readings: Vec::new(),
        attempts: Vec::new(),
        health: UsageBindingHealth {
            project_id: binding.project_id.clone(),
            opaque_source_binding: binding.opaque_source_binding.clone(),
            latest_attempt: ReadAttempt {
                attempt_id: String::new(),
                observed_at_utc: now,
                status,
                reason,
            },
            last_success_at: succeeded.then_some(now),
            failure_episode_id: None,
        },
        history: Vec::new(),
        unknown_blocking_windows: Vec::new(),
        applicability_known: true,
        effective_check_minutes: 30,
        observed_at_utc: now,
    })
}

/// The sign-in binding of one runtime: a person has one sign-in per
/// runtime on this computer, so one binding per runtime, shared by all
/// its seats. The opaque id carries the runtime because stored
/// readings are keyed by project and opaque id, never by runtime.
pub fn signin_binding(
    project: &str,
    runtime: &str,
    manifest: &wefton_feature_ports::plugins::ManifestEntry,
    now: std::time::SystemTime,
) -> wefton_contracts::usage_records::UsageBinding {
    let mut statuses = std::collections::BTreeMap::new();
    statuses.insert(
        "plugin".to_string(),
        plugin_state_label(manifest.state.clone()),
    );
    if let Some(exe) = manifest.path.as_deref()
        && {
            let path = std::path::Path::new(exe);
            path.is_absolute() && path.is_file()
        }
    {
        statuses.insert("executable".to_string(), exe.to_string());
        if !manifest.digest.is_empty() {
            statuses.insert("digest".to_string(), manifest.digest.clone());
        }
    }
    wefton_contracts::usage_records::UsageBinding {
        project_id: project.to_owned(),
        runtime_or_route_id: runtime.to_owned(),
        opaque_source_binding: wefton_contracts::usage_records::signin_source_binding(runtime),
        pool_model_associations: crate::model_pools::associations_for_runtime(runtime),
        selected_at: now,
        assigned_at: None,
        statuses,
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    }
}

/// The inventory state as a binding status label, the same words
/// the registry uses.
fn plugin_state_label(state: wefton_contracts::proto_vocab::PluginState) -> String {
    use wefton_contracts::proto_vocab::PluginState;
    match state {
        PluginState::Ready => "READY",
        PluginState::Removed => "REMOVED",
        PluginState::Disabled => "DISABLED",
        _ => "UNVERIFIED",
    }
    .to_string()
}

/// The answer of a set-up runtime that is not ready: no readings,
/// and the failed attempt names why it is not ready.
fn not_ready_snapshot(
    binding: &wefton_contracts::usage_records::UsageBinding,
    state: wefton_contracts::proto_vocab::PluginState,
    now: std::time::SystemTime,
) -> wefton_contracts::usage_records::UsageReadSnapshot {
    use wefton_contracts::proto_vocab::PluginState;
    let why = match state {
        PluginState::Installed => "installed",
        PluginState::Unconfigured => "unconfigured",
        PluginState::AuthRequired => "auth_required",
        PluginState::Probed => "probed",
        PluginState::Draining => "draining",
        PluginState::Disabled => "disabled",
        PluginState::Incompatible => "incompatible",
        PluginState::Quarantined => "quarantined",
        PluginState::TrustReview => "trust_review",
        PluginState::Updating => "updating",
        PluginState::Failed => "failed",
        PluginState::UnsupportedOs => "unsupported_os",
        PluginState::Ready => "ready",
        PluginState::Discovered => "discovered",
        PluginState::Removed => "removed",
    };
    let mut snapshot = crate::read_state::empty_snapshot(binding, now);
    snapshot.health.latest_attempt.reason = Some(format!("usage_runtime_not_ready_{why}"));
    snapshot
}

fn runtime_readable(
    agents: &dyn wefton_feature_ports::agents::AgentService,
    runtime: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::proto_vocab::CapabilityLevel;
    let capabilities = agents.capabilities(runtime)?;
    let mut modes = capabilities
        .iter()
        .filter(|item| item.runtime_id == runtime)
        .flat_map(|item| &item.modes)
        .peekable();
    Ok(modes.peek().is_some()
        && modes.all(|mode| {
            matches!(
                mode.capabilities.get("usage-reading"),
                Some(CapabilityLevel::Native | CapabilityLevel::Emulated)
            )
        }))
}

/// A runtime whose read just failed still answers: the stored
/// reading when one was ever stored (its age says how old it is),
/// otherwise an empty snapshot carrying the cause for the
/// one-sentence rendering. With a stored reading the failed attempt
/// just now still lands on the snapshot, so the answer shows both
/// the old value with its age and that this read failed and why.
/// The stored snapshot without asking the reader: for a read inside its
/// retry pause, where nothing may wait for the reader.
fn stored_only(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    binding: &wefton_contracts::usage_records::UsageBinding,
    now: std::time::SystemTime,
) -> wefton_contracts::usage_records::UsageReadSnapshot {
    use wefton_feature_ports::usage_reading::UsageRead;
    crate::read_state::read_state(state.clone())
        .snapshot(binding)
        .unwrap_or_else(|_| crate::read_state::empty_snapshot(binding, now))
}

fn stored_or_failed(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    binding: &wefton_contracts::usage_records::UsageBinding,
    error: &wefton_foundation::core_error::WeftonError,
    now: std::time::SystemTime,
) -> wefton_contracts::usage_records::UsageReadSnapshot {
    use wefton_contracts::usage_records::ReadAttemptStatus;
    use wefton_feature_ports::usage_reading::UsageRead;
    use wefton_foundation::core_error::JsonValue;
    let reads = crate::read_state::read_state(state.clone());
    let mut snapshot = reads
        .snapshot(binding)
        .unwrap_or_else(|_| crate::read_state::empty_snapshot(binding, now));
    if !snapshot.readings.is_empty() || snapshot.health.last_success_at.is_some() {
        snapshot.health.latest_attempt.status = ReadAttemptStatus::Failed;
        snapshot.health.latest_attempt.reason = Some(match error.details.get("reason") {
            Some(JsonValue::String(code)) => code.clone(),
            _ => "usage_read_failed".to_string(),
        });
        snapshot.health.latest_attempt.observed_at_utc = now;
        snapshot.observed_at_utc = now;
        return snapshot;
    }
    if !matches!(
        snapshot.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    ) {
        snapshot.health.latest_attempt.status = ReadAttemptStatus::Failed;
    }
    if snapshot.health.latest_attempt.reason.is_none() {
        snapshot.health.latest_attempt.reason = match error.details.get("reason") {
            Some(JsonValue::String(code)) => Some(code.clone()),
            _ => Some("usage_read_failed".to_string()),
        };
    }
    snapshot.health.latest_attempt.observed_at_utc = now;
    snapshot.observed_at_utc = now;
    snapshot
}

pub fn usage_exit_code(
    result: Result<
        &[wefton_contracts::usage_records::UsageReadSnapshot],
        &wefton_foundation::core_error::WeftonError,
    >,
) -> Result<i32, wefton_foundation::core_error::WeftonError> {
    let snapshots = match result {
        Ok(snapshots) => snapshots,
        Err(error) => return Err(error.clone()),
    };
    if snapshots.is_empty() {
        return Ok(0);
    }
    use wefton_contracts::usage_records::ReadAttemptStatus;
    // A runtime that shows its last stored reading beside the failure
    // just now still answers: only a runtime with nothing to show
    // fails the command.
    let has_failed = snapshots.iter().any(|snapshot| {
        matches!(
            snapshot.health.latest_attempt.status,
            ReadAttemptStatus::Failed
        ) && snapshot.readings.is_empty()
    });
    let has_fresh = snapshots.iter().any(|snapshot| {
        matches!(
            snapshot.health.latest_attempt.status,
            ReadAttemptStatus::Success | ReadAttemptStatus::Partial
        ) && !snapshot.readings.is_empty()
    });
    if has_failed && !has_fresh {
        Ok(1)
    } else {
        Ok(0)
    }
}

pub fn usage_check(
    service: &crate::report_service::ReportService,
    request: &wefton_contracts::usage_check_records::CheckRequest,
    _now: std::time::SystemTime,
) -> Result<
    wefton_contracts::usage_check_records::UsageCheckResult,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let invalid = if request.actor.starts_with("agent:") && request.project.is_none() {
        Some("usage by an agent needs --project <id>")
    } else if request.if_stale && request.project.is_none() {
        Some("--if-stale requires a project")
    } else if request.step.is_some_and(|step| !(1..=50).contains(&step)) {
        Some("--step must be a whole number from 1 to 50")
    } else {
        None
    };
    if let Some(message) = invalid {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: message.into(),
            details: Default::default(),
        });
    }
    if let Some(project_id) = &request.project {
        crate::status_tokens::authorize_usage(
            service._agents.as_ref(),
            project_id,
            &request.actor,
        )?;
        let runtime = request
            .runtime
            .as_deref()
            .filter(|runtime| *runtime != "all");
        let _snapshots = crate::status_tokens::read_project_snapshots(
            &service._state,
            service._agents.as_ref(),
            project_id,
            runtime,
        )?;
    }
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "Usage check is unavailable".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String("usage_check_unavailable".into()),
        )]),
    })
}

pub fn deliver_alerts(
    _service: &crate::report_service::ReportService,
    _project_id: &str,
    alerts: &[wefton_contracts::usage_check_records::UsageAlert],
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if alerts.is_empty() {
        return Ok(false);
    }
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "Usage alert delivery is unavailable".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "usage_alert_atomic_delivery_unavailable".into(),
            ),
        )]),
    })
}

fn report_refuse(reason: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: reason.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}

/// Per-field token reason for one report row, named exactly as the status path
/// (N08-USAGE-STATUS, option A) names it: runtimes with a quota reading did
/// not report tokens, while runtimes without any reading captured nothing.
fn report_token_reason(has_reading: bool) -> &'static str {
    if has_reading {
        "runtime_did_not_report_tokens"
    } else {
        "wefton_does_not_capture_tokens_yet"
    }
}

fn report_field_string(
    row: &wefton_state_ports::store::StoredRecord,
    name: &str,
) -> Option<String> {
    match row.fields.get(name) {
        Some(wefton_foundation::core_error::JsonValue::String(seen)) => Some(seen.clone()),
        _ => None,
    }
}

fn report_field_u64(row: &wefton_state_ports::store::StoredRecord, name: &str) -> Option<u64> {
    match row.fields.get(name) {
        Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(seen),
        )) => Some(*seen),
        _ => None,
    }
}

fn report_field_ids(row: &wefton_state_ports::store::StoredRecord, name: &str) -> Vec<String> {
    match row.fields.get(name) {
        Some(wefton_foundation::core_error::JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                wefton_foundation::core_error::JsonValue::String(id) => Some(id.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What one provider served in a recorded turn, from `tokensProviders`.
struct TurnProviderTokens {
    provider: String,
    /// The local day it was booked on, when the line names one.
    day: Option<u64>,
    model: Option<String>,
    requests: u64,
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    /// The provider's line carries all its figures itself; nothing of it is
    /// left over for a line of the turn.
    whole: bool,
    /// Some of these numbers are our own estimate.
    estimated: bool,
    /// Reported by the provider, in billionths of its unit.
    cost: Option<u64>,
}

struct RunTurnTokens {
    agent_id: String,
    runtime_id: String,
    run_id: Option<String>,
    tasks: Vec<String>,
    attempt_id: Option<String>,
    turn_id: String,
    revision: u64,
    message_ids: Vec<String>,
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    total: Option<u64>,
    reasoning: Option<u64>,
    requests: Option<u64>,
    model: Option<String>,
    providers: Vec<TurnProviderTokens>,
    /// Provider cells that could not be read.
    lost_providers: usize,
    /// The turn-level cache and total are our own estimate.
    estimated_turn: bool,
    at: Option<std::time::SystemTime>,
}

/// Whether a stored flag or count says that numbers are an estimate.
fn says_estimated(value: Option<&wefton_foundation::core_error::JsonValue>) -> bool {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        Some(JsonValue::Bool(estimated)) => *estimated,
        Some(JsonValue::Number(JsonNumber::Unsigned(tokens))) => *tokens > 0,
        _ => false,
    }
}

/// The serving providers of a turn row, and how many cells could not be
/// read: those leave a gap in the report, never a zero.
fn turn_providers(
    lines: Option<&wefton_foundation::core_error::JsonValue>,
    whole: bool,
) -> (Vec<TurnProviderTokens>, usize) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let Some(JsonValue::Array(entries)) = lines else {
        return (Vec::new(), 0);
    };
    let read: Vec<TurnProviderTokens> = entries
        .iter()
        .filter_map(|entry| {
            let JsonValue::Object(fields) = entry else {
                return None;
            };
            let text = |name: &str| match fields.get(name) {
                Some(JsonValue::String(seen)) if !seen.is_empty() && seen.len() <= 128 => {
                    Some(seen.clone())
                }
                _ => None,
            };
            let count = |name: &str| match fields.get(name) {
                Some(JsonValue::Number(JsonNumber::Unsigned(seen))) => Some(*seen),
                _ => None,
            };
            let JsonValue::Number(JsonNumber::Unsigned(requests)) = fields.get("requests")? else {
                return None;
            };
            Some(TurnProviderTokens {
                provider: text("provider")?,
                day: count("day"),
                model: text("model"),
                requests: *requests,
                input: count("tokensIn"),
                output: count("tokensOut"),
                cache_read: count("tokensCacheRead"),
                cache_write: count("tokensCacheWrite"),
                whole: whole || fields.contains_key("tokensCacheRead"),
                estimated: says_estimated(
                    fields
                        .get("tokensEstimated")
                        .or_else(|| fields.get("estimated")),
                ),
                cost: count("cost"),
            })
        })
        .collect();
    let lost = entries.len() - read.len();
    (read, lost)
}

fn load_run_turn_tokens(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<Vec<RunTurnTokens>, WeftonError> {
    let bounded = store.list_bounded(
        crate::scorecard::TURN_COLLECTION,
        &|row| {
            report_field_string(row, "projectId").as_deref() == Some(project_id)
                && crate::scorecard::is_turn_row(row)
        },
        crate::scorecard::MAX_TURN_ROWS,
        crate::scorecard::MAX_TURN_SCANNED,
    )?;
    let wefton_state_ports::store::Bounded::Complete(rows) = bounded else {
        return Err(report_refuse(crate::scorecard::REASON_TOO_MANY_TURNS));
    };
    // Select the revision before filtering. A correction can change the
    // model or the tasks to which the original observation belonged.
    let mut latest = BTreeMap::new();
    for row in &rows {
        let turn = decode_run_turn(row)
            .ok_or_else(|| report_refuse(crate::scorecard::REASON_TURNS_UNREADABLE))?;
        let key = (
            turn.agent_id.clone(),
            turn.runtime_id.clone(),
            turn.turn_id.clone(),
        );
        if latest
            .get(&key)
            .is_none_or(|old: &RunTurnTokens| old.revision < turn.revision)
        {
            latest.insert(key, turn);
        }
    }
    Ok(latest.into_values().collect())
}

fn decode_run_turn(row: &wefton_state_ports::store::StoredRecord) -> Option<RunTurnTokens> {
    let (providers, lost_providers) = turn_providers(row.fields.get("tokensProviders"), false);
    let mut tasks = report_field_ids(row, "taskIds");
    if report_field_u64(row, "taskIdsTotal").is_some_and(|n| n > tasks.len() as u64) {
        // A truncated list cannot establish sole attribution.
        tasks.clear();
    }
    tasks.retain(|id| !id.is_empty());
    tasks.sort();
    tasks.dedup();
    Some(RunTurnTokens {
        agent_id: report_field_string(row, "agentId")?,
        runtime_id: report_field_string(row, "runtimeId")?,
        run_id: report_field_string(row, "runId"),
        attempt_id: report_field_string(row, "attemptId"),
        revision: row.version,
        tasks,
        turn_id: report_field_string(row, "turnId")?,
        message_ids: report_field_ids(row, "requestMessageIds"),
        input: report_field_u64(row, "tokensIn"),
        output: report_field_u64(row, "tokensOut"),
        cache_read: report_field_u64(row, "tokensCacheRead"),
        cache_write: report_field_u64(row, "tokensCacheWrite"),
        total: report_field_u64(row, "tokensTotal"),
        reasoning: report_field_u64(row, "tokensReasoning"),
        requests: report_field_u64(row, "tokensRequests"),
        model: report_field_string(row, "tokensModel"),
        providers,
        lost_providers,
        estimated_turn: says_estimated(row.fields.get("tokensEstimated")),
        at: report_field_string(row, "at")
            .filter(|at| at.as_bytes().get(4) == Some(&b'-'))
            .and_then(|at| wefton_foundation::runtime_time::parse_iso_time(&at)),
    })
}

fn check_cost_basis(query: &ReportQuery) -> Result<(), WeftonError> {
    if query
        .cost_basis
        .as_deref()
        .is_some_and(|basis| basis != COST_REPORTED)
    {
        return Err(report_refuse("accounting_cost_basis_unavailable"));
    }
    Ok(())
}

/// Per-task weighted usage from the bounded, deduplicated turn records.
pub fn task_result_costs(
    state: &dyn wefton_state_ports::store::StatePorts,
    query: &wefton_usage_rules::report::ReportQuery,
) -> Result<Vec<TaskResultCost>, wefton_foundation::core_error::WeftonError> {
    check_cost_basis(query)?;
    let mut usage = selection::recorded(state, &query.project_id, query.from, None)?;
    let receipts = usage.select(query);
    costs_for_selection(&receipts, &usage.diagnostics)
}

fn costs_for_selection(
    receipts: &[AccountingReceipt],
    gaps: &[String],
) -> Result<Vec<TaskResultCost>, WeftonError> {
    if let Some(gap) = gaps.first() {
        return Err(report_refuse(gap));
    }
    let mut tasks = BTreeMap::<String, (u64, Option<u128>)>::new();
    for receipt in receipts {
        let TaskAllocation::Task(task) =
            task_allocation(receipt.task_id.as_deref(), &receipt.contributors)
        else {
            continue;
        };
        let (count, score) = tasks.entry(task).or_insert((0, Some(0)));
        *count += 1;
        let counts = receipt_counts(receipt);
        let turn_score = if receipt.ended_at.is_none() {
            None
        } else if receipt.runtime == "openai.codex"
            && receipt
                .observations
                .iter()
                .all(|obs| obs.provider.is_none())
        {
            wefton_usage_rules::aggregate::codex_result_cost(&counts)
        } else {
            wefton_usage_rules::aggregate::result_cost(&counts)
        };
        *score = score
            .zip(turn_score)
            .and_then(|(sum, turn)| sum.checked_add(turn));
    }
    Ok(tasks
        .into_iter()
        .map(|(task, (turns, score))| TaskResultCost { task, turns, score })
        .collect())
}

pub fn receipt_counts(receipt: &AccountingReceipt) -> wefton_usage_rules::aggregate::FieldCounts {
    if let [observation] = receipt.observations.as_slice() {
        return observation.counts.clone();
    }
    let lines = receipt
        .observations
        .iter()
        .map(|obs| (receipt.attempt_id.clone(), obs.clone()))
        .collect::<Vec<_>>();
    sums_for_group(&lines).counts
}

pub struct TaskResultCost {
    pub task: String,
    pub turns: u64,
    pub score: Option<u128>,
}

impl TaskResultCost {
    pub fn score_text(&self) -> String {
        self.score.map_or_else(
            || "not known".into(),
            |score| format!("{}.{:02}", score / 100, score % 100),
        )
    }
}

/// Turns on an API route whose host ended before it could write their record,
/// or that still run: what their requests used so far.
fn load_unrecorded_turns(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
) -> Result<Vec<RunTurnTokens>, WeftonError> {
    let turns = crate::api_route::unrecorded(store, project_id)?;
    Ok(turns
        .into_iter()
        .filter(|turn| !turn.used.is_empty())
        .map(|turn| {
            let lines = wefton_foundation::core_error::JsonValue::Array(turn.used);
            let (providers, lost_providers) = turn_providers(Some(&lines), true);
            RunTurnTokens {
                agent_id: turn.agent,
                runtime_id: crate::api_route::RUNTIME.to_string(),
                run_id: None,
                tasks: Vec::new(),
                attempt_id: None,
                revision: 0,
                turn_id: turn.turn_id,
                message_ids: turn.messages,
                input: None,
                output: None,
                cache_read: None,
                cache_write: None,
                total: None,
                reasoning: None,
                requests: None,
                model: Some(turn.route),
                providers,
                lost_providers,
                estimated_turn: false,
                at: None,
            }
        })
        .collect())
}

type RequestKey<'a> = (&'a str, &'a str, &'a str);

/// A repeated request needs an exact host turn binding even when only one
/// receipt survived. Keep the message fallback only for a lone unbound row.
#[derive(Default)]
struct Reservations<'a> {
    by_message: BTreeMap<RequestKey<'a>, Option<usize>>,
    by_turn: BTreeMap<(RequestKey<'a>, &'a str), Option<usize>>,
}

impl<'a> Reservations<'a> {
    fn add(&mut self, detail: &'a crate::budget::TurnDetail, bound: Option<&'a str>, index: usize) {
        let key = (
            detail.agent_id.as_str(),
            detail.runtime.as_str(),
            detail.message_id.as_str(),
        );
        self.by_message
            .entry(key)
            .and_modify(|id| *id = None)
            .or_insert(bound.is_none().then_some(index));
        if let Some(turn) = bound {
            self.by_turn
                .entry((key, turn))
                .and_modify(|id| *id = None)
                .or_insert(Some(index));
        }
    }

    /// Which reservation, if any, can take this turn's receipt?
    fn receipt_for_turn(&self, key: RequestKey<'_>, turn: &str) -> Option<usize> {
        self.by_turn
            .get(&(key, turn))
            .or_else(|| self.by_message.get(&key))
            .copied()
            .flatten()
    }
}

/// One observation per serving provider, plus the turn-level remainder
/// once when the provider records do not carry it.
fn turn_observations(seen: &RunTurnTokens) -> Vec<wefton_usage_rules::report::ReceiptObservation> {
    let mut observations = seen
        .providers
        .iter()
        .map(|served| provider_observation(&seen.turn_id, served))
        .collect::<Vec<_>>();
    if seen.lost_providers > 0 {
        observations.push(unknown_observation(&seen.turn_id));
    } else if seen.providers.iter().any(|served| !served.whole)
        && (seen.cache_read.is_some() || seen.cache_write.is_some() || seen.total.is_some())
    {
        observations.push(rest_observation(seen));
    }
    if seen.providers.is_empty() {
        observations.push(single_observation(seen));
    }
    observations
}

/// Money a provider named in its own answer: no price table of ours.
pub const COST_REPORTED: &str = "provider_reported";

/// One observation per serving provider: exactly what that provider
/// reported for the turn, marked estimated when it never reported and
/// the numbers are our own. An older line has no cache or total: those
/// belong to the turn's rest observation, not to one provider.
fn provider_observation(
    turn_id: &str,
    served: &TurnProviderTokens,
) -> wefton_usage_rules::report::ReceiptObservation {
    // Every heading is its own number, so they add up; an unknown cache
    // figure means that the input holds all of it.
    let total = match (served.whole, served.input, served.output) {
        (true, Some(input), Some(output)) => input
            .checked_add(output)
            .and_then(|n| n.checked_add(served.cache_read.unwrap_or(0)))
            .and_then(|n| n.checked_add(served.cache_write.unwrap_or(0))),
        _ => None,
    };
    wefton_usage_rules::report::ReceiptObservation {
        contract_id: "run-record".to_string(),
        key: format!(
            "turn:{}:{}:{}{}",
            turn_id,
            served.provider,
            served.model.as_deref().unwrap_or_default(),
            served.day.map_or(String::new(), |day| format!(":{day}"))
        ),
        scope: "turn".to_string(),
        kind: "usage".to_string(),
        counts: wefton_usage_rules::aggregate::FieldCounts {
            input: served.input.map(|seen| seen.to_string()),
            output: served.output.map(|seen| seen.to_string()),
            cache_read: served.cache_read.map(|seen| seen.to_string()),
            cache_write: served.cache_write.map(|seen| seen.to_string()),
            total: total.map(|seen| seen.to_string()),
            requests: Some(served.requests.to_string()),
            reasoning: None,
            estimated_input: served.estimated,
            estimated_output: served.estimated,
            estimated_cache_read: false,
            estimated_cache_write: false,
            estimated_total: total.is_some() && served.estimated,
            estimated_requests: false,
            estimated_reasoning: false,
        },
        money: served
            .cost
            .map(|cost| wefton_usage_rules::aggregate::MoneyAmount {
                currency: "provider_unit".to_string(),
                unit: "billionth".to_string(),
                basis: COST_REPORTED.to_string(),
                amount: cost.to_string(),
            })
            .into_iter()
            .collect(),
        model: served.model.clone(),
        provider: Some(served.provider.clone()),
        day: served.day,
        completeness: wefton_usage_rules::report::ObservationCompleteness::CompleteForDeclaredScope,
        reasons: Vec::new(),
    }
}

/// A line of a turn of which nothing is known: it leaves a gap in every sum it
/// belongs to, so a sum never looks complete without it.
fn unknown_observation(turn_id: &str) -> wefton_usage_rules::report::ReceiptObservation {
    wefton_usage_rules::report::ReceiptObservation {
        contract_id: "run-record".to_string(),
        key: format!("turn:{turn_id}:unknown"),
        scope: "turn".to_string(),
        kind: "usage".to_string(),
        counts: wefton_usage_rules::aggregate::FieldCounts {
            input: None,
            output: None,
            cache_read: None,
            cache_write: None,
            total: None,
            reasoning: None,
            requests: None,
            estimated_input: false,
            estimated_output: false,
            estimated_cache_read: false,
            estimated_cache_write: false,
            estimated_total: false,
            estimated_reasoning: false,
            estimated_requests: false,
        },
        money: Vec::new(),
        model: None,
        provider: None,
        day: None,
        completeness: wefton_usage_rules::report::ObservationCompleteness::CompleteForDeclaredScope,
        reasons: Vec::new(),
    }
}

/// The turn's unattributable rest, once: turn-level cache and total,
/// which no single provider reported.
fn rest_observation(seen: &RunTurnTokens) -> wefton_usage_rules::report::ReceiptObservation {
    wefton_usage_rules::report::ReceiptObservation {
        contract_id: "run-record".to_string(),
        key: format!("turn:{}:rest", seen.turn_id),
        scope: "turn".to_string(),
        kind: "usage".to_string(),
        counts: wefton_usage_rules::aggregate::FieldCounts {
            input: None,
            output: None,
            cache_read: seen.cache_read.map(|seen| seen.to_string()),
            cache_write: seen.cache_write.map(|seen| seen.to_string()),
            total: seen.total.map(|seen| seen.to_string()),
            requests: None,
            reasoning: None,
            estimated_input: false,
            estimated_output: false,
            estimated_cache_read: seen.estimated_turn,
            estimated_cache_write: seen.estimated_turn,
            estimated_total: seen.estimated_turn,
            estimated_requests: false,
            estimated_reasoning: false,
        },
        money: Vec::new(),
        // The turn's remainder belongs to a model only when every
        // provider line identifies that same model.
        model: seen.providers.first().and_then(|first| {
            let model = first.model.as_ref()?;
            seen.providers
                .iter()
                .all(|line| line.model.as_ref() == Some(model))
                .then(|| model.clone())
        }),
        provider: None,
        day: None,
        completeness: wefton_usage_rules::report::ObservationCompleteness::CompleteForDeclaredScope,
        reasons: Vec::new(),
    }
}

/// Which line of a turn an observation is: a provider's own reported
/// numbers, the turn's unattributable rest, or a whole turn from before
/// per-provider recording. Classified from the observation itself: the
/// builders above own the key shapes this matches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ObsLine {
    Provider,
    TurnRest,
    WholeTurn,
}

fn obs_line(obs: &wefton_usage_rules::report::ReceiptObservation) -> ObsLine {
    if obs.provider.is_some() {
        ObsLine::Provider
    } else if obs.key.ends_with(":rest") {
        ObsLine::TurnRest
    } else {
        ObsLine::WholeTurn
    }
}

/// Fields an observation structurally never measures, covered by a
/// sibling line of the same turn: a provider line never carries the
/// turn's cache or total, and the turn rest never carries what the
/// providers reported. Anything else a line lacks is a real gap.
/// Order: input, output, cache_read, cache_write, total, requests, reasoning.
fn obs_exempt(line: ObsLine, whole: bool) -> [bool; 7] {
    match line {
        ObsLine::Provider if whole => [false, false, false, false, false, false, true],
        ObsLine::Provider => [false, false, true, true, true, false, true],
        ObsLine::TurnRest => [true, true, false, false, false, true, true],
        ObsLine::WholeTurn => [false, false, false, false, false, false, true],
    }
}

/// Sum one group's observations in two levels: first each turn's own
/// lines merge (a line's structural gaps are excused only while a
/// sibling line of the same turn measures the field), then turns add
/// up only while no turn leaves the field gapped. A neighbour's gap
/// never wipes a reported number, and a partial sum never poses as
/// complete: any gapped turn turns the field unknown.
fn sums_for_group(
    members: &[(String, wefton_usage_rules::report::ReceiptObservation)],
) -> wefton_usage_rules::aggregate::AggregateSums {
    use wefton_usage_rules::aggregate::{FieldCounts, MissingCounts};
    let mut by_turn: std::collections::BTreeMap<String, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (index, (attempt, _)) in members.iter().enumerate() {
        by_turn.entry(attempt.clone()).or_default().push(index);
    }
    let mut sums = [0u64; 7];
    let mut estimated = [false; 7];
    let mut gapped_turns = [0u64; 7];
    for indices in by_turn.values() {
        let mut turn_sums = [0u64; 7];
        let mut turn_estimated = [false; 7];
        let mut measured = [false; 7];
        let mut gap = [false; 7];
        for index in indices {
            let obs = &members[*index].1;
            let exempt = obs_exempt(obs_line(obs), obs.counts.total.is_some());
            let values = [
                obs.counts.input.as_deref(),
                obs.counts.output.as_deref(),
                obs.counts.cache_read.as_deref(),
                obs.counts.cache_write.as_deref(),
                obs.counts.total.as_deref(),
                obs.counts.requests.as_deref(),
                obs.counts.reasoning.as_deref(),
            ];
            let flags = [
                obs.counts.estimated_input,
                obs.counts.estimated_output,
                obs.counts.estimated_cache_read,
                obs.counts.estimated_cache_write,
                obs.counts.estimated_total,
                obs.counts.estimated_requests,
                obs.counts.estimated_reasoning,
            ];
            for field in 0..7 {
                match values[field].and_then(|seen| seen.parse::<u64>().ok()) {
                    Some(seen) => {
                        let Some(sum) = turn_sums[field].checked_add(seen) else {
                            gap[field] = true;
                            continue;
                        };
                        turn_sums[field] = sum;
                        turn_estimated[field] |= flags[field];
                        measured[field] = true;
                    }
                    None if !exempt[field] => gap[field] = true,
                    None => {}
                }
            }
        }
        for field in 0..7 {
            if gap[field] || !measured[field] {
                gapped_turns[field] += 1;
            } else if let Some(sum) = sums[field].checked_add(turn_sums[field]) {
                sums[field] = sum;
                estimated[field] |= turn_estimated[field];
            } else {
                gapped_turns[field] += 1;
            }
        }
    }
    let mut charged = members
        .iter()
        .map(|(_, obs)| obs)
        .filter(|obs| obs_line(obs) != ObsLine::TurnRest)
        .peekable();
    // A provider subtotal cannot stand in for the whole group's price.
    let reported = charged.peek().is_some().then_some(()).and_then(|()| {
        charged.try_fold(0u64, |sum, obs| {
            let item = obs.money.iter().find(|item| item.basis == COST_REPORTED)?;
            sum.checked_add(item.amount.parse::<u64>().ok()?)
        })
    });
    let money = reported
        .map(|amount| wefton_usage_rules::aggregate::MoneySum {
            currency: "provider_unit".to_string(),
            unit: "billionth".to_string(),
            basis: COST_REPORTED.to_string(),
            amount: amount.to_string(),
            estimated: false,
        })
        .into_iter()
        .collect();
    let known = |field: usize| (gapped_turns[field] == 0).then(|| sums[field].to_string());
    // A group with no measured lines at all still renders unknown, not 0.
    let known = |field: usize| {
        if members.is_empty() {
            None
        } else {
            known(field)
        }
    };
    wefton_usage_rules::aggregate::AggregateSums {
        counts: FieldCounts {
            input: known(0),
            output: known(1),
            cache_read: known(2),
            cache_write: known(3),
            total: known(4),
            requests: known(5),
            reasoning: known(6),
            estimated_input: estimated[0] && known(0).is_some(),
            estimated_output: estimated[1] && known(1).is_some(),
            estimated_cache_read: estimated[2] && known(2).is_some(),
            estimated_cache_write: estimated[3] && known(3).is_some(),
            estimated_total: estimated[4] && known(4).is_some(),
            estimated_requests: estimated[5] && known(5).is_some(),
            estimated_reasoning: estimated[6] && known(6).is_some(),
        },
        missing_measurements: MissingCounts {
            input: gapped_turns[0],
            output: gapped_turns[1],
            cache_read: gapped_turns[2],
            cache_write: gapped_turns[3],
            total: gapped_turns[4],
            requests: gapped_turns[5],
            reasoning: gapped_turns[6],
        },
        money,
    }
}

/// A turn from before per-provider recording: turn-level counters only.
fn single_observation(seen: &RunTurnTokens) -> wefton_usage_rules::report::ReceiptObservation {
    wefton_usage_rules::report::ReceiptObservation {
        contract_id: "run-record".to_string(),
        key: format!("turn:{}", seen.turn_id),
        scope: "turn".to_string(),
        kind: "usage".to_string(),
        counts: wefton_usage_rules::aggregate::FieldCounts {
            input: seen.input.map(|seen| seen.to_string()),
            output: seen.output.map(|seen| seen.to_string()),
            cache_read: seen.cache_read.map(|seen| seen.to_string()),
            cache_write: seen.cache_write.map(|seen| seen.to_string()),
            total: seen.total.map(|seen| seen.to_string()),
            requests: seen.requests.map(|seen| seen.to_string()),
            reasoning: seen.reasoning.map(|seen| seen.to_string()),
            estimated_input: seen.estimated_turn,
            estimated_output: seen.estimated_turn,
            estimated_cache_read: seen.estimated_turn,
            estimated_cache_write: seen.estimated_turn,
            estimated_total: seen.estimated_turn,
            estimated_requests: false,
            estimated_reasoning: seen.estimated_turn,
        },
        money: Vec::new(),
        model: seen.model.clone(),
        provider: None,
        day: None,
        completeness: wefton_usage_rules::report::ObservationCompleteness::CompleteForDeclaredScope,
        reasons: Vec::new(),
    }
}

/// Input including cache for a single fully understood turn. Missing or
/// ambiguous components stay unknown; older provider splits need no guess.
fn cache_input_for_receipt(receipt: &wefton_usage_rules::report::AccountingReceipt) -> Option<u64> {
    if !receipt.observations.is_empty()
        && receipt
            .observations
            .iter()
            .all(|obs| obs.provider.is_some())
    {
        return receipt.observations.iter().try_fold(0u64, |sum, obs| {
            let c = &obs.counts;
            if c.estimated_input || c.estimated_cache_read || c.estimated_cache_write {
                return None;
            }
            let input = c.input.as_deref()?.parse::<u64>().ok()?;
            let cached = c.cache_read.as_deref()?.parse::<u64>().ok()?;
            // A cache write the provider does not name is inside its input.
            let written = c
                .cache_write
                .as_deref()
                .unwrap_or("0")
                .parse::<u64>()
                .ok()?;
            sum.checked_add(input)?
                .checked_add(cached)?
                .checked_add(written)
        });
    }
    let [obs] = receipt.observations.as_slice() else {
        return None;
    };
    let counts = &obs.counts;
    if counts.estimated_input || counts.estimated_cache_read || counts.estimated_cache_write {
        return None;
    }
    let input = counts.input.as_deref()?.parse::<u64>().ok()?;
    let cached = counts.cache_read.as_deref()?.parse::<u64>().ok()?;
    // Direct Pi reports disjoint input, reads and writes. Keep the measured
    // input column identical across dimensions and partial groups.
    if receipt.runtime == "openai.codex" && cached <= input {
        Some(input)
    } else {
        None
    }
}

pub fn usage_report(
    service: &crate::report_service::ReportService,
    query: &wefton_usage_rules::report::ReportQuery,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<wefton_usage_rules::report::AccountingReport, wefton_foundation::core_error::WeftonError>
{
    selected_report(service, query, actor, now).map(|selection| selection.report)
}

pub struct SelectedReport {
    pub report: wefton_usage_rules::report::AccountingReport,
    pub costs: Result<Vec<TaskResultCost>, WeftonError>,
}

pub fn selected_report(
    service: &ReportService,
    query: &ReportQuery,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<SelectedReport, WeftonError> {
    check_cost_basis(query)?;
    if query.limit == 0 || query.limit > 1000 {
        return Err(report_refuse("accounting_page_invalid"));
    }
    if let (Some(from), Some(to)) = (query.from, query.to)
        && from >= to
    {
        return Err(report_refuse("accounting_interval_invalid"));
    }
    crate::status_tokens::authorize_usage(service._agents.as_ref(), &query.project_id, actor)?;
    // Same readings the status path uses: one snapshot per
    // project binding from the agent registry (the `display_bindings`
    // `configured` filter used by the bare query path drops every binding, so
    // the report follows the status producer instead), with the runtime
    // filter applied before the state read.
    use wefton_feature_ports::usage_reading::UsageRead;
    let reads = crate::read_state::read_state(service._state.clone());
    let now_fallback = now;
    let mut snapshots = Vec::new();
    let bindings = service._agents.bindings(&query.project_id)?;
    for binding in bindings.iter() {
        if query
            .runtime
            .as_deref()
            .is_some_and(|runtime| runtime != binding.runtime_or_route_id)
        {
            continue;
        }
        match reads.snapshot(binding) {
            Ok(snapshot) => snapshots.push(snapshot),
            Err(_) => snapshots.push(wefton_contracts::usage_records::UsageReadSnapshot {
                binding: binding.clone(),
                readings: Vec::new(),
                last_good_readings: Vec::new(),
                attempts: Vec::new(),
                health: wefton_contracts::usage_records::UsageBindingHealth {
                    project_id: query.project_id.clone(),
                    opaque_source_binding: String::new(),
                    latest_attempt: wefton_contracts::usage_records::ReadAttempt {
                        attempt_id: String::new(),
                        observed_at_utc: now_fallback,
                        status: wefton_contracts::usage_records::ReadAttemptStatus::Failed,
                        reason: Some("usage_read_failed".into()),
                    },
                    last_success_at: None,
                    failure_episode_id: None,
                },
                history: Vec::new(),
                unknown_blocking_windows: Vec::new(),
                applicability_known: false,
                effective_check_minutes: 30,
                observed_at_utc: now_fallback,
            }),
        }
    }
    let mut has_reading = std::collections::BTreeMap::new();
    for snapshot in &snapshots {
        let present = !snapshot.readings.is_empty() || !snapshot.last_good_readings.is_empty();
        has_reading
            .entry(snapshot.binding.runtime_or_route_id.clone())
            .and_modify(|known: &mut bool| *known = *known || present)
            .or_insert(present);
    }
    let mut usage = selection::recorded(
        service._state.as_ref(),
        &query.project_id,
        query.from,
        Some((query, &has_reading)),
    )?;
    let cutoff = usage.cutoff;
    let receipts = usage.select(query);
    let costs = costs_for_selection(&receipts, &usage.diagnostics);
    let mut diagnostics = usage.diagnostics;
    let selected_runtimes: BTreeSet<_> = receipts.iter().map(|r| r.runtime.as_str()).collect();
    let narrowed = query.agent_id.is_some()
        || query.task_id.is_some()
        || query.run_id.is_some()
        || query.model.is_some()
        || query.from.is_some()
        || query.to.is_some();
    for snapshot in &snapshots {
        use wefton_contracts::usage_records::ReadAttemptStatus;
        if narrowed && !selected_runtimes.contains(snapshot.binding.runtime_or_route_id.as_str()) {
            continue;
        }
        let failed = matches!(
            snapshot.health.latest_attempt.status,
            ReadAttemptStatus::Failed
        );
        // A turn on an API route has no subscription whose window could be read.
        let read = snapshot.binding.runtime_or_route_id != crate::api_route::RUNTIME;
        if read && failed && snapshot.readings.is_empty() && snapshot.last_good_readings.is_empty()
        {
            let runtime = wefton_usage_rules::digest_view::escape_value(
                &snapshot.binding.runtime_or_route_id,
            );
            let diagnostic = format!("usage_read_failed runtime={runtime}");
            if !diagnostics.contains(&diagnostic) {
                diagnostics.push(diagnostic);
            }
        }
    }
    // Groups sum observations, not receipts: each observation carries
    // its own model and provider, so every line lands in its own group.
    // Attempts still count distinct attempts, never observations.
    let mut group_attempts: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    let mut group_rows: std::collections::BTreeMap<
        String,
        Vec<(String, wefton_usage_rules::report::ReceiptObservation)>,
    > = std::collections::BTreeMap::new();
    let mut group_codes: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    let mut group_runtimes: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    let mut totals_rows: Vec<(String, wefton_usage_rules::report::ReceiptObservation)> = Vec::new();
    for receipt in &receipts {
        if receipt.observations.is_empty() {
            let key = wefton_usage_rules::report::group_key_for(query, receipt, None);
            group_attempts
                .entry(key.clone())
                .or_default()
                .insert(receipt.attempt_id.clone());
            let gap = (
                receipt.attempt_id.clone(),
                unknown_observation(&receipt.attempt_id),
            );
            group_rows.entry(key.clone()).or_default().push(gap.clone());
            totals_rows.push(gap);
            group_runtimes
                .entry(key.clone())
                .or_default()
                .insert(receipt.runtime.clone());
            group_codes
                .entry(key)
                .or_default()
                .extend(receipt.reasons.iter().cloned());
            continue;
        }
        for obs in &receipt.observations {
            let key = wefton_usage_rules::report::group_key_for_observation(
                query,
                receipt,
                obs.model.as_deref(),
                obs.provider.as_deref(),
                obs.day,
            );
            group_attempts
                .entry(key.clone())
                .or_default()
                .insert(receipt.attempt_id.clone());
            group_rows
                .entry(key.clone())
                .or_default()
                .push((receipt.attempt_id.clone(), obs.clone()));
            totals_rows.push((receipt.attempt_id.clone(), obs.clone()));
            group_runtimes
                .entry(key.clone())
                .or_default()
                .insert(receipt.runtime.clone());
            group_codes.entry(key).or_default().extend(
                receipt
                    .reasons
                    .iter()
                    .filter(|code| *code != "none")
                    .cloned(),
            );
        }
    }
    let mut missing_reasons: std::collections::BTreeMap<String, u64> =
        std::collections::BTreeMap::new();
    for receipt in &receipts {
        for reason in &receipt.reasons {
            if reason == "none" {
                continue;
            }
            *missing_reasons.entry(reason.clone()).or_insert(0) += 1;
        }
    }
    let mut group_token_reasons: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut groups: Vec<wefton_usage_rules::aggregate::AggregateGroup> = Vec::new();
    for (key, rows) in &group_rows {
        let attempts = group_attempts
            .get(key)
            .map(std::collections::BTreeSet::len)
            .unwrap_or(0) as u64;
        // Per-group reasons come from the complete member list, never the
        // paginated details below: a group keeps its reason even when the
        // page holds none of its members.
        let codes = group_codes.get(key).cloned().unwrap_or_default();
        group_token_reasons.insert(
            key.clone(),
            wefton_usage_rules::report::group_token_reason(&codes),
        );
        groups.push(wefton_usage_rules::aggregate::AggregateGroup {
            key: key.clone(),
            attempts,
            sums: sums_for_group(rows),
            cache_input_total: if matches!(
                query.group_by,
                wefton_usage_rules::report::GroupBy::Runtime
                    | wefton_usage_rules::report::GroupBy::Project
            ) && query.model.is_none()
            {
                receipts
                    .iter()
                    .filter(|receipt| {
                        wefton_usage_rules::report::group_key_for(query, receipt, None) == *key
                    })
                    .try_fold(0u64, |total, receipt| {
                        total.checked_add(cache_input_for_receipt(receipt)?)
                    })
            } else {
                None
            },
            runtimes: group_runtimes
                .get(key)
                .map(|names| names.iter().cloned().collect())
                .unwrap_or_default(),
        });
    }
    let offset = usize::try_from(query.offset).unwrap_or(usize::MAX);
    let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
    let end = offset.saturating_add(limit);
    let details: Vec<AccountingReceipt> =
        receipts.iter().skip(offset).take(limit).cloned().collect();
    let next_offset = if end < receipts.len() {
        Some(end as u64)
    } else {
        None
    };
    let total = receipts.len() as u64;
    let observed = receipts
        .iter()
        .filter(|row| selection::observed(row))
        .count() as u64;
    let partial = receipts
        .iter()
        .filter(|row| selection::partial(row))
        .count() as u64;
    let open = receipts.iter().filter(|row| row.ended_at.is_none()).count() as u64;
    let unknown = total.saturating_sub(observed);
    let totals = sums_for_group(&totals_rows);
    if query.cost_basis.is_some() && total > 0 && totals.money.is_empty() {
        diagnostics.push("provider_cost_not_known".into());
    }
    let incomplete = unknown > 0 || partial > 0 || open > 0 || !diagnostics.is_empty();
    let shared: BTreeSet<_> = receipts
        .iter()
        .filter(|r| {
            task_allocation(r.task_id.as_deref(), &r.contributors) == TaskAllocation::SharedTasks
        })
        .map(|r| r.attempt_id.as_str())
        .collect();
    totals_rows.retain(|(id, _)| shared.contains(id.as_str()));
    let report = wefton_usage_rules::report::AccountingReport {
        schema_version: 1,
        project_id: query.project_id.clone(),
        booking_basis: "attempt_start".to_string(),
        from: query.from,
        to: query.to,
        query_started_at: now,
        collection_started_at: receipts.iter().map(|receipt| receipt.started_at).min(),
        retention_cutoff: cutoff,
        collection_continuity: "enable_disable_epochs_not_tracked".to_string(),
        snapshot: "individually_atomic_receipts".to_string(),
        revisions: receipts
            .iter()
            .map(|receipt| wefton_usage_rules::report::AttemptRevision {
                attempt_id: receipt.attempt_id.clone(),
                revision: receipt.revision,
            })
            .collect(),
        attempts: wefton_usage_rules::report::AttemptCounts {
            total,
            observed,
            partial,
            unknown,
            open,
        },
        missing_reasons,
        diagnostics,
        incomplete,
        totals,
        shared_tasks: wefton_usage_rules::report::SharedTaskSums {
            attempts: shared.len() as u64,
            sums: sums_for_group(&totals_rows),
        },
        excluded_scope_measurements: Vec::new(),
        group_by: query.group_by.clone(),
        groups,
        details,
        next_offset,
        contract_ids: Vec::new(),
        group_token_reason_sets: group_codes
            .iter()
            .map(|(key, codes)| (key.clone(), codes.iter().cloned().collect()))
            .collect(),
        group_token_reasons,
    };
    Ok(SelectedReport { report, costs })
}

pub fn strict_exit_code(
    result: Result<bool, wefton_foundation::core_error::WeftonError>,
    strict: bool,
) -> Result<i32, wefton_foundation::core_error::WeftonError> {
    match result {
        Err(error) => Err(error),
        Ok(incomplete) => Ok(i32::from(strict && incomplete)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountingNoticeKind {
    AccountingBudget,
    AccountingHealth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountingNoticeBasis {
    CliCalculatedEstimate,
    ReportedAmountUnknownBasis,
    ProviderReportedCharge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountingNotice {
    pub month: String,
    pub kind: crate::report_service::AccountingNoticeKind,
    pub policy_id: String,
    pub observed: String,
    pub basis: Option<crate::report_service::AccountingNoticeBasis>,
    pub delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertsView {
    pub notices: Vec<crate::report_service::AccountingNotice>,
    pub diagnostics: Vec<String>,
}

pub fn usage_alerts(
    service: &crate::report_service::ReportService,
    project_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<crate::report_service::AlertsView, wefton_foundation::core_error::WeftonError> {
    crate::status_tokens::authorize_usage(service._agents.as_ref(), project_id, actor)?;
    let now_ms = u64::try_from(
        now.duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX);
    let holds = crate::runtime_holds::peek_all(service._state.store(), now_ms)?;
    let mut diagnostics = Vec::with_capacity(holds.len());
    for hold in &holds {
        let tail = match &hold.kind {
            crate::runtime_holds::HoldKind::Quota { reset_at } => match reset_at {
                Some(at) => format!("resets_at_ms={at}"),
                None => "resets_at_ms=none".to_string(),
            },
            crate::runtime_holds::HoldKind::Rate {
                attempt,
                next_eligible,
                retry_after,
            } => match retry_after {
                Some(after) => format!(
                    "attempt={attempt} next_eligible_ms={next_eligible} retry_after_ms={after}"
                ),
                None => format!("attempt={attempt} next_eligible_ms={next_eligible}"),
            },
        };
        let note = crate::quota_note::for_hold(service._state.as_ref(), project_id, hold, now)
            .unwrap_or_default();
        diagnostics.push(format!(
            "runtime hold: pool={pool} group={group} reason={reason} {tail} / 執行環境暫停：集區={pool} 群組={group} 原因={reason} {tail} {note}",
            pool = hold.key.pool(),
            group = hold.key.quota_group(),
            reason = hold.reason,
        ));
    }
    Ok(crate::report_service::AlertsView {
        notices: Vec::new(),
        diagnostics,
    })
}

pub fn budget_status(
    _service: &crate::report_service::ReportService,
    _project_id: &str,
    _actor: &str,
    _now: std::time::SystemTime,
) -> Result<
    std::collections::BTreeMap<String, crate::budget::BudgetStatus>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "usage_budget_report_not_in_first_release".into(),
            ),
        )]),
    })
}

#[cfg(test)]
mod provider_split_tests {
    use super::*;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    fn row_with(fields: Vec<(&str, JsonValue)>) -> wefton_state_ports::store::StoredRecord {
        wefton_state_ports::store::StoredRecord {
            id: "turn".into(),
            version: 1,
            fields: fields
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        }
    }

    #[test]
    fn api_route_retry_never_borrows_the_other_turns_receipt() {
        let detail = crate::budget::TurnDetail {
            id: "ledger".into(),
            agent_id: "a".into(),
            runtime: crate::api_route::RUNTIME.into(),
            message_id: "m".into(),
            attempt: 1,
            started_at: std::time::UNIX_EPOCH,
        };
        let rows = ["retry", "interrupted"].map(|turn| {
            decode_run_turn(&row_with(vec![
                ("agentId", JsonValue::String("a".into())),
                ("runtimeId", JsonValue::String(detail.runtime.clone())),
                ("runId", JsonValue::String("run".into())),
                ("turnId", JsonValue::String(turn.into())),
                (
                    "requestMessageIds",
                    JsonValue::Array(vec![JsonValue::String("m".into())]),
                ),
            ]))
            .unwrap()
        });
        let mut reservations = Reservations::default();
        let retry = crate::budget::TurnDetail {
            attempt: 2,
            ..detail.clone()
        };
        let find = |index: &Reservations<'_>, row: &RunTurnTokens| {
            index.receipt_for_turn(
                (&row.agent_id, &row.runtime_id, &row.message_ids[0]),
                &row.turn_id,
            )
        };
        reservations.add(&detail, Some("interrupted"), 0);
        assert_eq!(find(&reservations, &rows[0]), None);
        reservations.add(&retry, None, 1);
        assert_eq!(find(&reservations, &rows[1]), Some(0));
        assert_eq!(find(&reservations, &rows[0]), None);

        let mut unbound = Reservations::default();
        unbound.add(&detail, None, 0);
        assert_eq!(find(&unbound, &rows[0]), Some(0));
        unbound.add(&retry, None, 1);
        assert_eq!(find(&unbound, &rows[0]), None);
    }

    fn entry(provider: &str, model: &str, requests: u64, input: u64, output: u64) -> JsonValue {
        JsonValue::Object(
            [
                ("provider".to_string(), JsonValue::String(provider.into())),
                ("model".to_string(), JsonValue::String(model.into())),
                (
                    "requests".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(requests)),
                ),
                (
                    "tokensIn".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(input)),
                ),
                (
                    "tokensOut".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(output)),
                ),
            ]
            .into(),
        )
    }

    #[test]
    fn cached_input_total_sums_complete_provider_splits() {
        let provider = |name: &str, input, cache, write| TurnProviderTokens {
            provider: name.into(),
            day: None,
            model: None,
            requests: 1,
            input: Some(input),
            output: Some(1),
            cache_read: Some(cache),
            cache_write: Some(write),
            whole: true,
            estimated: false,
            cost: None,
        };
        let mut receipt = wefton_usage_rules::report::AccountingReceipt {
            project_id: "p".into(),
            attempt_id: "t".into(),
            agent_id: "a".into(),
            task_id: None,
            run_id: None,
            runtime: "pi.pi".into(),
            started_at: std::time::UNIX_EPOCH,
            ended_at: None,
            revision: 0,
            contributors: vec![],
            reasons: vec![],
            observations: vec![
                provider_observation("t", &provider("a", 10, 5, 1)),
                provider_observation("t", &provider("b", 20, 4, 0)),
            ],
        };
        assert_eq!(cache_input_for_receipt(&receipt), Some(40));
        receipt.observations[1].counts.cache_read = None;
        assert_eq!(cache_input_for_receipt(&receipt), None);
        receipt.observations[1].counts.cache_read = Some("4".into());
        receipt.observations[1].counts.estimated_input = true;
        assert_eq!(cache_input_for_receipt(&receipt), None);
        receipt.observations[1].counts.estimated_input = false;
        receipt.observations[1].counts.input = Some(u64::MAX.to_string());
        assert_eq!(cache_input_for_receipt(&receipt), None);
    }

    #[test]
    fn provider_total_and_share_count_an_unnamed_cache_write_as_input() {
        // Input is what was not read from a cache, so a provider that names
        // no cache write (the OpenAI API) has it inside its input.
        let mut served = TurnProviderTokens {
            provider: "p".into(),
            day: None,
            model: None,
            requests: 1,
            input: Some(100),
            output: Some(20),
            cache_read: Some(10),
            cache_write: None,
            whole: true,
            estimated: false,
            cost: None,
        };
        let receipt = |served: &TurnProviderTokens| wefton_usage_rules::report::AccountingReceipt {
            project_id: "p".into(),
            attempt_id: "t".into(),
            agent_id: "a".into(),
            task_id: None,
            run_id: None,
            runtime: "pi.pi".into(),
            started_at: std::time::UNIX_EPOCH,
            ended_at: None,
            revision: 0,
            contributors: vec![],
            reasons: vec![],
            observations: vec![provider_observation("t", served)],
        };
        assert_eq!(
            provider_observation("t", &served).counts.total.as_deref(),
            Some("130")
        );
        assert_eq!(cache_input_for_receipt(&receipt(&served)), Some(110));
        served.cache_read = None;
        assert_eq!(
            provider_observation("t", &served).counts.total.as_deref(),
            Some("120")
        );
        assert_eq!(cache_input_for_receipt(&receipt(&served)), None);
        served.output = None;
        assert_eq!(provider_observation("t", &served).counts.total, None);
    }

    #[test]
    fn providers_come_from_the_turn_row() {
        let row = row_with(vec![(
            "tokensProviders",
            JsonValue::Array(vec![entry("a", "m", 3, 10, 4), entry("b", "m", 1, 1, 1)]),
        )]);
        let (providers, lost) = turn_providers(row.fields.get("tokensProviders"), false);
        assert_eq!((providers.len(), lost), (2, 0));
        assert_eq!(providers[0].provider, "a");
        assert_eq!(providers[0].requests, 3);
        assert_eq!(providers[0].input, Some(10));
        assert_eq!(providers[1].provider, "b");
    }

    #[test]
    fn provider_cells_that_are_not_shaped_are_counted_as_lost() {
        let row = row_with(vec![(
            "tokensProviders",
            JsonValue::Array(vec![
                JsonValue::String("nope".into()),
                entry("", "m", 1, 1, 1),
                entry("a", "m", 1, 1, 1),
            ]),
        )]);
        let (providers, lost) = turn_providers(row.fields.get("tokensProviders"), false);
        assert_eq!((providers.len(), lost), (1, 2));
        assert_eq!(providers[0].provider, "a");
        let bare = row_with(vec![]);
        assert!(
            turn_providers(bare.fields.get("tokensProviders"), false)
                .0
                .is_empty()
        );
    }
}

#[cfg(test)]
mod stale_window_tests {
    use super::ROUTING_REFRESH_STALE_SECS;
    use super::runtime_readings_stale;

    fn reading(
        window: &str,
        age_secs: u64,
        now: std::time::SystemTime,
    ) -> wefton_contracts::usage_records::QuotaReading {
        use wefton_contracts::usage_records as rec;
        rec::QuotaReading {
            quota: rec::QuotaIdentity {
                project_id: "p".into(),
                runtime_or_route_id: "rt".into(),
                opaque_source_id: "src".into(),
                pool: "pool".into(),
                window: window.into(),
                model_scope: None,
            },
            record_id: format!("{window}-{age_secs}"),
            sequence: 1,
            observed_at_utc: now - std::time::Duration::from_secs(age_secs),
            used_percent: None,
            remaining_percent: None,
            reset_at_utc: None,
            reset_semantics: rec::ResetSemantics::Unknown,
            quota_episode_id: String::new(),
            source_evidence: rec::UsageSourceEvidence {
                source_id: "src".into(),
                source_version: None,
                runtime_version: None,
                probed_at: None,
                evidence_refs: Vec::new(),
            },
            basis: None,
            completeness: rec::ReadingCompleteness::Complete,
            validity: rec::ReadingValidity::Valid,
            reason: None,
            history_incomplete: false,
        }
    }

    #[test]
    fn each_quota_window_s_own_age_counts() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        // One fresh window does not cover a stale sibling: the runtime
        // still refreshes so routing reads live numbers for both.
        assert!(runtime_readings_stale(
            &[
                reading("day", 60, now),
                reading("week", ROUTING_REFRESH_STALE_SECS + 1, now),
            ],
            now,
        ));
        assert!(!runtime_readings_stale(
            &[reading("day", 60, now), reading("week", 60, now)],
            now,
        ));
        assert!(!runtime_readings_stale(&[], now));
        // The newest reading of a window decides that window: an older
        // day reading does not stale a fresh one.
        assert!(!runtime_readings_stale(
            &[
                reading("day", ROUTING_REFRESH_STALE_SECS + 100, now),
                reading("day", 10, now),
            ],
            now,
        ));
    }
}

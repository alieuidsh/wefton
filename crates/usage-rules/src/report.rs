use crate::aggregate::{
    AggregateSums, KeyedRow, MeasuredRow, MoneyAmount, TaskAllocation, group_sums, sum_rows,
    task_allocation,
};
use crate::read_parse::ParsedWindow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_check_records::{
    AlertDiff, AlertState, AlertWindowState, UsageAlert, WindowReset,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::local_time::{day_text, local_date};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupBy {
    Project,
    Agent,
    Task,
    Run,
    Turn,
    Runtime,
    Model,
    Provider,
    Day,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportQuery {
    pub project_id: String,
    pub from: Option<std::time::SystemTime>,
    pub to: Option<std::time::SystemTime>,
    pub group_by: crate::report::GroupBy,
    pub agent_id: Option<String>,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub cost_basis: Option<String>,
    pub offset: u64,
    pub limit: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservationCompleteness {
    Partial,
    Unknown,
    CompleteForDeclaredScope,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptObservation {
    pub contract_id: String,
    pub key: String,
    pub scope: String,
    pub kind: String,
    pub counts: crate::aggregate::FieldCounts,
    pub money: Vec<crate::aggregate::MoneyAmount>,
    pub model: Option<String>,
    /// The provider that served this observation, when attributed.
    pub provider: Option<String>,
    /// The local day it was booked on, when it is not the receipt's own.
    pub day: Option<u64>,
    pub completeness: crate::report::ObservationCompleteness,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountingReceipt {
    pub project_id: String,
    pub attempt_id: String,
    pub agent_id: String,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    pub runtime: String,
    pub started_at: std::time::SystemTime,
    pub ended_at: Option<std::time::SystemTime>,
    pub revision: u64,
    pub contributors: Vec<String>,
    pub reasons: Vec<String>,
    pub observations: Vec<crate::report::ReceiptObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSet {
    pub receipts: Vec<crate::report::AccountingReceipt>,
    pub collection_started_at: Option<std::time::SystemTime>,
    pub retention_cutoff: Option<std::time::SystemTime>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptCounts {
    pub total: u64,
    pub observed: u64,
    pub partial: u64,
    pub unknown: u64,
    pub open: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRevision {
    pub attempt_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedTaskSums {
    pub attempts: u64,
    pub sums: crate::aggregate::AggregateSums,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountingReport {
    pub schema_version: u32,
    pub project_id: String,
    pub booking_basis: String,
    pub from: Option<std::time::SystemTime>,
    pub to: Option<std::time::SystemTime>,
    pub query_started_at: std::time::SystemTime,
    pub collection_started_at: Option<std::time::SystemTime>,
    pub retention_cutoff: Option<std::time::SystemTime>,
    pub collection_continuity: String,
    pub snapshot: String,
    pub revisions: Vec<crate::report::AttemptRevision>,
    pub attempts: crate::report::AttemptCounts,
    pub missing_reasons: std::collections::BTreeMap<String, u64>,
    pub diagnostics: Vec<String>,
    pub incomplete: bool,
    pub totals: crate::aggregate::AggregateSums,
    pub shared_tasks: crate::report::SharedTaskSums,
    pub excluded_scope_measurements: Vec<crate::report::ReceiptObservation>,
    pub group_by: crate::report::GroupBy,
    pub groups: Vec<crate::aggregate::AggregateGroup>,
    pub details: Vec<crate::report::AccountingReceipt>,
    pub next_offset: Option<u64>,
    pub contract_ids: Vec<String>,
    /// Per-group single token reason for the usage report renderer, computed
    /// over complete groups and therefore independent of detail pagination.
    pub group_token_reasons: std::collections::BTreeMap<String, String>,
    /// Per-group distinct token reasons, sorted: what the mixed code hides.
    /// The renderer names these for the numbers it cannot show, while the
    /// numbers it can show stay shown per group (per vendor when grouped
    /// by runtime).
    pub group_token_reason_sets: std::collections::BTreeMap<String, Vec<String>>,
}

const MAX_LIMIT: u64 = 1000;
const RESET_SHIFT: Duration = Duration::from_secs(600);
const CRITICAL_PERCENT: u32 = 90;
const ATTEMPT_SCOPE: &str = "attempt";
const ESTIMATE_ALIAS: &str = "cli-estimate";
const ESTIMATE_BASIS: &str = "cli_calculated_estimate";

fn refuse(reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.to_string()),
    );
    wefton_error(
        ErrorCode::InvalidInput,
        reason,
        &details,
        &held_value_registry(),
    )
}

/// The date on the person's clock.
fn day_label(at: SystemTime) -> String {
    let unix = match at.duration_since(UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_secs()).unwrap_or(i64::MAX / 2),
        Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX / 2) - 1,
    };
    local_date(unix)
}

fn group_key(
    query: &ReportQuery,
    receipt: &AccountingReceipt,
    model: Option<&str>,
    provider: Option<&str>,
) -> String {
    match query.group_by {
        GroupBy::Project => receipt.project_id.clone(),
        GroupBy::Agent => receipt.agent_id.clone(),
        GroupBy::Task => match allocation(receipt) {
            TaskAllocation::Task(t) => t,
            TaskAllocation::SharedTasks => "shared_tasks".to_string(),
            TaskAllocation::Unassigned => "unassigned".to_string(),
        },
        GroupBy::Run => receipt.run_id.as_deref().unwrap_or("unknown").to_string(),
        GroupBy::Turn => receipt.attempt_id.clone(),
        GroupBy::Runtime => receipt.runtime.clone(),
        GroupBy::Model => model.unwrap_or("unknown").to_string(),
        GroupBy::Provider => provider
            .or_else(|| {
                receipt
                    .observations
                    .iter()
                    .find_map(|known| known.provider.as_deref())
            })
            .unwrap_or("unknown")
            .to_string(),
        GroupBy::Day => day_label(receipt.started_at),
    }
}

fn allocation(receipt: &AccountingReceipt) -> TaskAllocation {
    task_allocation(receipt.task_id.as_deref(), &receipt.contributors)
}

/// Group key for one observation of a multi-observation receipt: the
/// caller names the observation's own model and provider, so each line
/// lands in its own group instead of all sharing the receipt's first.
/// An observation without a provider (the turn's unattributable rest)
/// lands under `unknown`, never under a neighbour's provider.
pub fn group_key_for_observation(
    query: &ReportQuery,
    receipt: &AccountingReceipt,
    model: Option<&str>,
    provider: Option<&str>,
    day: Option<u64>,
) -> String {
    if let (GroupBy::Day, Some(day)) = (&query.group_by, day) {
        return day_text(day);
    }
    if matches!(query.group_by, GroupBy::Provider) {
        return provider.unwrap_or("unknown").to_string();
    }
    group_key(query, receipt, model, provider)
}

/// Grouping key shared by the report builder and the command renderer so both
/// sides aggregate the same rows; wraps the internal `group_key`.
pub fn group_key_for(
    query: &ReportQuery,
    receipt: &AccountingReceipt,
    model: Option<&str>,
) -> String {
    group_key(query, receipt, model, None)
}

/// Stable token reason for a usage-report group whose members disagree: no
/// single member code is valid for the group, so the group renders this code
/// instead of joining member codes.
pub const MIXED_GROUP_TOKEN_REASON: &str = "usage_token_reasons_mixed";

/// Single stable token reason for one complete group, independent of detail
/// pagination: the one code every member carries, the mixed code when members
/// disagree, or `usage_field_not_known` when the group carries no reason.
pub fn group_token_reason(codes: &BTreeSet<String>) -> String {
    let mut distinct = codes.iter();
    match (distinct.next(), distinct.next()) {
        (Some(only), None) => only.clone(),
        (None, _) => "usage_field_not_known".to_string(),
        _ => MIXED_GROUP_TOKEN_REASON.to_string(),
    }
}

fn matches_query(receipt: &AccountingReceipt, query: &ReportQuery) -> bool {
    let same = |want: &Option<String>, have: Option<&str>| match want {
        Some(w) => have == Some(w.as_str()),
        None => true,
    };
    receipt.project_id == query.project_id
        && query.from.is_none_or(|f| receipt.started_at >= f)
        && query.to.is_none_or(|t| receipt.started_at < t)
        && same(&query.agent_id, Some(receipt.agent_id.as_str()))
        && same(&query.run_id, receipt.run_id.as_deref())
        && same(&query.runtime, Some(receipt.runtime.as_str()))
        && query.model.as_ref().is_none_or(|model| {
            receipt
                .observations
                .iter()
                .any(|obs| obs.model.as_ref() == Some(model))
        })
        && match &query.task_id {
            Some(t) => allocation(receipt) == TaskAllocation::Task(t.clone()),
            None => true,
        }
}

/// Select a whole attempt only when at least one of its own lines matches
/// the requested model. Keep just those lines for every subsequent view.
pub fn select_receipt(
    mut receipt: AccountingReceipt,
    query: &ReportQuery,
) -> Option<AccountingReceipt> {
    if !matches_query(&receipt, query) {
        return None;
    }
    if let Some(model) = &query.model {
        receipt
            .observations
            .retain(|obs| obs.model.as_ref() == Some(model));
    }
    Some(receipt)
}

fn measured(obs: &ReceiptObservation, basis: Option<&str>) -> MeasuredRow {
    MeasuredRow {
        counts: obs.counts.clone(),
        money: obs
            .money
            .iter()
            .filter(|m| basis.is_none_or(|b| m.basis == b))
            .cloned()
            .collect::<Vec<MoneyAmount>>(),
    }
}

pub fn build_report(
    input: &crate::report::ReceiptSet,
    query: &crate::report::ReportQuery,
    now: std::time::SystemTime,
) -> Result<crate::report::AccountingReport, wefton_foundation::core_error::WeftonError> {
    if query.limit == 0 || query.limit > MAX_LIMIT {
        return Err(refuse("accounting_page_invalid"));
    }
    if let (Some(from), Some(to)) = (query.from, query.to)
        && from >= to
    {
        return Err(refuse("accounting_interval_invalid"));
    }
    if let (Some(from), Some(cutoff)) = (query.from, input.retention_cutoff)
        && from < cutoff
    {
        return Err(refuse("accounting_history_expired"));
    }
    let basis = query.cost_basis.as_deref().map(|b| {
        if b == ESTIMATE_ALIAS {
            ESTIMATE_BASIS
        } else {
            b
        }
    });
    let mut shared_query = query.clone();
    shared_query.task_id = None;
    let mut shared_rows = Vec::new();
    let mut shared_attempts = 0u64;
    for receipt in input
        .receipts
        .iter()
        .filter(|r| matches_query(r, &shared_query))
    {
        if allocation(receipt) == TaskAllocation::SharedTasks {
            shared_attempts += 1;
            shared_rows.extend(
                receipt
                    .observations
                    .iter()
                    .filter(|o| {
                        o.scope == ATTEMPT_SCOPE
                            && query
                                .model
                                .as_ref()
                                .is_none_or(|m| o.model.as_ref() == Some(m))
                    })
                    .map(|o| measured(o, basis)),
            );
        }
    }
    let receipts: Vec<_> = input
        .receipts
        .iter()
        .cloned()
        .filter_map(|receipt| select_receipt(receipt, query))
        .collect();

    let mut attempts = AttemptCounts {
        total: 0,
        observed: 0,
        partial: 0,
        unknown: 0,
        open: 0,
    };
    let mut missing_reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut revisions = Vec::new();
    let mut kept: Vec<&AccountingReceipt> = Vec::new();
    let mut all_rows: Vec<KeyedRow> = Vec::new();
    let mut group_codes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut totals_rows: Vec<MeasuredRow> = Vec::new();
    let mut excluded = Vec::new();
    let mut contract_ids: BTreeSet<String> = BTreeSet::new();
    for receipt in &receipts {
        let selected = receipt.observations.iter();
        let (outside, usable): (Vec<_>, Vec<_>) = selected.partition(|o| o.scope != ATTEMPT_SCOPE);
        excluded.extend(outside.into_iter().cloned());
        let mut reasons: BTreeSet<String> = receipt.reasons.iter().cloned().collect();
        receipt
            .observations
            .iter()
            .for_each(|o| reasons.extend(o.reasons.iter().cloned()));
        let covered: Vec<_> = receipt
            .observations
            .iter()
            .filter(|o| o.scope == ATTEMPT_SCOPE)
            .collect();
        let observed = covered.iter().any(|o| {
            let c = &o.counts;
            c.input.is_some()
                || c.output.is_some()
                || c.cache_read.is_some()
                || c.cache_write.is_some()
                || c.total.is_some()
                || o.money.iter().any(|m| basis.is_none_or(|b| m.basis == b))
        });
        let unknown = !observed;
        let complete = covered
            .iter()
            .all(|o| o.completeness == ObservationCompleteness::CompleteForDeclaredScope);
        attempts.total += 1;
        if unknown {
            attempts.unknown += 1;
            reasons.insert("usage_unavailable".to_string());
        } else {
            attempts.observed += 1;
        }
        if !unknown && (!complete || !receipt.reasons.is_empty() || receipt.ended_at.is_none()) {
            attempts.partial += 1;
        }
        if receipt.ended_at.is_none() {
            attempts.open += 1;
            reasons.insert("attempt_open".to_string());
        }
        for reason in reasons {
            *missing_reasons.entry(reason).or_insert(0) += 1;
        }
        let mut rows: Vec<(String, MeasuredRow)> = usable
            .iter()
            .map(|o| {
                let (model, provider) = (o.model.as_deref(), o.provider.as_deref());
                (
                    group_key_for_observation(query, receipt, model, provider, o.day),
                    measured(o, basis),
                )
            })
            .collect();
        totals_rows.extend(rows.iter().map(|(_, row)| row.clone()));
        if rows.is_empty() {
            rows.push((
                group_key_for_observation(query, receipt, None, None, None),
                measured(&empty_observation(), basis),
            ));
        }
        for (key, row) in rows {
            group_codes
                .entry(key.clone())
                .or_default()
                .extend(receipt.reasons.iter().cloned());
            all_rows.push(KeyedRow {
                key,
                attempt_id: receipt.attempt_id.clone(),
                row,
            });
        }
        receipt.observations.iter().for_each(|o| {
            contract_ids.insert(o.contract_id.clone());
        });
        revisions.push(AttemptRevision {
            attempt_id: receipt.attempt_id.clone(),
            revision: receipt.revision,
        });
        kept.push(receipt);
    }
    let totals: AggregateSums = sum_rows(&totals_rows)?;
    let shared_sums = sum_rows(&shared_rows)?;
    let offset = usize::try_from(query.offset).unwrap_or(usize::MAX);
    let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
    let end = offset.saturating_add(limit);
    let details: Vec<AccountingReceipt> = kept
        .iter()
        .skip(offset)
        .take(limit)
        .map(|r| (*r).clone())
        .collect();
    let next_offset = if end < kept.len() {
        Some(end as u64)
    } else {
        None
    };
    let mut diagnostics = input.diagnostics.clone();
    if input.collection_started_at.is_none() {
        diagnostics.push("collection_not_started".to_string());
    }
    let incomplete =
        attempts.unknown + attempts.partial + attempts.open > 0 || !diagnostics.is_empty();
    Ok(AccountingReport {
        schema_version: 1,
        project_id: query.project_id.clone(),
        booking_basis: "attempt_start".to_string(),
        from: query.from,
        to: query.to,
        query_started_at: now,
        collection_started_at: input.collection_started_at,
        retention_cutoff: input.retention_cutoff,
        collection_continuity: "enable_disable_epochs_not_tracked".to_string(),
        snapshot: "individually_atomic_receipts".to_string(),
        revisions,
        incomplete,
        attempts,
        missing_reasons,
        diagnostics,
        totals,
        shared_tasks: SharedTaskSums {
            attempts: shared_attempts,
            sums: shared_sums,
        },
        excluded_scope_measurements: excluded,
        group_by: query.group_by.clone(),
        groups: group_sums(&all_rows)?,
        details,
        next_offset,
        contract_ids: contract_ids.into_iter().collect(),
        group_token_reasons: group_codes
            .iter()
            .map(|(key, codes)| (key.clone(), group_token_reason(codes)))
            .collect(),
        group_token_reason_sets: group_codes
            .iter()
            .map(|(key, codes)| (key.clone(), codes.iter().cloned().collect()))
            .collect(),
    })
}

fn empty_observation() -> ReceiptObservation {
    ReceiptObservation {
        contract_id: String::new(),
        key: String::new(),
        scope: String::new(),
        kind: String::new(),
        counts: crate::aggregate::FieldCounts {
            input: None,
            output: None,
            cache_read: None,
            cache_write: None,
            total: None,
            requests: None,
            reasoning: None,
            estimated_input: false,
            estimated_output: false,
            estimated_cache_read: false,
            estimated_cache_write: false,
            estimated_total: false,
            estimated_requests: false,
            estimated_reasoning: false,
        },
        money: Vec::new(),
        model: None,
        provider: None,
        day: None,
        completeness: ObservationCompleteness::Unknown,
        reasons: Vec::new(),
    }
}

pub fn default_alert_step() -> u32 {
    10
}

fn window_key(row: &ParsedWindow) -> String {
    format!("{}|{}|{}", row.runtime, row.pool, row.window)
}

pub fn default_weekly_alert_step() -> u32 {
    5
}

pub fn alert_step_for(
    window: &str,
    settings: &crate::pacing_settings::UsageSettings,
    override_step: Option<u32>,
) -> u32 {
    override_step.unwrap_or(if window == "weekly" {
        settings.weekly_step_percent
    } else {
        settings.step_percent
    })
}

pub fn diff_usage(
    rows: &[crate::read_parse::ParsedWindow],
    state: &wefton_contracts::usage_check_records::AlertState,
    settings: &crate::pacing_settings::UsageSettings,
    override_step: Option<u32>,
) -> wefton_contracts::usage_check_records::AlertDiff {
    let mut windows: BTreeMap<String, AlertWindowState> = BTreeMap::new();
    let mut alerts = Vec::new();
    let mut resets = Vec::new();
    for row in rows {
        let step = alert_step_for(&row.window, settings, override_step);
        let key = window_key(row);
        let mut last = 0u32;
        let stepf = f64::from(step);
        let reached = (row.used_percent / stepf).floor() * stepf;
        let reached = if !reached.is_nan() {
            reached.clamp(0.0, 100.0) as u32
        } else {
            0
        };
        if let Some(before) = windows.get(&key).or_else(|| state.windows.get(&key)) {
            let elapsed = row.resets_at.duration_since(before.resets_at).ok();
            let lower = row.used_percent < before.used_percent;
            let new_reset = match row.window.as_str() {
                "weekly" => elapsed.is_some_and(|d| d >= Duration::from_secs(84 * 60 * 60)),
                "five_hour" => elapsed.is_some_and(|d| d >= Duration::from_secs(150 * 60)),
                _ => elapsed.is_some_and(|d| d > RESET_SHIFT),
            };
            last = if lower || new_reset { 0 } else { before.step };
            let was_used = before.used_percent > 0.0 || before.step > 0;
            let later = elapsed.is_some_and(|d| d > RESET_SHIFT);
            if was_used && (later || row.used_percent < before.used_percent) {
                resets.push(WindowReset {
                    runtime: row.runtime.clone(),
                    pool: row.pool.clone(),
                    window: row.window.clone(),
                    resets_at: row.resets_at,
                });
            }
        }
        if step > 0 && reached >= step && reached > last {
            for crossed in ((last / step + 1) * step..=reached).step_by(step as usize) {
                alerts.push(UsageAlert {
                    runtime: row.runtime.clone(),
                    pool: row.pool.clone(),
                    window: row.window.clone(),
                    step: crossed,
                    used_percent: row.used_percent,
                    remaining_percent: row.remaining_percent,
                    resets_at: row.resets_at,
                    critical: crossed >= CRITICAL_PERCENT,
                    skipped: Vec::new(),
                });
            }
            last = reached;
        }
        windows.insert(
            key,
            AlertWindowState {
                resets_at: row.resets_at,
                used_percent: row.used_percent,
                step: last,
            },
        );
    }
    AlertDiff {
        alerts,
        resets,
        state: AlertState {
            version: 1,
            windows,
        },
    }
}

pub fn prune_removed(
    state: &wefton_contracts::usage_check_records::AlertState,
    removed_runtimes: &[String],
) -> wefton_contracts::usage_check_records::AlertState {
    let windows = state
        .windows
        .iter()
        .filter(|(key, _)| {
            let runtime = key.split('|').next().unwrap_or("");
            !removed_runtimes.iter().any(|r| r == runtime)
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    AlertState {
        version: state.version,
        windows,
    }
}

pub fn check_exit_code(storage_pending: bool, new_alerts: bool, query_failed: bool) -> i32 {
    if storage_pending {
        1
    } else if new_alerts {
        3
    } else {
        i32::from(query_failed)
    }
}

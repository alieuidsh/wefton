#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerPurposeFilter {
    Production,
    Evaluation,
    OptimizationReview,
    Historical,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerQuery {
    pub project_id: String,
    pub task: Option<String>,
    pub batch: Option<String>,
    pub purpose: crate::review::ledger_query::LedgerPurposeFilter,
    pub orphan_findings: bool,
    pub archived: bool,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
    pub json: bool,
    pub actor: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LedgerStats {
    pub reviewed_tasks: u64,
    pub initial_pass: u64,
    pub first_pass_review_rate: Option<f64>,
    pub avg_rework_rounds: Option<f64>,
    pub escalations: u64,
    pub small_sample: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueryPage {
    pub schema_version: u32,
    pub rows: Vec<crate::review::ledger::LedgerEvent>,
    pub stats: crate::review::ledger_query::LedgerStats,
    pub next_cursor: Option<String>,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LedgerQueryOutcome {
    Page(crate::review::ledger_query::QueryPage),
    Pending { query_id: String, cursor: String },
}

/// User-facing pagination cursor prefix. Cursors are short-lived page
/// tokens, so only this prefix is accepted.
pub const CURSOR_PREFIX: &str = "ledger:";

fn purpose_matches(
    filter: &crate::review::ledger_query::LedgerPurposeFilter,
    purpose: &crate::review::ledger::ReviewPurpose,
) -> bool {
    use crate::review::ledger::ReviewPurpose;
    use crate::review::ledger_query::LedgerPurposeFilter;
    matches!(
        (filter, purpose),
        (LedgerPurposeFilter::All, _)
            | (LedgerPurposeFilter::Production, ReviewPurpose::Production)
            | (LedgerPurposeFilter::Evaluation, ReviewPurpose::Evaluation)
            | (
                LedgerPurposeFilter::OptimizationReview,
                ReviewPurpose::OptimizationReview
            )
            | (LedgerPurposeFilter::Historical, ReviewPurpose::Historical)
    )
}

fn stats_of(
    rows: &[crate::review::ledger::LedgerEvent],
) -> crate::review::ledger_query::LedgerStats {
    use std::collections::{BTreeMap, BTreeSet};
    let tasks: BTreeSet<&str> = rows
        .iter()
        .filter_map(|event| event.task_id.as_deref())
        .collect();
    let reviewed_tasks = tasks.len() as u64;
    let mut max_round: BTreeMap<&str, u32> = BTreeMap::new();
    // Distinct tasks with a round-zero pass: counting every pass event could
    // exceed the reviewed-task count and report a rate above 100%.
    let mut initial_tasks: BTreeSet<&str> = BTreeSet::new();
    let mut escalations = 0u64;
    for event in rows {
        if event.audit_of.is_some() {
            escalations += 1;
        }
        let Some(task) = event.task_id.as_deref() else {
            continue;
        };
        max_round
            .entry(task)
            .and_modify(|round| *round = (*round).max(event.round))
            .or_insert(event.round);
        if event.round == 0
            && matches!(
                event.verdict,
                wefton_review_rules::review_directives::Verdict::Pass
            )
        {
            initial_tasks.insert(task);
        }
    }
    let initial_pass = initial_tasks.len() as u64;
    let avg_rework_rounds = if max_round.is_empty() {
        None
    } else {
        let total: u64 = max_round.values().map(|round| u64::from(*round)).sum();
        Some(total as f64 / max_round.len() as f64)
    };
    crate::review::ledger_query::LedgerStats {
        reviewed_tasks,
        initial_pass,
        first_pass_review_rate: if reviewed_tasks == 0 {
            None
        } else {
            Some(initial_pass as f64 / reviewed_tasks as f64)
        },
        avg_rework_rounds,
        escalations,
        small_sample: reviewed_tasks < small_sample_threshold(),
    }
}

pub fn query(
    input: &crate::review::ledger_query::LedgerQuery,
    _now: std::time::SystemTime,
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<
    crate::review::ledger_query::LedgerQueryOutcome,
    wefton_foundation::core_error::WeftonError,
> {
    if input.project_id.trim().is_empty() {
        return Err(crate::review_record::support::refuse(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "ledger project is required",
            "invalid_project",
        ));
    }
    if input
        .limit
        .is_some_and(|limit| !(1..=1000).contains(&limit))
    {
        return Err(crate::review_record::support::refuse(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "ledger page limit must be between 1 and 1000",
            "invalid_limit",
        ));
    }
    if input.archived {
        return Err(crate::review_record::support::refuse(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "archived ledger pages are not supported in this release",
            "ledger_archive_not_in_first_release",
        ));
    }
    if input.orphan_findings {
        return Err(crate::review_record::support::refuse(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "orphan findings are not supported in this release",
            "ledger_orphans_not_in_first_release",
        ));
    }
    if input.cursor.as_deref().is_some_and(|cursor| {
        cursor.is_empty() || !cursor.starts_with(CURSOR_PREFIX) || cursor.len() > 256
    }) {
        return Err(crate::review_record::support::refuse(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "invalid ledger cursor",
            "invalid_cursor",
        ));
    }
    let after = input
        .cursor
        .as_deref()
        .and_then(|cursor| cursor.strip_prefix(CURSOR_PREFIX));
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    // Live verdicts land in `quality-events`; `quality_events` is the older
    // spelling kept by `ledger::commit`. Both are read, deduplicated by id.
    for collection in [
        crate::review::ledger::QUALITY_EVENTS_COLLECTION,
        "quality-events",
    ] {
        for row in store.list(collection, &|_| true)? {
            let project = match row.fields.get("project_id") {
                Some(wefton_foundation::core_error::JsonValue::String(project)) => project,
                _ => continue,
            };
            if project != &input.project_id {
                continue;
            }
            if !seen.insert(row.id.clone()) {
                continue;
            }
            rows.push(crate::review::ledger::decode_ledger_event(&row)?);
        }
    }
    rows.retain(|event| {
        input
            .task
            .as_deref()
            .is_none_or(|task| event.task_id.as_deref().is_some_and(|value| value == task))
            && input
                .batch
                .as_deref()
                .is_none_or(|batch| event.batch.as_deref().is_some_and(|value| value == batch))
            && purpose_matches(&input.purpose, &event.purpose)
    });
    rows.sort_by(|a, b| {
        (a.date, &a.event_id)
            .partial_cmp(&(b.date, &b.event_id))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let stats = stats_of(&rows);
    if let Some(after) = after {
        let position = rows.iter().position(|event| event.event_id == after);
        let Some(position) = position else {
            return Err(crate::review_record::support::refuse(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "invalid ledger cursor",
                "invalid_cursor",
            ));
        };
        rows.drain(..=position);
    }
    let limit = usize::try_from(input.limit.unwrap_or(default_page_limit())).unwrap_or(usize::MAX);
    let next_cursor = if rows.len() > limit {
        rows.get(limit - 1)
            .map(|event| format!("{CURSOR_PREFIX}{}", event.event_id))
    } else {
        None
    };
    rows.truncate(limit);
    Ok(crate::review::ledger_query::LedgerQueryOutcome::Page(
        crate::review::ledger_query::QueryPage {
            schema_version: 1,
            rows,
            stats,
            next_cursor,
            archived: false,
        },
    ))
}

/// Render a query page as JSON for CLI output.
pub fn page_json(
    page: &crate::review::ledger_query::QueryPage,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let rows: Vec<JsonValue> = page
        .rows
        .iter()
        .map(|event| JsonValue::Object(crate::review::ledger::encode_ledger_event(event)))
        .collect();
    let rate = |value: Option<f64>| match value {
        Some(value) if value.is_finite() => JsonValue::Number(JsonNumber::Float(value)),
        _ => JsonValue::Null,
    };
    JsonValue::Object(
        [
            (
                "schema_version".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(page.schema_version))),
            ),
            ("rows".to_string(), JsonValue::Array(rows)),
            (
                "stats".to_string(),
                JsonValue::Object(
                    [
                        (
                            "reviewed_tasks".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(page.stats.reviewed_tasks)),
                        ),
                        (
                            "initial_pass".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(page.stats.initial_pass)),
                        ),
                        (
                            "first_pass_review_rate".to_string(),
                            rate(page.stats.first_pass_review_rate),
                        ),
                        (
                            "avg_rework_rounds".to_string(),
                            rate(page.stats.avg_rework_rounds),
                        ),
                        (
                            "escalations".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(page.stats.escalations)),
                        ),
                        (
                            "small_sample".to_string(),
                            JsonValue::Bool(page.stats.small_sample),
                        ),
                    ]
                    .into(),
                ),
            ),
            (
                "next_cursor".to_string(),
                page.next_cursor
                    .as_deref()
                    .map_or(JsonValue::Null, |cursor| {
                        JsonValue::String(cursor.to_string())
                    }),
            ),
            ("archived".to_string(), JsonValue::Bool(page.archived)),
        ]
        .into(),
    )
}

pub fn default_page_limit() -> u32 {
    100
}

pub fn max_page_limit() -> u32 {
    1000
}

pub fn small_sample_threshold() -> u64 {
    20
}

pub fn first_page_deadline_ms() -> u64 {
    5000
}

pub fn hot_retention_months() -> u32 {
    24
}

#[derive(Clone)]
pub struct UsageViews {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _unused: std::sync::Arc<dyn wefton_feature_ports::usage_notice::UnusedSource>,
    _sources: std::sync::Arc<crate::pool_sources::PoolSources>,
}

pub fn usage_views(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _unused: std::sync::Arc<dyn wefton_feature_ports::usage_notice::UnusedSource>,
    _sources: std::sync::Arc<crate::pool_sources::PoolSources>,
) -> crate::status_tokens::UsageViews {
    UsageViews {
        _state,
        _agents,
        _plugins,
        _unused,
        _sources,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOffReason {
    Off,
    NoSandbox,
    NoLogin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSchedule {
    pub check_minutes: u64,
    pub reason: Option<crate::status_tokens::CheckOffReason>,
    pub runtime: Option<String>,
    pub last_check_at: Option<std::time::SystemTime>,
    pub next_due_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnCounts {
    pub hours: Vec<u64>,
    pub per_runtime: std::collections::BTreeMap<String, std::collections::BTreeMap<String, u64>>,
    pub per_agent:
        Vec<std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExhaustedRuntime {
    pub runtime: String,
    pub pool: String,
    pub agent_id: String,
    pub agent_name: String,
    pub measured_at: std::time::SystemTime,
    pub resets_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePathState {
    pub path: String,
    pub local: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimatedSourceSet {
    pub pool: String,
    pub source_count: u64,
    pub sources: Vec<crate::status_tokens::SourcePathState>,
    pub warnings: Vec<wefton_usage_rules::estimate::SourceWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleReminderStatus {
    pub idle_reminder: wefton_usage_rules::pacing_settings::IdleReminderSettings,
    pub last_reminder_at: Option<std::time::SystemTime>,
    pub last_reminder_runtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageStatusView {
    pub checked_at: Option<std::time::SystemTime>,
    pub check: crate::status_tokens::CheckSchedule,
    pub rows: Vec<wefton_contracts::usage_records::QuotaReading>,
    pub estimated_pools: Vec<wefton_usage_rules::estimate::EstimatedRow>,
    pub estimated_sources: Vec<crate::status_tokens::EstimatedSourceSet>,
    pub exhausted: Vec<crate::status_tokens::ExhaustedRuntime>,
    pub runtimes: Vec<wefton_contracts::usage_check_records::RuntimeCheckState>,
    pub wefton_turns: crate::status_tokens::TurnCounts,
    pub usage_attribution: Vec<wefton_usage_rules::aggregate::WindowAttribution>,
    pub idle_reminder: crate::status_tokens::IdleReminderStatus,
    pub note: String,
    pub unused: Option<Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>>,
}

pub fn usage_status(
    views: &crate::status_tokens::UsageViews,
    project_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<crate::status_tokens::UsageStatusView, wefton_foundation::core_error::WeftonError> {
    authorize_usage(views._agents.as_ref(), project_id, actor)?;
    let snapshots =
        read_project_snapshots(&views._state, views._agents.as_ref(), project_id, None)?;
    let rows = status_rows(&snapshots, now);
    let zone = wefton_usage_rules::present::DisplayZone {
        name: "UTC".into(),
        source: wefton_usage_rules::present::ZoneSource::UtcFallback,
        offset_minutes: None,
    };
    let note = rows
        .iter()
        .take(128)
        .filter_map(|row| {
            wefton_usage_rules::present::quota_row_line("usage", &row.reading, now, &zone).ok()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let last_check_at = snapshots.iter().map(|s| s.observed_at_utc).max();
    let check_minutes = snapshots
        .first()
        .map(|s| s.effective_check_minutes)
        .filter(|m| *m > 0)
        .unwrap_or(30);
    let next_due_at = last_check_at.and_then(|last| {
        last.checked_add(std::time::Duration::from_secs(
            check_minutes.saturating_mul(60),
        ))
    });
    let exhausted = rows
        .iter()
        .filter(|row| row.reading.remaining_percent == Some(0.0))
        .take(1024)
        .map(|row| ExhaustedRuntime {
            runtime: row.reading.quota.runtime_or_route_id.clone(),
            pool: row.reading.quota.pool.clone(),
            agent_id: String::new(),
            agent_name: String::new(),
            measured_at: row.reading.observed_at_utc,
            resets_at: row.reading.reset_at_utc,
        })
        .collect();
    Ok(UsageStatusView {
        checked_at: Some(last_check_at.unwrap_or(now)),
        check: CheckSchedule {
            check_minutes,
            reason: None,
            runtime: None,
            last_check_at,
            next_due_at,
        },
        rows: rows.into_iter().map(|row| row.reading).collect(),
        estimated_pools: Vec::new(),
        estimated_sources: Vec::new(),
        exhausted,
        runtimes: Vec::new(),
        wefton_turns: TurnCounts {
            hours: Vec::new(),
            per_runtime: std::collections::BTreeMap::new(),
            per_agent: Vec::new(),
        },
        usage_attribution: Vec::new(),
        idle_reminder: IdleReminderStatus {
            idle_reminder: wefton_usage_rules::pacing_settings::idle_reminder_defaults(),
            last_reminder_at: None,
            last_reminder_runtime: None,
        },
        note,
        unused: None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusRowSource {
    Live,
    Cache,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatusRow {
    pub reading: wefton_contracts::usage_records::QuotaReading,
    pub source: crate::status_tokens::StatusRowSource,
    pub cache_age_secs: Option<u64>,
}

/// One row per configured pool/window: live readings first, last-good cache
/// only when the latest attempt failed (or no live reading exists), and a
/// synthetic `not known` row for pools with neither. Bounded to 1024 rows.
pub(crate) fn status_rows(
    snapshots: &[wefton_contracts::usage_records::UsageReadSnapshot],
    now: std::time::SystemTime,
) -> Vec<crate::status_tokens::StatusRow> {
    use std::collections::BTreeMap;
    use wefton_contracts::usage_records::{
        QuotaIdentity, QuotaReading, ReadingCompleteness, ReadingValidity, ResetSemantics,
        UsageSourceEvidence,
    };
    type RowKey = (String, String, String, String, String, String);
    let key_of = |q: &QuotaIdentity| -> RowKey {
        (
            q.project_id.clone(),
            q.runtime_or_route_id.clone(),
            q.opaque_source_id.clone(),
            q.pool.clone(),
            q.window.clone(),
            q.model_scope.clone().unwrap_or_default(),
        )
    };
    let mut best: BTreeMap<RowKey, crate::status_tokens::StatusRow> = BTreeMap::new();
    let mut offer =
        |reading: QuotaReading, source: StatusRowSource, checked: std::time::SystemTime| {
            let key = key_of(&reading.quota);
            let replaces = match best.get(&key) {
                None => true,
                Some(existing) => {
                    (reading.observed_at_utc, reading.sequence)
                        >= (existing.reading.observed_at_utc, existing.reading.sequence)
                }
            };
            if replaces {
                let cache_age_secs = if source == StatusRowSource::Cache {
                    checked
                        .duration_since(reading.observed_at_utc)
                        .ok()
                        .map(|age| age.as_secs())
                } else {
                    None
                };
                best.insert(
                    key,
                    crate::status_tokens::StatusRow {
                        reading,
                        source,
                        cache_age_secs,
                    },
                );
            }
        };
    for snapshot in snapshots {
        let failed = snapshot.health.latest_attempt.status
            == wefton_contracts::usage_records::ReadAttemptStatus::Failed;
        // For historical bindings, cache age is the interval between the
        // last good reading and the last check. Age relative to now is
        // reported separately for all readings.
        let runtime = &snapshot.binding.runtime_or_route_id;
        let current_pool =
            snapshot.binding.configured && wefton_usage_rules::default_pools::has_defaults(runtime);
        let (windows, checked) = if snapshot.binding.configured {
            (wefton_usage_rules::default_pools::windows(runtime), now)
        } else {
            (&[][..], snapshot.observed_at_utc)
        };
        let mut seen = Vec::new();
        let mut any = false;
        for reading in snapshot.readings.iter().chain(&snapshot.last_good_readings) {
            if current_pool
                && (reading.reset_at_utc.is_some_and(|t| t <= now) || reading.observed_at_utc > now)
            {
                continue;
            }
            let current = snapshot
                .readings
                .iter()
                .any(|r| r.record_id == reading.record_id);
            let cached = failed
                || (!current && !snapshot.readings.is_empty())
                || crate::read_state::reading_validity(
                    reading,
                    &snapshot.health,
                    snapshot.effective_check_minutes,
                    now,
                ) == ReadingValidity::Stale;
            offer(
                reading.clone(),
                if cached {
                    StatusRowSource::Cache
                } else {
                    StatusRowSource::Live
                },
                checked,
            );
            seen.push(reading.quota.window.as_str());
            any = true;
        }
        let missing: Vec<_> = windows
            .iter()
            .filter(|w| !seen.contains(w))
            .copied()
            .collect();
        if !any || !missing.is_empty() {
            let mut associations = snapshot.binding.pool_model_associations.clone();
            if associations.is_empty() {
                associations.push(wefton_contracts::usage_records::PoolModelAssociation {
                    pool: String::new(),
                    model_scope: None,
                });
            }
            let missing = if missing.is_empty() {
                vec![if runtime == "openai.codex" {
                    "unknown"
                } else {
                    ""
                }]
            } else {
                missing
            };
            for association in associations {
                for window in &missing {
                    offer(
                        QuotaReading {
                            quota: QuotaIdentity {
                                project_id: snapshot.binding.project_id.clone(),
                                runtime_or_route_id: snapshot.binding.runtime_or_route_id.clone(),
                                opaque_source_id: snapshot.binding.opaque_source_binding.clone(),
                                pool: association.pool.clone(),
                                window: (*window).into(),
                                model_scope: association.model_scope.clone(),
                            },
                            record_id: String::new(),
                            sequence: 0,
                            observed_at_utc: snapshot.observed_at_utc,
                            used_percent: None,
                            remaining_percent: None,
                            reset_at_utc: None,
                            reset_semantics: ResetSemantics::Unknown,
                            quota_episode_id: String::new(),
                            source_evidence: UsageSourceEvidence {
                                source_id: snapshot.binding.opaque_source_binding.clone(),
                                source_version: None,
                                runtime_version: None,
                                probed_at: Some(snapshot.observed_at_utc),
                                evidence_refs: Vec::new(),
                            },
                            basis: None,
                            completeness: ReadingCompleteness::Unknown,
                            validity: ReadingValidity::Unknown,
                            reason: Some("usage_field_not_known".into()),
                            history_incomplete: false,
                        },
                        StatusRowSource::Unknown,
                        checked,
                    );
                }
            }
        }
    }
    let mut rows: Vec<_> = best.into_values().collect();
    rows.truncate(1024);
    rows
}

pub(crate) fn read_project_snapshots(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: &str,
    runtime: Option<&str>,
) -> Result<
    Vec<wefton_contracts::usage_records::UsageReadSnapshot>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_feature_ports::usage_reading::UsageRead;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let reads = crate::read_state::read_state(state.clone());
    let bindings = agents.bindings(project_id)?;
    for binding in &bindings {
        if binding.project_id != project_id {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "usage binding belongs to another project / 用量繫結屬於另一個專案".into(),
                details: std::collections::BTreeMap::new(),
            });
        }
    }
    crate::read_inventory::display_bindings(&bindings)
        .iter()
        .filter(|binding| runtime.is_none_or(|id| binding.runtime_or_route_id == id))
        .map(|binding| reads.snapshot(binding))
        .collect()
}

pub(crate) fn authorize_usage(
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: &str,
    actor: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if let Some(agent) = actor.strip_prefix("agent:") {
        let leader = agents.current_leader(project_id)?;
        if agent.is_empty() || leader.as_deref() != Some(agent) {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "only the leader of the project or a human may run usage (reason: usage_actor_refused)".into(),
                details: std::collections::BTreeMap::from([("reason".into(), JsonValue::String("usage_actor_refused".into()))]),
            });
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenCapability {
    Reports,
    WhenRuntimeReports,
    NotReportedByTransport,
}

pub fn token_capability(
    transport: &wefton_foundation::core_error::JsonValue,
) -> crate::status_tokens::TokenCapability {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let JsonValue::Object(transport) = transport else {
        return TokenCapability::NotReportedByTransport;
    };
    let Some(JsonValue::String(driver)) = transport.get("driver") else {
        return TokenCapability::NotReportedByTransport;
    };
    if driver == "native-rpc" {
        return TokenCapability::Reports;
    }
    if driver == "structured-cli"
        && let Some(JsonValue::Object(output)) = transport.get("output")
    {
        let truthy = match output.get("usage_field") {
            None | Some(JsonValue::Null | JsonValue::Bool(false)) => false,
            Some(JsonValue::Number(JsonNumber::Signed(n))) => *n != 0,
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n != 0,
            Some(JsonValue::Number(JsonNumber::Float(n))) => *n != 0.0 && !n.is_nan(),
            Some(JsonValue::String(s)) => !s.is_empty(),
            Some(_) => true,
        };
        if truthy {
            return TokenCapability::WhenRuntimeReports;
        }
    }
    TokenCapability::NotReportedByTransport
}

//! READ NOW: one fresh reading of a vendor's pools, bounded, else unknown.
//!
//! The stable entry for "read this vendor now, wait at most N seconds":
//! turn dispatch calls it after a turn that failed in an unknown way,
//! `usage` calls it when a read is due. It records what it asked like
//! any other read, never waits past its bound, and never fails: when
//! the reader gives nothing in time, the answer is unknown with the
//! cause and the best stored snapshot.
use std::time::{Duration, SystemTime};
use wefton_contracts::usage_records::{UsageBinding, UsageReadSnapshot};
use wefton_foundation::core_error::JsonValue;

/// One pool window read just now.
#[derive(Debug, Clone, PartialEq)]
pub struct FreshWindow {
    pub pool: String,
    pub window: String,
    pub used_percent: f64,
    pub remaining_percent: f64,
    pub resets_at: SystemTime,
    pub model_scope: Option<String>,
}

/// A fresh reading, or unknown with the cause. The snapshot is always
/// the best stored answer: fresh after a read, the last stored one
/// otherwise. An empty window list with `Fresh` means the account was
/// read and holds nothing (for example an unlimited entitlement).
/// Readings without a percent and reset stay out of `windows`;
/// the snapshot keeps them.
#[derive(Debug, Clone)]
pub enum FreshRead {
    Fresh {
        windows: Vec<FreshWindow>,
        observed_at: SystemTime,
        snapshot: UsageReadSnapshot,
    },
    Unknown {
        cause: String,
        snapshot: UsageReadSnapshot,
    },
}

impl FreshRead {
    /// The best stored snapshot, fresh or last stored.
    pub fn snapshot(&self) -> &UsageReadSnapshot {
        match self {
            FreshRead::Fresh { snapshot, .. } => snapshot,
            FreshRead::Unknown { snapshot, .. } => snapshot,
        }
    }

    /// Whether the reader answered just now.
    pub fn is_fresh(&self) -> bool {
        matches!(self, FreshRead::Fresh { .. })
    }
}

/// Read this vendor's pools fresh, waiting at most `max` (clamped to
/// 1..=45 seconds, the launcher's bound), else unknown. Always asks,
/// even inside a retry pause: the caller decided freshness matters.
pub fn read_now(
    query: &crate::read_query::ReadQuery,
    binding: &UsageBinding,
    family: &wefton_usage_rules::read_parse::SourceFamily,
    max: Duration,
    now: SystemTime,
) -> FreshRead {
    let max = max.clamp(Duration::from_secs(1), Duration::from_secs(45));
    match crate::read_query::collect_binding_with_timeout(query, binding, family, max, now) {
        Ok(snapshot) => {
            let windows = snapshot
                .readings
                .iter()
                .filter_map(|reading| {
                    Some(FreshWindow {
                        pool: reading.quota.pool.clone(),
                        window: reading.quota.window.clone(),
                        used_percent: reading.used_percent?,
                        remaining_percent: reading.remaining_percent?,
                        resets_at: reading.reset_at_utc?,
                        model_scope: reading.quota.model_scope.clone(),
                    })
                })
                .collect();
            FreshRead::Fresh {
                windows,
                observed_at: now,
                snapshot,
            }
        }
        Err(error) => {
            let cause = match error
                .details
                .get("cause")
                .or_else(|| error.details.get("reason"))
            {
                Some(JsonValue::String(code)) => code.clone(),
                _ => "usage_read_failed".to_string(),
            };
            let snapshot = stored_snapshot(query, binding, now);
            FreshRead::Unknown { cause, snapshot }
        }
    }
}

fn stored_snapshot(
    query: &crate::read_query::ReadQuery,
    binding: &UsageBinding,
    now: SystemTime,
) -> UsageReadSnapshot {
    use wefton_feature_ports::usage_reading::UsageRead;
    query
        .stored()
        .snapshot(binding)
        .unwrap_or_else(|_| crate::read_state::empty_snapshot(binding, now))
}

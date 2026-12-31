//! Per-repository immutable code index generations.
//!
//! Layout under `<data>/index/<repo-id>/`:
//! - `base-<commit>.db`: immutable base generation for an integration-branch commit.
//! - `space-<space-id>-<commit>.db`: immutable per-space overlay holding changed paths + tombstones.
//! - `CURRENT` / `CURRENT-<space-id>`: atomic JSON pointer files referencing live generations.
//! - `.lock`: exclusive OS file lock, with legacy migration serialized by `.lock-migrate`.
//! - `.leases/`: active reader lease files protecting live reads during prune.

pub mod agent_query;
pub mod bounds;
pub mod builder;
#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/it/bwrap_probe.rs"]
mod bwrap_probe;
#[cfg(all(test, windows))]
#[path = "../tests/it/bwrap_skip.rs"]
mod bwrap_skip;
pub mod exclusions;
#[cfg(target_os = "linux")]
pub mod exposure;
pub mod generations;
pub mod git_objects;
mod graph_view;
pub mod incremental;
mod incremental_patch;
mod kept_index;
pub mod lifecycle;
pub mod lock_lease;
mod module_path;
pub mod notice;
pub mod overlay;
pub mod parser_child;
mod private_fs;
pub mod query;
mod query_complete;
pub mod query_cursor;
mod query_edges;
mod query_exec;
pub mod query_live;
mod query_pack;
mod query_partial;
pub mod query_structure;
mod query_view;
mod query_walk;
pub mod reader;
pub mod savings;
pub mod savings_drivers;
pub mod savings_report;
pub mod schema;
#[cfg(test)]
#[path = "../tests/it/scratch.rs"]
mod scratch;
pub mod structure;
pub mod text_layer;
pub mod ts_extractor;
pub mod ts_imports;
pub mod ts_queries;

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Construct a bilingual (EN + zh-TW) structured error with a stable machine reason code.
pub fn bilingual_error(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

/// Construct a bilingual error with additional structured detail fields.
pub fn bilingual_error_with_details(
    code: ErrorCode,
    reason: &str,
    en: &str,
    zh: &str,
    extra: BTreeMap<String, JsonValue>,
) -> WeftonError {
    let mut details = extra;
    details.insert("reason".into(), JsonValue::String(reason.into()));
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details,
    }
}

/// Current UTC epoch milliseconds.
pub(crate) fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

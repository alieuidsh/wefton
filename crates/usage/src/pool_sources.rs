use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AdvisoryLock, InsertRecord, LockOptions, StorePort, StoredRecord};
use wefton_usage_rules::estimate::SourceReading;

mod json_text;

const SETTINGS_COLLECTION: &str = "usage_pool_sources";
const SETTINGS_ID: &str = "machine";
const LOCK_FILE: &str = "usage-pool-sources.lock";

#[derive(Clone)]
pub struct PoolSources {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _agents: Option<std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>>,
}

impl PoolSources {
    pub fn with_agents(
        mut self,
        agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    ) -> Self {
        self._agents = Some(agents);
        self
    }
}

pub fn pool_sources(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
) -> crate::pool_sources::PoolSources {
    PoolSources {
        _state: state,
        _filesystem: filesystem,
        _agents: None,
    }
}

fn lock_options() -> LockOptions {
    LockOptions {
        timeout: Duration::from_secs(10),
        stale_after: Duration::from_secs(5),
    }
}

/// A sitting leader of any project (pool sources are machine-global).
/// Without an agents service, or with no live lease anywhere, only a person
/// passes.
fn live_leader_ids(sources: &PoolSources) -> Vec<String> {
    #[allow(unused_imports)]
    use wefton_feature_ports::agents::AgentService;
    let Some(agents) = sources._agents.as_deref() else {
        return Vec::new();
    };
    let Ok(projects) = sources._state.store().list("projects", &|_| true) else {
        return Vec::new();
    };
    projects
        .into_iter()
        .filter_map(|project| agents.current_leader(&project.id).ok().flatten())
        .collect()
}

fn b5_gate(sources: &PoolSources, actor: &str, action: &str) -> Result<(), WeftonError> {
    if wefton_policy_rules::lead::may_lead_any(actor, &live_leader_ids(sources)) {
        Ok(())
    } else {
        Err(wefton_policy_rules::lead::leader_required(
            action, None, None,
        ))
    }
}

fn audit_b5(
    sources: &PoolSources,
    actor: &str,
    action: &str,
    pool: &str,
    before: &[PathBuf],
    after: &[PathBuf],
) -> Result<(), WeftonError> {
    let paths = |list: &[PathBuf]| {
        JsonValue::Array(
            list.iter()
                .map(|p| JsonValue::String(p.display().to_string()))
                .collect(),
        )
    };
    let data = JsonValue::Object(BTreeMap::from([
        ("gate".into(), JsonValue::String("B5".into())),
        ("actor".into(), JsonValue::String(actor.into())),
        ("pool".into(), JsonValue::String(pool.into())),
        ("before".into(), paths(before)),
        ("after".into(), paths(after)),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &JsonValue::Null,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    sources._state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

fn with_settings_lock<R>(
    sources: &PoolSources,
    op: impl FnOnce(&dyn StorePort) -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    let lock: Box<dyn AdvisoryLock> = sources
        ._state
        .store()
        .acquire_file_lock(Path::new(LOCK_FILE), &lock_options())?;
    let out = op(sources._state.store());
    let _ = lock.release();
    out
}

fn paths_from_json(value: &JsonValue) -> Result<BTreeMap<String, Vec<PathBuf>>, WeftonError> {
    let pools = match value {
        JsonValue::Object(map) => map.get("pools"),
        _ => None,
    };
    let mut out = BTreeMap::new();
    let Some(JsonValue::Object(pools)) = pools else {
        return Ok(out);
    };
    for (pool, paths) in pools {
        let mut list = Vec::new();
        if let JsonValue::Array(items) = paths {
            for item in items {
                if let JsonValue::String(s) = item {
                    list.push(PathBuf::from(s));
                }
            }
        }
        out.insert(pool.clone(), list);
    }
    Ok(out)
}

fn paths_to_json(pools: &BTreeMap<String, Vec<PathBuf>>) -> JsonValue {
    let mut map = BTreeMap::new();
    for (pool, paths) in pools {
        let items: Vec<JsonValue> = paths
            .iter()
            .map(|p| JsonValue::String(p.display().to_string()))
            .collect();
        map.insert(pool.clone(), JsonValue::Array(items));
    }
    JsonValue::Object(map)
}

fn load_pools(store: &dyn StorePort) -> Result<BTreeMap<String, Vec<PathBuf>>, WeftonError> {
    match store.get(SETTINGS_COLLECTION, SETTINGS_ID)? {
        None => Ok(BTreeMap::new()),
        Some(record) => paths_from_json(&JsonValue::Object(record.fields)),
    }
}

fn save_pools(
    store: &dyn StorePort,
    pools: &BTreeMap<String, Vec<PathBuf>>,
) -> Result<(), WeftonError> {
    if let Some(record) = store.get(SETTINGS_COLLECTION, SETTINGS_ID)? {
        let _ = store.update(
            SETTINGS_COLLECTION,
            SETTINGS_ID,
            Some(record.version),
            &mut |stored: &mut StoredRecord| {
                stored.fields = BTreeMap::from([
                    ("version".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                    ("pools".into(), paths_to_json(pools)),
                ]);
                Ok(Some(stored.clone()))
            },
        )?;
    } else {
        let _ = store.insert(
            SETTINGS_COLLECTION,
            &InsertRecord {
                id: SETTINGS_ID.into(),
                fields: BTreeMap::from([
                    ("version".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                    ("pools".into(), paths_to_json(pools)),
                ]),
            },
        )?;
    }
    Ok(())
}

fn pin_audit_log(
    sources: &PoolSources,
    dir: &Path,
) -> Result<
    (
        &'static str,
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
    ),
    WeftonError,
> {
    let current = sources
        ._filesystem
        .checked_path(&dir.join(wefton_foundation::AUDIT_LOG_FILE), true)?;
    if current.identity().is_some() {
        return Ok((wefton_foundation::AUDIT_LOG_FILE, current));
    }
    current.close()?;
    let legacy = sources
        ._filesystem
        .checked_path(&dir.join(wefton_foundation::LEGACY_AUDIT_LOG_FILE), false)?;
    Ok((wefton_foundation::LEGACY_AUDIT_LOG_FILE, legacy))
}

fn audit_log_present(sources: &PoolSources, dir: &Path) -> Result<(), WeftonError> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};

    let dir_pin = sources._filesystem.checked_path(dir, false)?;
    let identity = dir_pin.identity().ok_or_else(invalid_source)?;
    let (name, log_pin) = pin_audit_log(sources, dir)?;
    if identity.kind != EntryKind::Directory
        || !matches!(log_pin.identity(), Some(entry) if entry.kind == EntryKind::File)
    {
        return Err(invalid_source());
    }
    let boundary = sources._filesystem.acquire(&AcquisitionRequest {
        registered_source: dir.to_path_buf(),
        authorized_identity: identity,
    })?;
    boundary.validate_for_launch()?;
    boundary.read(Path::new(name))?;
    dir_pin.check()?;
    dir_pin.check_parents()?;
    log_pin.check()?;
    log_pin.check_parents()?;
    boundary.close()?;
    dir_pin.close()?;
    log_pin.close()
}

fn invalid_source() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "invalid audit source".into(),
        details: BTreeMap::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CalibrateRequest {
    pub pool: String,
    pub window: String,
    pub used_percent: f64,
    pub model: Option<String>,
    pub resets_at: Option<std::time::SystemTime>,
    pub actor: String,
}

pub fn calibrate(
    _sources: &crate::pool_sources::PoolSources,
    request: &crate::pool_sources::CalibrateRequest,
    now: std::time::SystemTime,
) -> Result<
    wefton_usage_rules::estimate::CalibrationRecord,
    wefton_foundation::core_error::WeftonError,
> {
    b5_gate(_sources, &request.actor, "pool sources calibrate")?;
    let _ = now;
    if request.pool.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "calibrate needs a known --pool".into(),
            details: BTreeMap::new(),
        });
    }
    Err(WeftonError {
        code: ErrorCode::InvalidInput,
        message: "calibrate needs a known --pool".into(),
        details: BTreeMap::new(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolSourcesRequest {
    pub pool: String,
    pub data_dir: Vec<std::path::PathBuf>,
    pub state_dir: Option<std::path::PathBuf>,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolSourcesView {
    pub pool: String,
    pub sources: Vec<std::path::PathBuf>,
}

pub fn set_pool_sources(
    sources: &crate::pool_sources::PoolSources,
    request: &crate::pool_sources::PoolSourcesRequest,
) -> Result<crate::pool_sources::PoolSourcesView, wefton_foundation::core_error::WeftonError> {
    b5_gate(sources, &request.actor, "pool sources set")?;
    if request.data_dir.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "pool-sources set needs at least one --data-dir source".into(),
            details: BTreeMap::new(),
        });
    }
    let mut checked = Vec::new();
    for dir in &request.data_dir {
        audit_log_present(sources, dir)?;
        let resolved = match sources._filesystem.real_path(dir) {
            Ok(path) => path,
            Err(error) if error.code == ErrorCode::Unsupported => dir.clone(),
            Err(error) => return Err(error),
        };
        if !checked.contains(&resolved) {
            checked.push(resolved);
        }
    }
    let before = with_settings_lock(sources, |store| {
        let mut pools = load_pools(store)?;
        let before = pools.insert(request.pool.clone(), checked.clone());
        save_pools(store, &pools)?;
        Ok(before.unwrap_or_default())
    })?;
    audit_b5(
        sources,
        &request.actor,
        "usage.pool_sources.set",
        &request.pool,
        &before,
        &checked,
    )?;
    Ok(PoolSourcesView {
        pool: request.pool.clone(),
        sources: checked,
    })
}

pub fn show_pool_sources(
    sources: &crate::pool_sources::PoolSources,
    pool: &str,
    actor: &str,
) -> Result<crate::pool_sources::PoolSourcesView, wefton_foundation::core_error::WeftonError> {
    b5_gate(sources, actor, "pool sources show")?;
    let sources_list = with_settings_lock(sources, |store| {
        let pools = load_pools(store)?;
        Ok(pools.get(pool).cloned().unwrap_or_default())
    })?;
    Ok(PoolSourcesView {
        pool: pool.into(),
        sources: sources_list,
    })
}

pub fn unset_pool_sources(
    sources: &crate::pool_sources::PoolSources,
    pool: &str,
    actor: &str,
) -> Result<crate::pool_sources::PoolSourcesView, wefton_foundation::core_error::WeftonError> {
    b5_gate(sources, actor, "pool sources unset")?;
    let before = with_settings_lock(sources, |store| {
        let mut pools = load_pools(store)?;
        let before = pools.remove(pool);
        save_pools(store, &pools)?;
        Ok(before.unwrap_or_default())
    })?;
    audit_b5(
        sources,
        actor,
        "usage.pool_sources.unset",
        pool,
        &before,
        &[],
    )?;
    Ok(PoolSourcesView {
        pool: pool.into(),
        sources: Vec::new(),
    })
}

pub fn read_pool_source(
    sources: &crate::pool_sources::PoolSources,
    data_dir: &std::path::Path,
) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, wefton_foundation::core_error::WeftonError>
{
    use crate::pool_sources::json_text::JsonParser;
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};

    fn parse_timestamp(text: &str) -> Option<std::time::SystemTime> {
        let bytes = text.as_bytes();
        if bytes.len() < 20
            || bytes.get(4) != Some(&b'-')
            || bytes.get(7) != Some(&b'-')
            || bytes.get(10) != Some(&b'T')
            || bytes.get(13) != Some(&b':')
            || bytes.get(16) != Some(&b':')
        {
            return None;
        }
        let number = |range: std::ops::Range<usize>| -> Option<i64> {
            std::str::from_utf8(bytes.get(range)?).ok()?.parse().ok()
        };
        let year = number(0..4)?;
        let month = number(5..7)?;
        let day = number(8..10)?;
        let hour = number(11..13)?;
        let minute = number(14..16)?;
        let second = number(17..19)?;
        if !(1..=12).contains(&month)
            || !(1..=31).contains(&day)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return None;
        }
        let mut rest = &text[19..];
        let mut nanos = 0u32;
        if let Some(fraction) = rest.strip_prefix('.') {
            let digits = fraction.find('Z')?;
            let decimal = &fraction[..digits];
            if decimal.is_empty()
                || decimal.len() > 9
                || !decimal.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            nanos = decimal.parse::<u32>().ok()?;
            for _ in decimal.len()..9 {
                nanos *= 10;
            }
            rest = &fraction[digits..];
        }
        if rest != "Z" {
            return None;
        }
        let adjusted_year = year - if month <= 2 { 1 } else { 0 };
        let era = adjusted_year.div_euclid(400);
        let year_of_era = adjusted_year - era * 400;
        let adjusted_month = month + if month > 2 { -3 } else { 9 };
        let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era * 146097 + day_of_era - 719468;
        let seconds = days * 86400 + hour * 3600 + minute * 60 + second;
        if seconds < 0 {
            return None;
        }
        std::time::UNIX_EPOCH.checked_add(Duration::new(seconds as u64, nanos))
    }

    fn invalid_audit() -> WeftonError {
        WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "external audit source is invalid".into(),
            details: BTreeMap::new(),
        }
    }

    fn parse_records(
        bytes: &[u8],
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        let text = std::str::from_utf8(bytes).map_err(|_| invalid_audit())?;
        let mut records = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let mut parser = JsonParser {
                bytes: line.as_bytes(),
                offset: 0,
            };
            let JsonValue::Object(mut fields) = parser.value(0).map_err(|_| invalid_audit())?
            else {
                return Err(invalid_audit());
            };
            parser.whitespace();
            if parser.offset != parser.bytes.len() {
                return Err(invalid_audit());
            }
            let raw = JsonValue::Object(fields.clone());
            let seq = match fields.remove("seq") {
                Some(JsonValue::Number(JsonNumber::Unsigned(n))) => n,
                Some(JsonValue::Number(JsonNumber::Signed(n))) if n >= 0 => n as u64,
                _ => return Err(invalid_audit()),
            };
            let string_field =
                |fields: &mut BTreeMap<String, JsonValue>, key: &str| match fields.remove(key) {
                    Some(JsonValue::String(value)) => Some(value),
                    _ => None,
                };
            let ts = parse_timestamp(&string_field(&mut fields, "ts").ok_or_else(invalid_audit)?)
                .ok_or_else(invalid_audit)?;
            let actor = string_field(&mut fields, "actor").ok_or_else(invalid_audit)?;
            let action = string_field(&mut fields, "action").ok_or_else(invalid_audit)?;
            let scope = fields.remove("scope").ok_or_else(invalid_audit)?;
            let correlation_id = fields.remove("correlation_id").ok_or_else(invalid_audit)?;
            let data = fields.remove("data").ok_or_else(invalid_audit)?;
            let prev_hash = string_field(&mut fields, "prev_hash").ok_or_else(invalid_audit)?;
            let hash = string_field(&mut fields, "hash").ok_or_else(invalid_audit)?;
            records.push(wefton_state_ports::audit::AuditRecord {
                seq,
                ts,
                actor,
                action,
                scope,
                correlation_id,
                data,
                prev_hash,
                hash,
                raw,
            });
        }
        Ok(records)
    }

    let dir_pin = sources._filesystem.checked_path(data_dir, false)?;
    let dir_identity = dir_pin.identity().ok_or_else(invalid_audit)?;
    let (name, log_pin) = pin_audit_log(sources, data_dir)?;
    let log_identity = log_pin.identity().ok_or_else(invalid_audit)?;
    if dir_identity.kind != EntryKind::Directory || log_identity.kind != EntryKind::File {
        return Err(invalid_audit());
    }
    dir_pin.check()?;
    dir_pin.check_parents()?;
    log_pin.check()?;
    log_pin.check_parents()?;
    let boundary = sources._filesystem.acquire(&AcquisitionRequest {
        registered_source: data_dir.to_path_buf(),
        authorized_identity: dir_identity,
    })?;
    boundary.validate_for_launch()?;
    fn segment_names(
        boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
        directory: &Path,
    ) -> Result<Vec<PathBuf>, WeftonError> {
        let mut names: Vec<PathBuf> = boundary
            .list(directory)?
            .into_iter()
            .filter_map(|entry| {
                let name = entry.file_name()?.to_str()?;
                let segment = name.strip_prefix("audit-")?.strip_suffix(".jsonl")?;
                let (first, last) = segment.split_once('-')?;
                if first.is_empty()
                    || last.is_empty()
                    || !first.bytes().all(|byte| byte.is_ascii_digit())
                    || !last.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return None;
                }
                Some(PathBuf::from(name))
            })
            .collect();
        names.sort();
        Ok(names)
    }

    fn archive_names(
        boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    ) -> Result<Option<Vec<PathBuf>>, WeftonError> {
        let archive = Path::new("audit-archive");
        if boundary.stat(archive)?.is_some() {
            Ok(Some(segment_names(boundary, archive)?))
        } else {
            Ok(None)
        }
    }

    let root = segment_names(boundary.as_ref(), Path::new(""))?;
    let archived = archive_names(boundary.as_ref())?;
    let mut records = parse_records(&boundary.read(Path::new(name))?)?;
    for name in &root {
        records.extend(parse_records(&boundary.read(name)?)?);
    }
    if let Some(names) = &archived {
        for name in names {
            records.extend(parse_records(
                &boundary.read(&Path::new("audit-archive").join(name))?,
            )?);
        }
    }
    let root_after = segment_names(boundary.as_ref(), Path::new(""))?;
    let archived_after = archive_names(boundary.as_ref())?;
    if root != root_after || archived != archived_after {
        return Err(invalid_audit());
    }
    records.sort_by_key(|record| record.seq);
    dir_pin.check()?;
    dir_pin.check_parents()?;
    log_pin.check()?;
    log_pin.check_parents()?;
    let _ = boundary.close();
    let _ = dir_pin.close();
    let _ = log_pin.close();
    Ok(records)
}

fn turns_from_records(
    records: Vec<wefton_state_ports::audit::AuditRecord>,
) -> Vec<wefton_usage_rules::estimate::PoolTurn> {
    records
        .into_iter()
        .filter(|record| record.action == "session.turn")
        .map(|record| {
            let data = match record.data {
                JsonValue::Object(data) => data,
                _ => BTreeMap::new(),
            };
            let pools = |key: &str| match data.get(key) {
                Some(JsonValue::Array(values)) => values
                    .iter()
                    .filter_map(|value| match value {
                        JsonValue::String(value) => Some(value.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let total_count = match data.get("usage_counts") {
                Some(JsonValue::Object(counts)) => counts.get("total_count"),
                _ => None,
            };
            let total_count = match total_count {
                Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
                Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => {
                    Some(*value as u64)
                }
                _ => None,
            };
            let usage_model = match data.get("usage_model") {
                Some(JsonValue::String(value)) => Some(value.clone()),
                _ => None,
            };
            wefton_usage_rules::estimate::PoolTurn {
                id: Some(record.seq.to_string()),
                hash: Some(record.hash),
                ts: record.ts,
                usage_pools: pools("usage_pools"),
                usage_pools_unknown: pools("usage_pools_unknown"),
                total_count,
                usage_model,
            }
        })
        .collect()
}

pub fn source_readings(
    sources: &crate::pool_sources::PoolSources,
    pool: &str,
) -> Result<
    Vec<wefton_usage_rules::estimate::SourceReading>,
    wefton_foundation::core_error::WeftonError,
> {
    let paths = with_settings_lock(sources, |store| {
        let pools = load_pools(store)?;
        Ok(pools.get(pool).cloned().unwrap_or_default())
    })?;
    let local = sources
        ._state
        .audit()
        .read_actions(&["session.turn"], &mut |_| {});
    let (events, warning) = match local {
        Ok(records) => (turns_from_records(records), None),
        Err(error) => (Vec::new(), Some(error.message)),
    };
    let mut readings = Vec::with_capacity(paths.len() + 1);
    readings.push(SourceReading {
        path: "local".into(),
        local: true,
        events,
        warning,
    });
    for path in paths {
        let path_text = path.display().to_string();
        match read_pool_source(sources, &path) {
            Ok(records) => {
                let events = turns_from_records(records);
                readings.push(SourceReading {
                    path: path_text,
                    local: false,
                    events,
                    warning: None,
                });
            }
            Err(error) => readings.push(SourceReading {
                path: path_text,
                local: false,
                events: Vec::new(),
                warning: Some(error.message),
            }),
        }
    }
    Ok(readings)
}

pub fn estimated_rows(
    _sources: &crate::pool_sources::PoolSources,
    _now: std::time::SystemTime,
) -> Result<
    Vec<wefton_usage_rules::estimate::EstimatedRow>,
    wefton_foundation::core_error::WeftonError,
> {
    Ok(Vec::new())
}

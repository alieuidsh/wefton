use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use wefton_contracts::usage_check_records::Language;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary};
use wefton_state_ports::store::{StorePort, StoredRecord};

mod json_text;
use json_text::{
    json_field_finite_f64, json_field_string, json_finite_f64, json_finite_u64, json_get_bool,
    json_get_string, json_num_f64, json_num_u64, json_parse_time,
};
pub(crate) use json_text::{parse_iso_time, parse_json_value};

const SAMPLE_INTERVAL_MS: u64 = 100;
const LIMITS_NOTE: &str = "When peak reset is unavailable, kernel peaks cover the container lifetime; persistent sessions may include earlier turns. Missing measurements are unknown.";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceRole {
    Worker,
    Reviewer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryScope {
    Turn,
    ContainerLifetime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PidsScope {
    TurnSampled,
    ContainerLifetime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceUsage {
    pub memory_peak_bytes: Option<u64>,
    pub pids_peak: Option<u64>,
    pub cpu_seconds: Option<f64>,
    pub oom_kills: Option<u64>,
    pub memory_scope: crate::resources::MemoryScope,
    pub pids_scope: crate::resources::PidsScope,
    pub sample_interval_ms: u64,
    pub snapshot_confirmed: bool,
    pub measured_at: std::time::SystemTime,
}

#[derive(Clone)]
pub struct ResourceMeter {
    _filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

pub fn resource_meter(
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::resources::ResourceMeter {
    ResourceMeter {
        _filesystem: filesystem,
        _state: state,
    }
}

pub fn start_resource_turn(
    meter: &crate::resources::ResourceMeter,
    directory: &std::path::Path,
    turn_id: &str,
) {
    if directory.as_os_str().is_empty() {
        return;
    }
    let Some(boundary) = usage_boundary(meter, directory) else {
        return;
    };
    let _ = write_marker(&*boundary, Path::new("turn"), turn_id.as_bytes());
}

pub fn read_resource_usage(
    meter: &crate::resources::ResourceMeter,
    directory: &std::path::Path,
    turn_id: &str,
) -> Option<crate::resources::ResourceUsage> {
    if directory.as_os_str().is_empty() {
        return None;
    }
    let boundary = usage_boundary(meter, directory)?;
    let mut snapshot_id = match new_id("snap") {
        Ok(id) => opaque_id_text(&id).to_string(),
        Err(_) => return None,
    };
    let data = read_usage_json(&*boundary, Path::new("usage.json")).ok()?;
    let mut parsed = parse_json_value(&data).ok()?;
    let finished = json_get_bool(&parsed, "finished").unwrap_or(false);
    if !finished {
        write_marker(&*boundary, Path::new("snapshot"), snapshot_id.as_bytes()).ok()?;
        if let Ok(text) = read_usage_json(&*boundary, Path::new("usage.json"))
            && let Ok(v) = parse_json_value(&text)
        {
            parsed = v;
        }
    } else {
        snapshot_id.clear();
    }
    let file_turn = json_get_string(&parsed, "turnId")?;
    if file_turn != turn_id {
        return None;
    }
    let confirmed = json_get_bool(&parsed, "finished").unwrap_or(false)
        || json_get_string(&parsed, "snapshotId").as_deref() == Some(snapshot_id.as_str());
    Some(ResourceUsage {
        memory_peak_bytes: json_finite_u64(&parsed, "memoryPeakBytes"),
        pids_peak: json_finite_u64(&parsed, "pidsPeak"),
        cpu_seconds: json_finite_f64(&parsed, "cpuSeconds"),
        oom_kills: json_finite_u64(&parsed, "oomKills"),
        memory_scope: match json_get_string(&parsed, "memoryScope").as_deref() {
            Some("turn") => MemoryScope::Turn,
            _ => MemoryScope::ContainerLifetime,
        },
        pids_scope: match json_get_string(&parsed, "pidsScope").as_deref() {
            Some("turn_sampled") => PidsScope::TurnSampled,
            _ => PidsScope::ContainerLifetime,
        },
        sample_interval_ms: SAMPLE_INTERVAL_MS,
        snapshot_confirmed: confirmed,
        measured_at: json_parse_time(&parsed, "measuredAt").unwrap_or(UNIX_EPOCH),
    })
}

pub fn memory_bytes(value: &str) -> Option<u64> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    let digit_len = text.chars().take_while(|c| c.is_ascii_digit()).count();
    if digit_len == 0 {
        return None;
    }
    let n: u64 = text.get(..digit_len)?.parse().ok()?;
    let suffix = text.get(digit_len..)?.to_ascii_lowercase();
    let mult = match suffix.as_str() {
        "" | "b" => 1,
        "k" => 1024,
        "m" => 1024u64.pow(2),
        "g" => 1024u64.pow(3),
        _ => return None,
    };
    n.checked_mul(mult)
}

#[derive(Debug, Clone, PartialEq)]
pub struct PeakSummary {
    pub samples: u64,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoleLimit {
    pub memory: Option<String>,
    pub cpus: Option<f64>,
    pub pids_limit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceLimitsRow {
    pub runtime: String,
    pub role: crate::resources::ResourceRole,
    pub turns: u64,
    pub memory_peak_bytes: crate::resources::PeakSummary,
    pub pids_peak: crate::resources::PeakSummary,
    pub cpu_seconds: crate::resources::PeakSummary,
    pub current_limit: crate::resources::RoleLimit,
    pub above80_percent: bool,
    pub memory_scope: crate::resources::MemoryScope,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitsQuery {
    pub project: String,
    pub runtime: Option<String>,
    pub since: Option<std::time::SystemTime>,
}

pub fn usage_limits(
    meter: &crate::resources::ResourceMeter,
    query: &crate::resources::LimitsQuery,
    _actor: &str,
) -> Result<Vec<crate::resources::ResourceLimitsRow>, wefton_foundation::core_error::WeftonError> {
    let policy = load_project_policy(meter._state.store(), &query.project);
    let events = load_audit_events(meter._state.store());
    if !events.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "resource audit schema is unavailable".into(),
            details: BTreeMap::new(),
        });
    }
    let mut groups: BTreeMap<(String, ResourceRole), Vec<TurnUsage>> = BTreeMap::new();
    for event in events {
        if event.action != "session.turn" {
            continue;
        }
        let Some(data) = event.data else {
            continue;
        };
        let role = match data.role.as_deref() {
            Some("worker" | "researcher" | "dispatcher" | "integrator") => ResourceRole::Worker,
            Some("reviewer") => ResourceRole::Reviewer,
            _ => continue,
        };
        if data.project_id.as_deref() != Some(query.project.as_str()) {
            continue;
        }
        if let Some(rt) = query.runtime.as_deref()
            && rt != "all"
            && data.runtime.as_deref() != Some(rt)
        {
            continue;
        }
        if let (Some(since), Some(started)) = (query.since, data.started_at)
            && started < since
        {
            continue;
        }
        let Some(usage) = data.usage else {
            continue;
        };
        let key = (data.runtime.unwrap_or_default(), role);
        groups.entry(key).or_default().push(usage);
    }
    let mut rows = Vec::new();
    for ((runtime, role), turns) in groups {
        let limits = role_limit_for(&policy, &role);
        let memory = peak_summary(turns.iter().filter_map(|t| t.memory).collect());
        let memory_limit = limits.memory.as_deref().and_then(memory_bytes);
        let warn = match (memory.p95, memory_limit) {
            (Some(p95), Some(limit)) => p95 > limit as f64 * 0.8,
            _ => false,
        };
        let mem_scope =
            if !turns.is_empty() && turns.iter().all(|t| t.memory_scope == MemoryScope::Turn) {
                MemoryScope::Turn
            } else {
                MemoryScope::ContainerLifetime
            };
        rows.push(ResourceLimitsRow {
            runtime,
            role,
            turns: turns.len() as u64,
            memory_peak_bytes: memory,
            pids_peak: peak_summary(turns.iter().filter_map(|t| t.pids).collect()),
            cpu_seconds: peak_summary(turns.iter().filter_map(|t| t.cpu).collect()),
            current_limit: limits,
            above80_percent: warn,
            memory_scope: mem_scope,
            note: LIMITS_NOTE.into(),
        });
    }
    rows.sort_by(|a, b| a.runtime.cmp(&b.runtime).then(a.role.cmp(&b.role)));
    Ok(rows)
}

pub fn memory_exit_message(
    exit_code: Option<i32>,
    usage: Option<&crate::resources::ResourceUsage>,
    limit: &str,
    role: &str,
    project_id: &str,
    language: wefton_contracts::usage_check_records::Language,
) -> Option<String> {
    if usage.is_some_and(|u| u.oom_kills.is_some_and(|n| n > 0)) {
        return Some(oom_confirmed_text(language, role, limit, project_id));
    }
    if exit_code == Some(137) {
        return Some(oom_uncertain_text(language, role, limit, project_id));
    }
    None
}

#[derive(Clone)]
struct TurnUsage {
    memory: Option<f64>,
    pids: Option<f64>,
    cpu: Option<f64>,
    memory_scope: MemoryScope,
}

#[derive(Clone, Default)]
struct EventData {
    project_id: Option<String>,
    role: Option<String>,
    runtime: Option<String>,
    started_at: Option<SystemTime>,
    usage: Option<TurnUsage>,
}

struct AuditEvent {
    action: String,
    data: Option<EventData>,
}

/// The memory key of one turn role: a stored project value wins over
/// the sandbox file, so the out-of-memory remedy is a `limits set` line.
fn oom_memory_command(role: &str, project: &str) -> String {
    use wefton_contracts::printed_commands::PrintedCommand;
    let key = match role {
        "reviewer" | "dispatcher" => "reviewer",
        _ => "worker",
    };
    PrintedCommand::limits_set_for(&format!("memory.{key}=<size>"), project, "human:<name>")
        .render("wefton")
}

fn oom_confirmed_text(lang: Language, role: &str, limit: &str, project: &str) -> String {
    let command = oom_memory_command(role, project);
    match lang {
        Language::En => format!(
            "The container ran out of memory and was killed (role {role}, limit {limit}). Memory limits live in the sandbox file; a project value wins over it, set one with: {command}"
        ),
        Language::ZhTw => format!(
            "容器因記憶體不足被終止（角色 {role}，上限 {limit}）。記憶體上限寫在沙箱檔案，專案設定優先於它：{command}"
        ),
    }
}

fn oom_uncertain_text(lang: Language, role: &str, limit: &str, project: &str) -> String {
    let command = oom_memory_command(role, project);
    match lang {
        Language::En => format!(
            "The container was killed (exit 137); it may have run out of memory (role {role}, limit {limit}). Memory limits live in the sandbox file; a project value wins over it, set one with: {command}"
        ),
        Language::ZhTw => format!(
            "容器被終止（退出碼 137）；可能記憶體不足（角色 {role}，上限 {limit}）。記憶體上限寫在沙箱檔案，專案設定優先於它：{command}"
        ),
    }
}

fn peak_summary(mut values: Vec<f64>) -> PeakSummary {
    values.retain(|v| v.is_finite());
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let quantile = |frac: f64| -> Option<f64> {
        if values.is_empty() {
            None
        } else {
            let idx = (values.len() as f64 * frac).ceil() as usize;
            values.get(idx.saturating_sub(1)).copied()
        }
    };
    PeakSummary {
        samples: values.len() as u64,
        p50: quantile(0.5),
        p95: quantile(0.95),
        max: values.last().copied(),
    }
}

fn role_limit_for(policy: &JsonValue, role: &ResourceRole) -> RoleLimit {
    let role_key = match role {
        ResourceRole::Worker => "worker",
        ResourceRole::Reviewer => "reviewer",
    };
    let mut memory = None;
    let mut cpus = None;
    let mut pids = None;
    let sandbox = match policy {
        JsonValue::Object(map) => map.get("sandbox").unwrap_or(&JsonValue::Null),
        _ => &JsonValue::Null,
    };
    if let JsonValue::Object(sandbox) = sandbox {
        if let Some(JsonValue::String(m)) = sandbox.get("memory") {
            memory = Some(m.clone());
        }
        if let Some(JsonValue::Number(n)) = sandbox.get("cpus") {
            cpus = json_num_f64(n);
        }
        if let Some(JsonValue::Number(n)) = sandbox.get("pidsLimit").or(sandbox.get("pids_limit")) {
            pids = json_num_u64(n);
        }
        if let Some(JsonValue::Object(roles)) = sandbox.get("roles")
            && let Some(JsonValue::Object(role_obj)) = roles.get(role_key)
        {
            if let Some(JsonValue::String(m)) = role_obj.get("memory") {
                memory = Some(m.clone());
            }
            if let Some(JsonValue::Number(n)) = role_obj.get("cpus") {
                cpus = json_num_f64(n);
            }
            if let Some(JsonValue::Number(n)) =
                role_obj.get("pidsLimit").or(role_obj.get("pids_limit"))
            {
                pids = json_num_u64(n);
            }
        }
    }
    RoleLimit {
        memory,
        cpus,
        pids_limit: pids,
    }
}

fn load_project_policy(store: &dyn StorePort, project: &str) -> JsonValue {
    store
        .get("projects", project)
        .ok()
        .flatten()
        .and_then(|r| r.fields.get("policy").cloned())
        .unwrap_or(JsonValue::Null)
}

fn load_audit_events(store: &dyn StorePort) -> Vec<AuditEvent> {
    let Ok(records) = store.list("audit", &|_| true) else {
        return Vec::new();
    };
    records.into_iter().filter_map(stored_audit_event).collect()
}

fn stored_audit_event(record: StoredRecord) -> Option<AuditEvent> {
    let action = record.fields.get("action").and_then(|v| match v {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    })?;
    let data = record.fields.get("data").and_then(parse_event_data);
    Some(AuditEvent { action, data })
}

fn parse_event_data(value: &JsonValue) -> Option<EventData> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    let usage = map.get("resourceUsage").and_then(parse_turn_usage);
    Some(EventData {
        project_id: json_field_string(map, "projectId"),
        role: json_field_string(map, "role"),
        runtime: json_field_string(map, "runtimePluginId"),
        started_at: json_field_string(map, "startedAt")
            .as_deref()
            .and_then(parse_iso_time),
        usage,
    })
}

fn parse_turn_usage(value: &JsonValue) -> Option<TurnUsage> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    Some(TurnUsage {
        memory: json_field_finite_f64(map, "memoryPeakBytes"),
        pids: json_field_finite_f64(map, "pidsPeak"),
        cpu: json_field_finite_f64(map, "cpuSeconds"),
        memory_scope: match json_field_string(map, "memoryScope").as_deref() {
            Some("turn") => MemoryScope::Turn,
            _ => MemoryScope::ContainerLifetime,
        },
    })
}

fn usage_boundary(meter: &ResourceMeter, directory: &Path) -> Option<Box<dyn FilesystemBoundary>> {
    let pinned = meter._filesystem.checked_path(directory, true).ok()?;
    pinned.check().ok()?;
    let id = pinned.identity()?;
    let req = AcquisitionRequest {
        registered_source: directory.to_path_buf(),
        authorized_identity: id,
    };
    meter._filesystem.acquire(&req).ok()
}

fn write_marker(
    boundary: &dyn FilesystemBoundary,
    relative: &Path,
    bytes: &[u8],
) -> Result<(), WeftonError> {
    match boundary.stat(relative)? {
        Some(identity) => {
            let mut owned = boundary.acquire_owned(relative, &identity, "usage-marker")?;
            owned.write(bytes, 0o600)
        }
        None => {
            boundary.create_file(relative, bytes, 0o600)?;
            Ok(())
        }
    }
}

fn read_usage_json(
    boundary: &dyn FilesystemBoundary,
    relative: &Path,
) -> Result<String, WeftonError> {
    let bytes = boundary.read(relative)?;
    if bytes.len() > 16_384 {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "usage file is too large".into(),
            details: BTreeMap::new(),
        });
    }
    String::from_utf8(bytes).map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message: "usage file is not UTF-8".into(),
        details: BTreeMap::new(),
    })
}

#[cfg(test)]
mod safety_tests {
    use super::json_text::{parse_iso_time, parse_json_value};

    #[test]
    fn malformed_dates_are_rejected() {
        assert!(parse_iso_time("2026-13-01T00:00:00Z").is_none());
        assert!(parse_iso_time("2026-01-00T00:00:00Z").is_none());
        assert!(parse_iso_time("1969-12-31T23:59:59Z").is_none());
    }

    #[test]
    fn deeply_nested_json_is_rejected() {
        assert!(parse_json_value(&"[".repeat(16384)).is_err());
    }
}

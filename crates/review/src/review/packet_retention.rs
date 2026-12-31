use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};
use wefton_state_ports::store::{StatePorts, StoredRecord};

const PACKETS: &str = "review_packets";
const TASKS: &str = "tasks";
pub const DEFAULT_RUN_LOG_DAYS: u64 = 14;
const MAX_RUN_LOG_DAYS: u64 = 3650;
const MAX_SCAN_ENTRIES: usize = 4096;
const PAYLOAD_FILES: [&str; 4] = ["brief.md", "worker-report.md", "diff", "constraints.md"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketRetentionRequest {
    pub roots: Vec<PathBuf>,
    pub run_log_days: u64,
    pub now: SystemTime,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedPacket {
    pub id: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketRetentionReport {
    pub dry_run: bool,
    pub removed_dirs: Vec<RemovedPacket>,
    pub removed_rows: Vec<String>,
    pub kept: usize,
    pub kept_by_reason: BTreeMap<String, usize>,
    pub batch_exhausted: bool,

    pub scan_incomplete: bool,
}

pub fn effective_run_log_days(limits: &JsonValue) -> u64 {
    let retention = match limits {
        JsonValue::Object(root) => match root.get("retention") {
            Some(JsonValue::Object(retention)) => match retention.get("host") {
                Some(JsonValue::Object(host)) => {
                    host.get("run_log_days").or(retention.get("run_log_days"))
                }
                _ => retention.get("run_log_days"),
            },
            _ => root.get("run_log_days"),
        },
        _ => None,
    };
    match retention {
        Some(JsonValue::Number(number)) => number
            .as_u64()
            .filter(|n| (1..=MAX_RUN_LOG_DAYS).contains(n))
            .unwrap_or(DEFAULT_RUN_LOG_DAYS),
        _ => DEFAULT_RUN_LOG_DAYS,
    }
}

pub fn prune_review_packets(
    state: &dyn StatePorts,
    request: &PacketRetentionRequest,
) -> Result<PacketRetentionReport, WeftonError> {
    let days = if (1..=MAX_RUN_LOG_DAYS).contains(&request.run_log_days) {
        request.run_log_days
    } else {
        DEFAULT_RUN_LOG_DAYS
    };
    let cutoff = request
        .now
        .checked_sub(Duration::from_secs(days * 86_400))
        .ok_or_else(|| unavailable("retention_time_out_of_range"))?;
    let packets = state.store().list(PACKETS, &|_| true)?;
    let tasks = state.store().list(TASKS, &|_| true)?;
    let by_task = latest_round_by_task(&packets);
    let mut report = PacketRetentionReport {
        dry_run: request.dry_run,
        removed_dirs: Vec::new(),
        removed_rows: Vec::new(),
        kept: 0,
        kept_by_reason: BTreeMap::new(),
        batch_exhausted: false,
        scan_incomplete: false,
    };
    let mut seen: BTreeMap<String, bool> = BTreeMap::new();

    let mut roots_complete = !request.roots.is_empty();
    for root in &request.roots {
        let Some(boundary) = open_root(state, root)? else {
            roots_complete = false;
            continue;
        };
        let outcome = prune_root(
            state,
            boundary.as_ref(),
            root,
            &packets,
            &tasks,
            &by_task,
            cutoff,
            &mut seen,
            &mut report,
        );
        let _ = boundary.close();
        outcome?;
        if report.batch_exhausted {
            break;
        }
    }
    if roots_complete && !report.batch_exhausted {
        prune_missing_dirs(
            state,
            request.dry_run,
            &packets,
            &tasks,
            &seen,
            cutoff,
            &mut report,
        )?;
    } else {
        report.scan_incomplete = true;
        let mut ids: Vec<&str> = packets
            .iter()
            .map(|row| row.id.as_str())
            .filter(|id| !seen.contains_key(*id))
            .collect();
        ids.sort();
        for _id in ids {
            keep(&mut report, "scan_incomplete");
        }
    }
    Ok(report)
}

fn latest_round_by_task(packets: &[StoredRecord]) -> BTreeMap<String, (u64, String)> {
    let mut latest: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for packet in packets {
        let Some(task) = text_field(packet, "task_id") else {
            continue;
        };
        let entry = (
            number_field(packet, "round").unwrap_or(0),
            packet.id.clone(),
        );
        if latest.get(task).is_none_or(|current| *current < entry) {
            latest.insert(task.to_string(), entry);
        }
    }
    latest
}

fn open_root(
    state: &dyn StatePorts,
    root: &Path,
) -> Result<Option<Box<dyn FilesystemBoundary>>, WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let pin = match state.filesystem().checked_path(root, false) {
        Ok(pin) => pin,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(identity) = pin.identity() else {
        let _ = pin.close();
        return Ok(None);
    };
    if identity.kind != EntryKind::Directory {
        let _ = pin.close();
        return Ok(None);
    }
    let boundary = state.filesystem().acquire(&AcquisitionRequest {
        registered_source: root.to_path_buf(),
        authorized_identity: identity,
    })?;
    let _ = pin.close();
    Ok(Some(boundary))
}

#[allow(clippy::too_many_arguments)]
fn prune_root(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    packets: &[StoredRecord],
    tasks: &[StoredRecord],
    by_task: &BTreeMap<String, (u64, String)>,
    cutoff: SystemTime,
    seen: &mut BTreeMap<String, bool>,
    report: &mut PacketRetentionReport,
) -> Result<(), WeftonError> {
    let rows: BTreeMap<&str, &StoredRecord> =
        packets.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut names = boundary.list(Path::new(""))?;
    names.sort();
    let mut scanned = 0_usize;
    for name in names {
        if !is_packet_dir_name(&name) {
            continue;
        }
        if scanned >= MAX_SCAN_ENTRIES {
            report.batch_exhausted = true;
            break;
        }
        scanned += 1;
        let id = file_name(&name).unwrap_or_default().to_string();
        let full = root.join(&name);
        if boundary.read_link(&name)?.is_some() {
            keep(report, "symlink_escape");
            continue;
        }
        if boundary.stat(&name)?.is_none() {
            continue;
        }
        if !contained(state, root, &full, &name) {
            keep(report, "outside_root");
            continue;
        }
        let Some(row) = rows.get(id.as_str()) else {
            prune_orphan(state, boundary, root, &name, &full, &id, cutoff, report)?;
            continue;
        };
        seen.insert(id.clone(), true);
        match eligibility(row, tasks, by_task, cutoff) {
            Eligible::Remove => {
                remove_packet(state, boundary, root, &name, &full, &id, report)?;
            }
            Eligible::Keep(reason) => keep(report, reason),
        }
    }
    Ok(())
}

enum Eligible {
    Remove,
    Keep(&'static str),
}

fn eligibility(
    row: &StoredRecord,
    tasks: &[StoredRecord],
    by_task: &BTreeMap<String, (u64, String)>,
    cutoff: SystemTime,
) -> Eligible {
    let Some(task_id) = text_field(row, "task_id") else {
        return Eligible::Keep("unknown_task");
    };
    let Some(task) = tasks.iter().find(|task| task.id == task_id) else {
        return Eligible::Keep("unknown_task");
    };
    if has_pending_verdict(task) {
        return Eligible::Keep("pending_verdict");
    }
    if !is_terminal(text_field(task, "state")) {
        if by_task.get(task_id).is_some_and(|(_, id)| *id == row.id) {
            return Eligible::Keep("latest_open");
        }
        return Eligible::Keep("open_task");
    }
    match task_time(task) {
        None => Eligible::Keep("no_timestamp"),
        Some(at) if at >= cutoff => Eligible::Keep("within_limit"),
        Some(_) => Eligible::Remove,
    }
}

#[allow(clippy::too_many_arguments)]
fn remove_packet(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    name: &Path,
    full: &Path,
    id: &str,
    report: &mut PacketRetentionReport,
) -> Result<(), WeftonError> {
    if boundary.read_link(name)?.is_some() {
        keep(report, "symlink_escape");
        return Ok(());
    }
    if !contained(state, root, full, name) {
        keep(report, "outside_root");
        return Ok(());
    }
    if !report.dry_run {
        boundary.remove_tree(name)?;
        let _ = state.store().delete(PACKETS, id, None)?;
    }
    report.removed_dirs.push(RemovedPacket {
        id: id.to_string(),
        path: full.to_path_buf(),
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn prune_orphan(
    state: &dyn StatePorts,
    boundary: &dyn FilesystemBoundary,
    root: &Path,
    name: &Path,
    full: &Path,
    id: &str,
    cutoff: SystemTime,
    report: &mut PacketRetentionReport,
) -> Result<(), WeftonError> {
    let mut newest: Option<SystemTime> = None;
    for file in PAYLOAD_FILES {
        match state.filesystem().entry_stat(&full.join(file)) {
            Ok(stat) if stat.link_count == 1 => {
                newest = Some(newest.map_or(stat.modified, |at| at.max(stat.modified)));
            }
            Ok(_) => {
                keep(report, "held_lock");
                return Ok(());
            }
            Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound => {
                continue;
            }
            Err(_) => {
                keep(report, "held_lock");
                return Ok(());
            }
        }
    }
    match newest {
        None => keep(report, "no_timestamp"),
        Some(at) if at >= cutoff => keep(report, "within_limit"),
        Some(_) => {
            if boundary.read_link(name)?.is_some() {
                keep(report, "symlink_escape");
                return Ok(());
            }
            if !contained(state, root, full, name) {
                keep(report, "outside_root");
                return Ok(());
            }
            if !report.dry_run {
                boundary.remove_tree(name)?;
            }
            report.removed_dirs.push(RemovedPacket {
                id: id.to_string(),
                path: full.to_path_buf(),
            });
        }
    }
    Ok(())
}

fn prune_missing_dirs(
    state: &dyn StatePorts,
    dry_run: bool,
    packets: &[StoredRecord],
    tasks: &[StoredRecord],
    seen: &BTreeMap<String, bool>,
    cutoff: SystemTime,
    report: &mut PacketRetentionReport,
) -> Result<(), WeftonError> {
    let by_task = latest_round_by_task(packets);
    let mut ids: Vec<&str> = packets
        .iter()
        .map(|row| row.id.as_str())
        .filter(|id| !seen.contains_key(*id))
        .collect();
    ids.sort();
    for id in ids {
        let Some(row) = packets.iter().find(|row| row.id == id) else {
            continue;
        };
        match eligibility(row, tasks, &by_task, cutoff) {
            Eligible::Keep(reason) => keep(report, reason),
            Eligible::Remove => {
                if !dry_run {
                    let _ = state.store().delete(PACKETS, id, None)?;
                }
                report.removed_rows.push(id.to_string());
            }
        }
    }
    Ok(())
}

fn contained(state: &dyn StatePorts, root: &Path, full: &Path, name: &Path) -> bool {
    let (Ok(root_canon), Ok(full_canon)) = (
        state.filesystem().real_path(root),
        state.filesystem().real_path(full),
    ) else {
        return false;
    };
    if full_canon == root_canon {
        return false;
    }
    full_canon.parent() == Some(root_canon.as_path())
        && full_canon
            .file_name()
            .is_some_and(|base| Path::new(base) == name)
}

fn is_packet_dir_name(name: &Path) -> bool {
    if name.components().collect::<Vec<_>>().len() != 1 {
        return false;
    }
    let Some(text) = name.to_str() else {
        return false;
    };
    text.strip_prefix("packet-").is_some_and(valid_record_id)
}

fn valid_record_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '\0'])
        && Path::new(id)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn file_name(name: &Path) -> Option<&str> {
    if name.components().count() != 1 {
        return None;
    }
    name.to_str()?.strip_prefix("packet-")
}

fn is_terminal(state: Option<&str>) -> bool {
    matches!(state, Some("DONE" | "FAILED" | "CANCELLED"))
}

pub fn packet_task_is_terminal(state: Option<&str>) -> bool {
    is_terminal(state)
}

pub fn packet_task_close_time(task: &StoredRecord) -> Option<SystemTime> {
    task_time(task)
}

pub fn packet_task_has_pending_verdict(task: &StoredRecord) -> bool {
    has_pending_verdict(task)
}

fn has_pending_verdict(task: &StoredRecord) -> bool {
    let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") else {
        return false;
    };
    reviews.iter().any(|review| {
        let JsonValue::Object(fields) = review else {
            return false;
        };
        matches!(
            fields.get("verdict"),
            Some(JsonValue::String(verdict)) if verdict == "PENDING"
        ) || matches!(
            fields.get("state"),
            Some(JsonValue::String(state)) if state == "PENDING"
        )
    })
}

fn task_time(task: &StoredRecord) -> Option<SystemTime> {
    ["updatedAt", "updated_at", "createdAt", "created_at"]
        .iter()
        .find_map(|key| task.fields.get(*key))
        .and_then(nanos)
        .and_then(|stamp| u64::try_from(stamp / 1_000_000_000).ok())
        .and_then(|secs| std::time::UNIX_EPOCH.checked_add(Duration::from_secs(secs)))
}

fn nanos(value: &JsonValue) -> Option<i128> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) => Some(i128::from(*n) * 1_000_000),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(i128::from(*n) * 1_000_000),
        JsonValue::Number(JsonNumber::Float(n)) if n.is_finite() => {
            Some((*n * 1_000_000.0) as i128)
        }
        JsonValue::String(text) => parse_iso_time(text),
        _ => None,
    }
}

fn parse_iso_time(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
        || !matches!(bytes.last(), Some(b'Z' | b'z'))
    {
        return None;
    }
    let number = |from: usize, to: usize| {
        text.get(from..to)
            .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|part| part.parse::<i64>().ok())
    };
    let (year, month, day, hour, minute, second) = (
        number(0, 4)?,
        number(5, 7)?,
        number(8, 10)?,
        number(11, 13)?,
        number(14, 16)?,
        number(17, 19)?,
    );
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut position = 19;
    let mut fraction = 0_i64;
    if bytes.get(position) == Some(&b'.') {
        position += 1;
        let start = position;
        while bytes.get(position).is_some_and(u8::is_ascii_digit) {
            position += 1;
        }
        if position == start || position + 1 != bytes.len() {
            return None;
        }
        for index in 0..9 {
            fraction = fraction * 10
                + bytes
                    .get(start + index)
                    .filter(|_| start + index < position)
                    .map_or(0, |digit| i64::from(digit - b'0'));
        }
    } else if position + 1 != bytes.len() {
        return None;
    }
    let civil_month = if month <= 2 { month + 12 } else { month };
    let civil_year = if month <= 2 { year - 1 } else { year };
    let era = civil_year.div_euclid(400);
    let year_of_era = civil_year - era * 400;
    let day_of_year = (153 * (civil_month - 3) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146097 + day_of_era - 719468;
    Some(
        i128::from(days * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000_000_000
            + i128::from(fraction),
    )
}

fn text_field<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn number_field(record: &StoredRecord, key: &str) -> Option<u64> {
    match record.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn keep(report: &mut PacketRetentionReport, reason: &'static str) {
    report.kept += 1;
    *report.kept_by_reason.entry(reason.to_string()).or_default() += 1;
}

fn unavailable(reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "Review packet retention cannot safely determine eligibility",
        &details,
        &held_value_registry(),
    )
}

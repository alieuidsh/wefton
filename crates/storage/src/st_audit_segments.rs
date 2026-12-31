use super::{
    AuditLog, audit_io_error, genesis_hash, integrity, parent, record_hash, sync_directory,
};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
#[cfg(target_os = "linux")]
use wefton_foundation::retention_dir::{RetentionDir, quarantine_name};

#[derive(Clone)]
pub(super) struct Segment {
    pub name: String,
    pub first: u64,
    pub last: u64,
    pub hash: String,
    pub bytes: u64,
    pub sealed: u64,
    pub sealed_nanos: u32,
}
#[derive(Default)]
pub(super) struct Manifest {
    pub segments: Vec<Segment>,
    pub pending: Vec<String>,
    pub seq: u64,
    pub hash: String,
}
pub(super) fn pending_name(manifest: &Manifest, name: &str) -> bool {
    if manifest.pending.iter().any(|pending| pending == name) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if manifest
        .pending
        .iter()
        .any(|pending| quarantine_name(pending) == name)
    {
        return true;
    }
    false
}

fn invalid() -> WeftonError {
    audit_io_error(super::AUDIT_HISTORY_UNAVAILABLE)
}
fn io() -> WeftonError {
    audit_io_error("audit_write_failed")
}
fn manifest_path(log: &AuditLog) -> Result<std::path::PathBuf, WeftonError> {
    Ok(parent(log)?.join("audit-segments.json"))
}
static MANIFEST_TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) fn segment_dir(log: &AuditLog) -> Result<std::path::PathBuf, WeftonError> {
    let dir = parent(log)?.join("audit-segments");
    match std::fs::symlink_metadata(&dir) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(dir),
        _ => Err(invalid()),
    }
}
fn ensure_segment_dir(log: &AuditLog) -> Result<std::path::PathBuf, WeftonError> {
    let dir = segment_dir(log)?;
    match create_owner_only_dir(&dir) {
        Ok(()) => sync_directory(parent(log)?)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            segment_dir(log)?;
        }
        Err(_) => return Err(io()),
    }
    Ok(dir)
}

pub(super) fn create_owner_only_file(path: &Path) -> Result<(), WeftonError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|_| io())?
        .sync_all()
        .map_err(|_| io())
}

fn create_owner_only_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}
fn number(v: &serde_json::Value, key: &str) -> Result<u64, WeftonError> {
    v.get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(invalid)
}
fn string(v: &serde_json::Value, key: &str) -> Result<String, WeftonError> {
    v.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(invalid)
}
pub(super) fn load(log: &AuditLog) -> Result<Manifest, WeftonError> {
    decode_manifest(
        std::fs::read(manifest_path(log)?),
        || audit_io_error("audit_read_failed"),
        |name| Ok(segment_dir(log)?.join(name) == log._options.file),
    )
}

fn decode_manifest(
    bytes: std::io::Result<Vec<u8>>,
    read_error: impl FnOnce() -> WeftonError,
    active_name: impl Fn(&str) -> Result<bool, WeftonError>,
) -> Result<Manifest, WeftonError> {
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Manifest {
                hash: genesis_hash(),
                ..Manifest::default()
            });
        }
        Err(_) => return Err(read_error()),
    };
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let seq = number(&v, "prunedThroughSeq")?;
    let hash = string(&v, "anchorHash")?;
    let mut previous = seq;
    let mut segments = Vec::new();
    for item in v
        .get("segments")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(invalid)?
    {
        let segment = Segment {
            name: string(item, "name")?,
            first: number(item, "firstSeq")?,
            last: number(item, "lastSeq")?,
            hash: string(item, "lastHash")?,
            bytes: number(item, "bytes")?,
            sealed: number(item, "sealedAt")?,
            sealed_nanos: item
                .get("sealedAtNanos")
                .map_or(Some(0), serde_json::Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n < 1_000_000_000)
                .ok_or_else(invalid)?,
        };
        if segment.first != previous.checked_add(1).ok_or_else(invalid)?
            || segment.last < segment.first
            || segment.name != format!("audit-{}-{}.log", segment.first, segment.last)
            || segment.hash.len() != 64
            || active_name(&segment.name)?
        {
            return Err(invalid());
        }
        previous = segment.last;
        segments.push(segment);
    }
    if hash.len() != 64 {
        return Err(invalid());
    }
    let mut pending = Vec::new();
    if let Some(entries) = v.get("pendingPrune") {
        for entry in entries.as_array().ok_or_else(invalid)? {
            let name = entry.as_str().ok_or_else(invalid)?;
            let numbers = name
                .strip_prefix("audit-")
                .and_then(|s| s.strip_suffix(".log"))
                .ok_or_else(invalid)?;
            let (first, last) = numbers.split_once('-').ok_or_else(invalid)?;
            let first: u64 = first.parse().map_err(|_| invalid())?;
            let last: u64 = last.parse().map_err(|_| invalid())?;
            if first == 0
                || first > last
                || last > seq
                || name != format!("audit-{first}-{last}.log")
                || pending.iter().any(|old| old == name)
                || active_name(name)?
            {
                return Err(invalid());
            }
            pending.push(name.to_string());
        }
    }
    Ok(Manifest {
        segments,
        pending,
        seq,
        hash,
    })
}
fn rename(from: &Path, to: &Path) -> Result<(), WeftonError> {
    for attempt in 0..=3 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 3 => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(_) => return Err(io()),
        }
    }
    Err(io())
}
fn manifest_value(manifest: &Manifest) -> serde_json::Value {
    let list: Vec<_> = manifest.segments.iter().map(|s| serde_json::json!({"name":s.name,"firstSeq":s.first,"lastSeq":s.last,"lastHash":s.hash,"bytes":s.bytes,"sealedAt":s.sealed,"sealedAtNanos":s.sealed_nanos})).collect();
    serde_json::json!({"version":1,"prunedThroughSeq":manifest.seq,"anchorHash":manifest.hash,"segments":list,"pendingPrune":manifest.pending})
}

fn save(log: &AuditLog, manifest: &Manifest) -> Result<(), WeftonError> {
    let value = manifest_value(manifest);
    let path = manifest_path(log)?;
    let id = MANIFEST_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent(log)?.join(format!(
        "audit-segments.json.tmp.{}.{id}",
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp).map_err(|_| io())?;
    serde_json::to_writer(&mut file, &value).map_err(|_| io())?;
    file.write_all(b"\n").map_err(|_| io())?;
    file.sync_all().map_err(|_| io())?;
    rename(&tmp, &path)?;
    sync_directory(parent(log)?)
}
pub(super) fn scan(
    bytes: &[u8],
    seq: &mut u64,
    hash: &mut String,
    rows: &mut Vec<JsonValue>,
) -> Result<(), WeftonError> {
    if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
        return Err(integrity("audit_partial_line"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| integrity("audit_invalid_json"))?;
    for line in text.lines() {
        let value = crate::st_state_files::parse_json_text(line)
            .map_err(|_| integrity("audit_invalid_json"))?;
        let JsonValue::Object(mut fields) = value else {
            return Err(integrity("audit_invalid_record"));
        };
        let Some(JsonValue::String(next)) = fields.remove("hash") else {
            return Err(integrity("audit_invalid_record"));
        };
        *seq = seq
            .checked_add(1)
            .ok_or_else(|| integrity("audit_invalid_record"))?;
        if fields.get("seq") != Some(&JsonValue::Number(JsonNumber::Unsigned(*seq)))
            || fields.get("prev_hash") != Some(&JsonValue::String(hash.clone()))
            || record_hash(hash, &JsonValue::Object(fields.clone())) != next
        {
            return Err(integrity("audit_link_mismatch"));
        }
        *hash = next.clone();
        fields.insert("hash".into(), JsonValue::String(next));
        rows.push(JsonValue::Object(fields));
    }
    Ok(())
}
/// Scan the active (unsealed) file. A kill or full disk in the middle of the
/// single `write_all` can leave one incomplete final line; the valid prefix
/// still verifies against the hash chain, so return its length and let the
/// caller drop only that unconfirmed tail. Corruption anywhere else, or a
/// file with no valid record and no sealed anchor, stays a refusal.
pub(super) fn scan_active(
    bytes: &[u8],
    seq: &mut u64,
    hash: &mut String,
    rows: &mut Vec<JsonValue>,
) -> Result<usize, WeftonError> {
    if bytes.is_empty() || bytes.last() == Some(&b'\n') {
        scan(bytes, seq, hash, rows)?;
        return Ok(bytes.len());
    }
    let valid_len = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    if valid_len == 0 && *seq == 0 {
        return Err(integrity("audit_partial_line"));
    }
    scan(&bytes[..valid_len], seq, hash, rows)?;
    Ok(valid_len)
}

pub(super) fn recover(log: &AuditLog) -> Result<Manifest, WeftonError> {
    let mut m = load(log)?;
    let segments_dir = segment_dir(log)?;
    if !m.pending.is_empty() {
        #[cfg(target_os = "linux")]
        {
            let root = RetentionDir::open(parent(log)?).map_err(pinned_io)?;
            let dir = root.dir("audit-segments").map_err(pinned_io)?;
            for name in &m.pending {
                remove_segment(&dir, name, None)?;
            }
        }
        #[cfg(not(target_os = "linux"))]
        for name in &m.pending {
            match std::fs::remove_file(segments_dir.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(io()),
            }
        }
        sync_directory(&segments_dir)?;
        m.pending.clear();
        save(log, &m)?;
    }
    let mut unlisted = Vec::new();
    let entries = match std::fs::read_dir(&segments_dir) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(invalid()),
    };
    if let Some(entries) = entries {
        for (index, item) in entries.enumerate() {
            if index >= 100_000 {
                return Err(invalid());
            }
            let item = item.map_err(|_| audit_io_error("audit_read_failed"))?;
            let name = item.file_name().to_string_lossy().to_string();
            if !m.segments.iter().any(|s| s.name == name) {
                unlisted.push(name);
            }
        }
    }
    if !unlisted.is_empty() {
        let active_empty = match std::fs::metadata(&log._options.file) {
            Ok(meta) => meta.len() == 0,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        };
        if !active_empty || unlisted.len() != 1 {
            return Err(audit_io_error(super::AUDIT_HISTORY_UNAVAILABLE));
        }
        let bytes = std::fs::read(segments_dir.join(&unlisted[0])).map_err(|_| invalid())?;
        recover_segment(&mut m, unlisted.remove(0), &bytes)?;
        sync_directory(&segments_dir)?;
        save(log, &m)?;
    }
    if !m.segments.is_empty() && !log._options.file.exists() {
        create_owner_only_file(&log._options.file)?;
        sync_directory(parent(log)?)?;
    }
    Ok(m)
}
fn recover_segment(manifest: &mut Manifest, name: String, bytes: &[u8]) -> Result<(), WeftonError> {
    let mut seq = manifest
        .segments
        .last()
        .map_or(manifest.seq, |segment| segment.last);
    let mut hash = manifest
        .segments
        .last()
        .map_or_else(|| manifest.hash.clone(), |segment| segment.hash.clone());
    let first = seq.checked_add(1).ok_or_else(invalid)?;
    let mut rows = Vec::new();
    scan(bytes, &mut seq, &mut hash, &mut rows).map_err(|_| invalid())?;
    if rows.is_empty() || name != format!("audit-{first}-{seq}.log") {
        return Err(invalid());
    }
    let sealed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    let sealed = manifest.segments.last().map_or(sealed, |s| {
        sealed.max(Duration::new(s.sealed, s.sealed_nanos))
    });
    manifest.segments.push(Segment {
        name,
        first,
        last: seq,
        hash,
        bytes: bytes.len() as u64,
        sealed: sealed.as_secs(),
        sealed_nanos: sealed.subsec_nanos(),
    });
    Ok(())
}

pub(super) fn rotate(log: &AuditLog, tail: &super::Tail) -> Result<(), WeftonError> {
    let mut m = load(log)?;
    let first = m
        .segments
        .last()
        .map_or(m.seq, |s| s.last)
        .checked_add(1)
        .ok_or_else(invalid)?;
    let super::Tail { seq, hash } = tail;
    if *seq < first {
        return Err(invalid());
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&log._options.file)
        .map_err(|_| io())?;
    let bytes = file.metadata().map_err(|_| io())?.len();
    file.sync_all().map_err(|_| io())?;
    drop(file);
    let name = format!("audit-{first}-{seq}.log");
    let segments_dir = ensure_segment_dir(log)?;
    let destination = segments_dir.join(&name);
    if destination.exists() {
        return Err(invalid());
    }
    rename(&log._options.file, &destination)?;
    sync_directory(&segments_dir)?;
    sync_directory(parent(log)?)?;
    let sealed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    let sealed = m.segments.last().map_or(sealed, |s| {
        sealed.max(Duration::new(s.sealed, s.sealed_nanos))
    });
    m.segments.push(Segment {
        name,
        first,
        last: *seq,
        hash: hash.clone(),
        bytes,
        sealed: sealed.as_secs(),
        sealed_nanos: sealed.subsec_nanos(),
    });
    save(log, &m)?;
    create_owner_only_file(&log._options.file)?;
    sync_directory(parent(log)?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentPruneReport {
    pub removed: Vec<String>,
    pub bytes_freed: u64,
    pub within_age_limit: Vec<String>,
    pub kept_count: usize,
    pub dry_run: bool,
}

#[cfg(target_os = "linux")]
pub fn prune_sealed_segments(
    log: &AuditLog,
    max_age: Duration,
    max_total_bytes: u64,
    now: SystemTime,
    dry_run: bool,
) -> Result<SegmentPruneReport, WeftonError> {
    let root = RetentionDir::open(parent(log)?).map_err(pinned_io)?;
    prune_sealed_segments_pinned(log, &root, max_age, max_total_bytes, now, dry_run)
}

#[cfg(not(target_os = "linux"))]
pub fn prune_sealed_segments(
    log: &AuditLog,
    max_age: Duration,
    max_total_bytes: u64,
    now: SystemTime,
    dry_run: bool,
) -> Result<SegmentPruneReport, WeftonError> {
    let _guard = super::lock(log)?;
    let mut manifest = if dry_run { load(log)? } else { recover(log)? };
    super::check_layout(log)?;
    super::history(log, &mut |_| {})?;
    let report = prune_report(&manifest, max_age, max_total_bytes, now, dry_run)?;
    let count = report.removed.len();
    if !dry_run && count > 0 {
        let last = &manifest.segments[count - 1];
        manifest.seq = last.last;
        manifest.hash = last.hash.clone();
        manifest.segments.drain(..count);
        manifest.pending = report.removed.clone();
        save(log, &manifest)?;
        let segments_dir = segment_dir(log)?;
        for name in &report.removed {
            std::fs::remove_file(segments_dir.join(name)).map_err(|_| io())?;
        }
        sync_directory(&segments_dir)?;
        manifest.pending.clear();
        save(log, &manifest)?;
    }
    Ok(report)
}

fn prune_report(
    manifest: &Manifest,
    max_age: Duration,
    max_total_bytes: u64,
    now: SystemTime,
    dry_run: bool,
) -> Result<SegmentPruneReport, WeftonError> {
    let now = now.duration_since(UNIX_EPOCH).map_err(|_| invalid())?;
    let young = |segment: &Segment| {
        now.saturating_sub(Duration::new(segment.sealed, segment.sealed_nanos)) <= max_age
    };
    let mut total = manifest
        .segments
        .iter()
        .try_fold(0u64, |a, s| a.checked_add(s.bytes).ok_or_else(invalid))?;
    let mut count = 0;
    for segment in &manifest.segments {
        if young(segment) && total <= max_total_bytes {
            break;
        }
        total = total.checked_sub(segment.bytes).ok_or_else(invalid)?;
        count += 1;
    }
    let removed = &manifest.segments[..count];
    Ok(SegmentPruneReport {
        removed: removed.iter().map(|s| s.name.clone()).collect(),
        bytes_freed: removed.iter().map(|s| s.bytes).sum(),
        within_age_limit: removed
            .iter()
            .filter(|s| young(s))
            .map(|s| s.name.clone())
            .collect(),
        kept_count: manifest.segments.len() - count,
        dry_run,
    })
}

#[cfg(target_os = "linux")]
fn pinned_io(error: std::io::Error) -> WeftonError {
    let mut refusal = audit_io_error("audit_retention_path");
    refusal.message = error.to_string();
    refusal
}

#[cfg(target_os = "linux")]
pub fn prune_sealed_segments_pinned(
    log: &AuditLog,
    root: &RetentionDir,
    max_age: Duration,
    max_total_bytes: u64,
    now: SystemTime,
    dry_run: bool,
) -> Result<SegmentPruneReport, WeftonError> {
    use std::io::{self, Read};
    let basename = log
        ._options
        .file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    let lock = format!("{basename}.lock");
    let _guard = crate::st_store::acquire_pinned_audit(
        root,
        &parent(log)?.join(&lock),
        &lock,
        log._options.lock_timeout,
    )?;
    let optional = |result: io::Result<Vec<u8>>| match result {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(pinned_io(error)),
    };
    let raw = root.read("audit-segments.json");
    let read_error = raw.as_ref().err().map(io::Error::to_string);
    let mut manifest = decode_manifest(
        raw,
        || pinned_io(io::Error::other(read_error.unwrap_or_default())),
        |_| Ok(false),
    )?;
    let save = |manifest: &Manifest| {
        let mut bytes = serde_json::to_vec(&manifest_value(manifest)).map_err(|_| invalid())?;
        bytes.push(b'\n');
        root.replace("audit-segments.json", &bytes)
            .map_err(pinned_io)
    };
    if root.names().map_err(pinned_io)?.iter().any(|name| {
        (name.starts_with("audit-")
            && (name.ends_with(".log") || name.ends_with(".jsonl"))
            && name != basename)
            || name.ends_with(".gz")
    }) {
        return Err(invalid());
    }
    match root.dir("audit-archive") {
        Ok(archive) if archive.names().map_err(pinned_io)?.is_empty() => {}
        Ok(_) => return Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(pinned_io(error)),
    }
    let segments = match root.dir("audit-segments") {
        Ok(dir) => Some(dir),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && manifest.segments.is_empty()
                && manifest.pending.is_empty() =>
        {
            None
        }
        Err(error) => return Err(pinned_io(error)),
    };
    let mut active = optional(root.read(basename))?;
    if active.is_empty()
        && manifest.segments.is_empty()
        && manifest.seq == 0
        && basename == wefton_foundation::AUDIT_LOG_FILE
        && root.stat(basename).is_err()
    {
        active = optional(root.read(wefton_foundation::LEGACY_AUDIT_LOG_FILE))?;
    }

    let mut recovered = false;
    let mut ids = std::collections::BTreeMap::new();
    if let Some(dir) = &segments {
        let mut unlisted = Vec::new();
        for name in dir.names().map_err(pinned_io)? {
            // Validate every name, even those pending deletion after a crash.
            let stat = dir.stat(&name).map_err(pinned_io)?;
            if pending_name(&manifest, &name) {
                let file = dir.regular(&name).map_err(pinned_io)?;
                ids.insert(name, file);
            } else if !manifest.segments.iter().any(|segment| segment.name == name) {
                if stat.st_nlink != 1 {
                    return Err(invalid());
                }
                unlisted.push(name);
            }
        }
        if !unlisted.is_empty() {
            if dry_run || !active.is_empty() || unlisted.len() != 1 {
                return Err(invalid());
            }
            let name = unlisted.remove(0);
            let bytes = dir.read(&name).map_err(pinned_io)?;
            recover_segment(&mut manifest, name, &bytes)?;
            recovered = true;
        }
        let mut seq = manifest.seq;
        let mut hash = manifest.hash.clone();
        let mut rows = Vec::new();
        for segment in &manifest.segments {
            let mut file = dir.regular(&segment.name).map_err(pinned_io)?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(pinned_io)?;
            scan(&bytes, &mut seq, &mut hash, &mut rows)?;
            rows.clear();
            if bytes.len() as u64 != segment.bytes || seq != segment.last || hash != segment.hash {
                return Err(integrity("audit_link_mismatch"));
            }
            ids.insert(segment.name.clone(), file);
        }
        scan_active(&active, &mut seq, &mut hash, &mut rows)?;
    } else {
        scan_active(
            &active,
            &mut manifest.seq.clone(),
            &mut manifest.hash.clone(),
            &mut Vec::new(),
        )?;
    }
    let report = prune_report(&manifest, max_age, max_total_bytes, now, dry_run)?;
    if dry_run {
        return Ok(report);
    }
    if let Some(dir) = segments {
        let count = report.removed.len();
        if count > 0 {
            let last = &manifest.segments[count - 1];
            manifest.seq = last.last;
            manifest.hash.clone_from(&last.hash);
            manifest.segments.drain(..count);
            manifest.pending.extend(report.removed.iter().cloned());
        }
        if !manifest.pending.is_empty() {
            save(&manifest)?;
            for name in &manifest.pending {
                remove_segment(&dir, name, ids.get(name))?;
            }
            dir.sync().map_err(pinned_io)?;
            manifest.pending.clear();
            save(&manifest)?;
        } else if recovered {
            save(&manifest)?;
        }
    }
    Ok(report)
}

#[cfg(target_os = "linux")]
fn remove_segment(
    dir: &RetentionDir,
    name: &str,
    opened: Option<&std::fs::File>,
) -> Result<(), WeftonError> {
    use std::io::ErrorKind;
    let recovered;
    let file = if let Some(file) = opened {
        file
    } else {
        dir.restore_quarantined(name).map_err(pinned_io)?;
        recovered = match dir.regular(name) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(pinned_io(error)),
        };
        &recovered
    };
    let stat = rustix::fs::fstat(file).map_err(|error| pinned_io(error.into()))?;
    dir.remove_recoverable(name, &stat).map_err(pinned_io)
}

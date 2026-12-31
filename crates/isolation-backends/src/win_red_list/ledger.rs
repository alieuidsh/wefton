//! Ledger records: write, strip, settle, reconcile, and audit.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::WeftonError;

use super::{
    LEDGER_DIR, LEDGER_FORMAT, LEDGER_LOCK, LedgerAudit, MAX_ENTRIES, MAX_RECORD_BYTES,
    RECORD_SUFFIX, ReconcileReport, at, key, ledger_dir, lock, native, refused, under,
};

/// One recorded object: where it was, which object it is, the flags of the entry, and how many
/// equal entries it carried before (those are not wefton's and are never removed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    pub(super) path: PathBuf,
    pub(super) identity: native::Identity,
    pub(super) flags: u8,
    pub(super) present: usize,
    /// When the hold that wrote the entry started (Windows file time): objects below a held
    /// folder created after it can only have got a copy of the entry from wefton.
    pub(super) since: u64,
}

/// One hold's record: a header line, then one line per object, all durable before the first
/// entry is written.
#[derive(Debug, Clone)]
pub(super) struct Record {
    pub(super) name: String,
    pid: u32,
    creation: u64,
    pub(super) sid: String,
    pub(super) held: Vec<Held>,
}

pub(super) fn header_line(pid: u32, creation: u64, sid: &str) -> String {
    serde_json::json!({
        "format": LEDGER_FORMAT,
        "pid": pid,
        "creation": creation.to_string(),
        "sid": sid,
    })
    .to_string()
}

pub(super) fn object_line(held: &Held) -> String {
    serde_json::json!({
        "path": held.path.to_string_lossy(),
        "volume": format!("{:x}", held.identity.volume),
        "fileId": format!("{:x}", held.identity.file_id),
        "directory": held.identity.directory,
        "flags": held.flags,
        "present": held.present,
        "since": held.since.to_string(),
    })
    .to_string()
}

fn record_name_valid(name: &str) -> bool {
    name.strip_suffix(RECORD_SUFFIX).is_some_and(|stem| {
        let parts: Vec<&str> = stem.split('-').collect();
        parts.len() == 3
            && parts.iter().all(|part| {
                !part.is_empty() && part.len() <= 20 && part.bytes().all(|b| b.is_ascii_digit())
            })
    })
}

fn parse_held(value: &serde_json::Value) -> Option<Held> {
    let flags = u8::try_from(value.get("flags")?.as_u64()?).ok()?;
    let directory = value.get("directory")?.as_bool()?;
    let expected = if directory {
        native::FOLDER_FLAGS
    } else {
        native::FILE_FLAGS
    };
    if flags != expected {
        return None;
    }
    Some(Held {
        path: PathBuf::from(value.get("path")?.as_str()?),
        identity: native::Identity {
            volume: u64::from_str_radix(value.get("volume")?.as_str()?, 16).ok()?,
            file_id: u128::from_str_radix(value.get("fileId")?.as_str()?, 16).ok()?,
            directory,
            link: false,
        },
        flags,
        present: usize::try_from(value.get("present")?.as_u64()?).ok()?,
        since: value.get("since")?.as_str()?.parse().ok()?,
    })
}

/// Parses a record strictly. A last line without its newline is a write cut short by a crash:
/// no entry follows a line before it is durable, so it is ignored. Anything else that does not
/// parse makes the record damaged.
pub(super) fn parse_record(name: &str, bytes: &[u8]) -> Option<Record> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines: Vec<&str> = text.split('\n').collect();
    // The text after the last newline: empty for a complete record, a torn line otherwise.
    lines.pop();
    let mut lines = lines.into_iter();
    let header: serde_json::Value = serde_json::from_str(lines.next()?).ok()?;
    if header.get("format")?.as_str()? != LEDGER_FORMAT {
        return None;
    }
    let sid = header.get("sid")?.as_str()?.to_owned();
    if !sid.starts_with("S-1-") {
        return None;
    }
    let mut record = Record {
        name: name.to_owned(),
        pid: u32::try_from(header.get("pid")?.as_u64()?).ok()?,
        creation: header.get("creation")?.as_str()?.parse().ok()?,
        sid,
        held: Vec::new(),
    };
    for line in lines {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        record.held.push(parse_held(&value)?);
    }
    Some(record)
}

/// Every record in the ledger. A file that is not a valid record refuses (fail closed).
pub(super) fn read_records(dir: &Path) -> Result<Vec<Record>, WeftonError> {
    let entries =
        std::fs::read_dir(dir).map_err(|_| refused("red_list_ledger_unavailable", Some(dir)))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| refused("red_list_ledger_unavailable", Some(dir)))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == LEDGER_LOCK {
            continue;
        }
        let damaged = || refused("red_list_ledger_damaged", Some(&path));
        if !record_name_valid(&name) {
            return Err(damaged());
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|_| damaged())?;
        if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
            return Err(damaged());
        }
        let bytes = std::fs::read(&path).map_err(|_| damaged())?;
        out.push(parse_record(&name, &bytes).ok_or_else(damaged)?);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Appends lines to a record and makes them durable before returning.
fn append_lines(dir: &Path, name: &str, lines: &[String]) -> Result<(), WeftonError> {
    let path = dir.join(name);
    let fail = || refused("red_list_ledger_unavailable", Some(&path));
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(|_| fail())?;
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|_| fail())
}

fn volume_root(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut root = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
            _ => break,
        }
    }
    (!root.as_os_str().is_empty()).then_some(root)
}

/// Where the recorded object is now: its recorded path when that is still the same object,
/// else wherever it was moved on its volume; `None` only when the volume answers that it no
/// longer exists. An object that cannot be opened, or a volume that is not there, is an error
/// (the record stays, so a later repair can still find the entry).
fn locate(held: &Held) -> Result<Option<PathBuf>, WeftonError> {
    let unavailable = || refused("red_list_cleanup_incomplete", Some(&held.path));
    match native::open(&held.path, native::READ_ACCESS) {
        native::Opened::Found(handle) => {
            let found = native::identity(&handle).map_err(at(&held.path))?;
            if found.volume == held.identity.volume && found.file_id == held.identity.file_id {
                return Ok(Some(held.path.clone()));
            }
        }
        native::Opened::Missing => {}
        native::Opened::Denied => return Err(unavailable()),
    }
    let hint = volume_root(&held.path).ok_or_else(unavailable)?;
    match native::open_by_id(&hint, &held.identity, native::READ_ACCESS) {
        native::Opened::Found(handle) => native::final_path(&handle)
            .map(Some)
            .ok_or_else(unavailable),
        native::Opened::Missing => Ok(None),
        native::Opened::Denied => Err(unavailable()),
    }
}

/// Removes the inherited copies of a folder entry from everything below `path`. Folders in
/// `owned` carried an equal entry of their own before the hold: copies below them may be the
/// owner's, so they are left alone.
fn strip_inherited_below(
    path: &Path,
    since: u64,
    sid: &native::Sid,
    owned: &BTreeSet<(u64, u128)>,
    recorded: &BTreeSet<(u64, u128)>,
    removed: &mut usize,
    remaining: &mut usize,
) -> Result<(), WeftonError> {
    let mut pending = vec![path.to_owned()];
    while let Some(dir) = pending.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|_| refused("red_list_cleanup_incomplete", Some(&dir)))?;
        for entry in entries {
            let entry = entry.map_err(|_| refused("red_list_cleanup_incomplete", Some(&dir)))?;
            let child = entry.path();
            *remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| refused("red_list_cleanup_incomplete", Some(&child)))?;
            let handle = match native::open(&child, native::WRITE_ACCESS) {
                native::Opened::Found(handle) => handle,
                native::Opened::Missing => continue,
                native::Opened::Denied => {
                    return Err(refused("red_list_cleanup_incomplete", Some(&child)));
                }
            };
            let identity = native::identity(&handle).map_err(at(&child))?;
            let id = (identity.volume, identity.file_id);
            if owned.contains(&id) {
                continue;
            }
            let created_during =
                !recorded.contains(&id) && native::created(&handle).map_err(at(&child))? >= since;
            *removed += native::remove_inherited(&handle, sid, identity.directory, created_during)
                .map_err(at(&child))?;
            if identity.directory && !identity.link {
                pending.push(child);
            }
        }
    }
    Ok(())
}

/// Removes exactly the entries `record` answers for. Per object: as many entries as its lines
/// added, never going below the number of equal entries it carried before (so an equal entry
/// wefton did not add stays, and running this twice removes nothing more). Below each recorded
/// folder, the copies inheritance made of its entry go too.
pub(super) fn strip_record(dir: &Path, record: &Record) -> Result<usize, WeftonError> {
    let sid = native::Sid::parse(&record.sid)
        .map_err(|_| refused("red_list_ledger_damaged", Some(&dir.join(&record.name))))?;
    let mut objects: BTreeMap<(u64, u128), Vec<&Held>> = BTreeMap::new();
    for held in &record.held {
        objects
            .entry((held.identity.volume, held.identity.file_id))
            .or_default()
            .push(held);
    }
    let owned: BTreeSet<(u64, u128)> = record
        .held
        .iter()
        .filter(|held| held.identity.directory && held.present > 0)
        .map(|held| (held.identity.volume, held.identity.file_id))
        .collect();
    let recorded: BTreeSet<(u64, u128)> = objects.keys().copied().collect();
    let mut removed = 0;
    let mut remaining = MAX_ENTRIES;
    let mut folders: Vec<(PathBuf, u64)> = Vec::new();
    for (id, lines) in &objects {
        let held = lines[0];
        let Some(path) = locate(held)? else {
            continue;
        };
        let handle = match native::open(&path, native::WRITE_ACCESS) {
            native::Opened::Found(handle) => handle,
            native::Opened::Missing => continue,
            native::Opened::Denied => {
                return Err(refused("red_list_cleanup_incomplete", Some(&path)));
            }
        };
        let floor = lines.iter().map(|line| line.present).min().unwrap_or(0);
        let now = native::count_equal(&handle, &sid, held.flags).map_err(at(&path))?;
        for _ in 0..now.saturating_sub(floor).min(lines.len()) {
            removed += native::remove_exact(&handle, &sid, held.flags).map_err(at(&path))?;
        }
        if held.identity.directory && !owned.contains(id) {
            let since = lines.iter().map(|line| line.since).min().unwrap_or(0);
            folders.push((path, since));
        }
    }
    // Inherited copies: walk each recorded folder once (not again from a recorded subfolder).
    folders.sort_by_key(|(path, _)| key(path));
    let mut walked: Vec<String> = Vec::new();
    for (folder, since) in folders {
        let folder_key = key(&folder);
        if walked.iter().any(|outer| under(&folder_key, outer)) {
            continue;
        }
        strip_inherited_below(
            &folder,
            since,
            &sid,
            &owned,
            &recorded,
            &mut removed,
            &mut remaining,
        )?;
        walked.push(folder_key);
    }
    Ok(removed)
}

pub(super) enum Settled {
    /// The entries were removed (how many).
    Removed(usize),
    /// A running launch of the same agent took the entries over.
    Transferred,
}

/// Ends `record`: hands its entries to a running launch of the same agent when there is one
/// (that launch still needs them), else removes them. The record file goes only on success.
pub(super) fn settle(
    dir: &Path,
    record: &Record,
    records: &[Record],
) -> Result<Settled, WeftonError> {
    let heir = records.iter().find(|other| {
        other.name != record.name
            && other.sid.eq_ignore_ascii_case(&record.sid)
            && native::owner_alive(other.pid, other.creation) != Some(false)
    });
    let path = dir.join(&record.name);
    let outcome = match heir {
        Some(heir) => {
            let lines: Vec<String> = record.held.iter().map(object_line).collect();
            if !lines.is_empty() {
                append_lines(dir, &heir.name, &lines)?;
            }
            Settled::Transferred
        }
        None => Settled::Removed(strip_record(dir, record)?),
    };
    std::fs::remove_file(&path).map_err(|_| refused("red_list_ledger_unavailable", Some(&path)))?;
    Ok(outcome)
}

pub(super) fn reconcile_locked(dir: &Path) -> Result<ReconcileReport, WeftonError> {
    let mut report = ReconcileReport::default();
    for record in read_records(dir)? {
        if native::owner_alive(record.pid, record.creation) != Some(false) {
            report.kept += 1;
            continue;
        }
        // Read again: an earlier transfer may have appended to a record of this list.
        let current = read_records(dir)?;
        let Some(record) = current.iter().find(|found| found.name == record.name) else {
            continue;
        };
        match settle(dir, record, &current) {
            Ok(Settled::Removed(_)) => report.repaired += 1,
            Ok(Settled::Transferred) => report.transferred += 1,
            Err(_) => report.failed += 1,
        }
    }
    Ok(report)
}

/// Repairs launches that ended without removing their entries (their owner process is gone).
/// A damaged record refuses, naming the file.
pub fn reconcile(data_root: &Path) -> Result<ReconcileReport, WeftonError> {
    if std::fs::symlink_metadata(data_root.join(LEDGER_DIR)).is_err() {
        return Ok(ReconcileReport::default());
    }
    let dir = ledger_dir(data_root)?;
    let _lock = lock(&dir)?;
    reconcile_locked(&dir)
}

/// What the ledger holds, for `doctor`; changes nothing.
pub fn audit(data_root: &Path) -> Result<LedgerAudit, WeftonError> {
    let dir = data_root.join(LEDGER_DIR);
    let mut report = LedgerAudit::default();
    if std::fs::symlink_metadata(&dir).is_err() {
        return Ok(report);
    }
    report.present = true;
    if native::verify_owner_only_dir(&dir).is_err() {
        report.untrusted = Some(dir);
        return Ok(report);
    }
    let _lock = lock(&dir)?;
    let entries =
        std::fs::read_dir(&dir).map_err(|_| refused("red_list_ledger_unavailable", Some(&dir)))?;
    for entry in entries {
        let entry = entry.map_err(|_| refused("red_list_ledger_unavailable", Some(&dir)))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == LEDGER_LOCK {
            continue;
        }
        let parsed = if record_name_valid(&name) {
            std::fs::read(entry.path())
                .ok()
                .and_then(|bytes| parse_record(&name, &bytes))
        } else {
            None
        };
        match parsed {
            None => report.damaged.push(entry.path()),
            Some(record) if native::owner_alive(record.pid, record.creation) == Some(false) => {
                report.ended += 1;
            }
            Some(_) => report.running += 1,
        }
    }
    report.damaged.sort();
    Ok(report)
}

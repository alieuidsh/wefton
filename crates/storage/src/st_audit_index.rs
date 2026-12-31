//! Where the audit log ends and which outbox keys it holds, so that one more event costs the
//! same however long the log is. Everything here is worked out from the log and may be thrown
//! away: the log is the evidence, and full verification does not use the index.
//!
//! A file of the log counts as proved while its stamp (size, inode, times) is the one written
//! down after it was last proved or written. From the first file that does not fit, everything
//! up to the end is proved again. The log is synced before the index, so the index can be behind
//! the log but never ahead of it. Without Unix change times, readers and writers prove the
//! whole log and writers keep the keys in memory for the duration of the operation.

use super::audit_segments::{Manifest, create_owner_only_file, load, scan, segment_dir};
use super::{AuditLog, audit_io_error, integrity, parent, record_key, stored_record, sync_log};
use crate::st_store::{sqlite_engine, sqlite_migrate};
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::{JsonValue, WeftonError};

const INDEX_FILE: &str = "audit-index.db";
const FORMAT: i64 = 1;
const DB_TIMEOUT: Duration = Duration::from_millis(200);

#[cfg(test)]
thread_local! {
    pub(super) static FILES_PROVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The last record of the log; `seq` 0 and the genesis hash before the first one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Tail {
    pub seq: u64,
    pub hash: String,
}

/// One file of the log: the records after `start` up to `end`.
struct Part {
    name: String,
    path: PathBuf,
    start: Tail,
    end: Tail,
    bytes: u64,
}

pub(super) struct Index {
    log: AuditLog,
    db: Connection,
    parts: Vec<Part>,
    /// A record is in the log but not in here: nothing more is written, and the stamp that no
    /// longer fits makes the next opener prove the active file again.
    behind: bool,
}

enum Fault {
    Log(WeftonError),
    Index(rusqlite::Error),
    Admission(WeftonError),
}
impl From<WeftonError> for Fault {
    fn from(error: WeftonError) -> Self {
        Self::Log(error)
    }
}
impl From<rusqlite::Error> for Fault {
    fn from(error: rusqlite::Error) -> Self {
        Self::Index(error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    File,
    Anew,
    Memory,
}

fn int(value: u64) -> Result<i64, WeftonError> {
    i64::try_from(value).map_err(|_| integrity("audit_invalid_record"))
}

fn read_failed<T>(_: T) -> WeftonError {
    audit_io_error("audit_read_failed")
}

/// File length and, on Unix, the stamp used to recognize a previously proved file.
/// `None`: there is no file.
fn stamp(path: &Path) -> Result<Option<(u64, String)>, WeftonError> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(read_failed(error)),
    };
    #[cfg(unix)]
    let text = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}.{}:{}.{}",
            meta.ino(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        )
    };
    #[cfg(not(unix))]
    let text = String::new();
    Ok(Some((meta.len(), text)))
}

fn parts(log: &AuditLog, manifest: &Manifest) -> Result<Vec<Part>, WeftonError> {
    let mut start = Tail {
        seq: manifest.seq,
        hash: manifest.hash.clone(),
    };
    let dir = segment_dir(log)?;
    let mut parts = Vec::with_capacity(manifest.segments.len() + 1);
    for segment in &manifest.segments {
        let end = Tail {
            seq: segment.last,
            hash: segment.hash.clone(),
        };
        parts.push(Part {
            name: segment.name.clone(),
            path: dir.join(&segment.name),
            start: std::mem::replace(&mut start, end.clone()),
            end,
            bytes: segment.bytes,
        });
    }
    let file = &log._options.file;
    parts.push(Part {
        name: file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| audit_io_error("audit_path_invalid"))?,
        path: file.clone(),
        end: start.clone(),
        start,
        bytes: 0,
    });
    Ok(parts)
}

impl Index {
    /// For a writer that holds the audit lock and has checked the layout: the index, brought up
    /// to the end of the log. A torn last line is cut from the active file. A fault of the index
    /// itself is never an answer: it is made again, in memory when it cannot be written.
    pub(super) fn refreshed(
        log: &AuditLog,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Self, WeftonError> {
        Self::made(log, Place::File, on_read)
    }

    fn made(
        log: &AuditLog,
        mut place: Place,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Self, WeftonError> {
        if !cfg!(unix) {
            place = Place::Memory;
        }
        loop {
            let made = Self::open(log, place).and_then(|mut index| {
                index.refresh(on_read)?;
                Ok(index)
            });
            place = match made {
                Ok(index) => return Ok(index),
                Err(Fault::Log(error)) => return Err(error),
                Err(Fault::Admission(error))
                    if wefton_foundation::core_error::is_schema_write_refusal(&error) =>
                {
                    return Err(error);
                }
                Err(Fault::Index(_) | Fault::Admission(_)) if place == Place::Memory => {
                    return Err(audit_io_error("audit_index_failed"));
                }
                Err(Fault::Index(error)) if place == Place::File && damaged(&error) => Place::Anew,
                Err(Fault::Index(_) | Fault::Admission(_)) => Place::Memory,
            };
        }
    }

    /// For a reader that holds the audit lock: the index when it fits the log as it stands.
    /// Changes nothing.
    pub(super) fn current(
        log: &AuditLog,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Option<Self>, WeftonError> {
        if !cfg!(unix) {
            return Ok(None);
        }
        let path = parent(log)?.join(INDEX_FILE);
        if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
            return Ok(None);
        }
        let fitting = connect(&path, false).map_err(Fault::from).and_then(|db| {
            if db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? != FORMAT {
                return Ok(None);
            }
            let mut index = Self::on(log, db);
            Ok((index.first_unproved(on_read)? == index.parts.len()).then_some(index))
        });
        match fitting {
            Ok(index) => Ok(index),
            Err(Fault::Index(_) | Fault::Admission(_)) => Ok(None),
            Err(Fault::Log(error)) => Err(error),
        }
    }

    fn on(log: &AuditLog, db: Connection) -> Self {
        Self {
            log: log.clone(),
            db,
            parts: Vec::new(),
            behind: false,
        }
    }

    fn open(log: &AuditLog, place: Place) -> Result<Self, Fault> {
        let path = parent(log)?.join(INDEX_FILE);
        let unusable = || Fault::Index(rusqlite::Error::InvalidPath(path.clone()));
        let missing = std::fs::symlink_metadata(&path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        if place == Place::Anew || (place == Place::File && missing) {
            for end in ["-wal", "-shm", "-journal", ""] {
                let mut name = path.clone().into_os_string();
                name.push(end);
                match std::fs::remove_file(name) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(unusable()),
                }
            }
        }
        let db = if place == Place::Memory {
            Connection::open_in_memory()?
        } else {
            if missing || place == Place::Anew {
                create_owner_only_file(&path).map_err(|_| unusable())?;
            } else if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
                return Err(unusable());
            }
            connect(&path, true)?
        };
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        sqlite_engine::check_write_format(&db, sqlite_engine::Budget::new(DB_TIMEOUT))
            .map_err(Fault::Admission)?;
        if version != FORMAT {
            let tx = begin_write(&db)?;
            tx.execute_batch(
                "DROP TABLE IF EXISTS files;
                 DROP TABLE IF EXISTS events;
                 CREATE TABLE files(name TEXT PRIMARY KEY, start_seq INTEGER NOT NULL,
                   start_hash TEXT NOT NULL, end_seq INTEGER NOT NULL, end_hash TEXT NOT NULL,
                   bytes INTEGER NOT NULL, stamp TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE events(seq INTEGER PRIMARY KEY, at INTEGER NOT NULL,
                   action TEXT NOT NULL, key TEXT);
                 CREATE INDEX events_key ON events(key) WHERE key IS NOT NULL;
                 CREATE INDEX events_action ON events(action, seq);",
            )?;
            tx.pragma_update(None, "user_version", FORMAT)?;
            sqlite_migrate::publish_format(&tx).map_err(Fault::Admission)?;
            tx.commit()?;
            // EXCLUSIVE retains the database lock across commit. For a file
            // created here the audit lock also guards its publication.
            db.pragma_update(None, "journal_mode", "WAL")?;
        }
        Ok(Self::on(log, db))
    }

    /// Reads which files the log has now and gives the number of the first one that is not the
    /// file that was proved; `parts.len()` when all of them are.
    fn first_unproved(&mut self, on_read: &mut dyn FnMut(u64)) -> Result<usize, Fault> {
        self.parts = parts(&self.log, &load(&self.log)?)?;
        if !cfg!(unix) {
            return Ok(0);
        }
        let active = self.parts.len() - 1;
        let mut query = self.db.prepare(
            "SELECT start_seq,start_hash,end_seq,end_hash,bytes,stamp FROM files WHERE name=?1",
        )?;
        for (number, part) in self.parts.iter_mut().enumerate() {
            let known = query
                .query_row([&part.name], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })
                .optional()?;
            let Some((start_seq, start_hash, end_seq, end_hash, bytes, proved)) = known else {
                return Ok(number);
            };
            let end = Tail {
                seq: end_seq.unsigned_abs(),
                hash: end_hash,
            };
            let bytes = bytes.unsigned_abs();
            if number == active {
                part.end = end.clone();
                part.bytes = bytes;
            }
            if start_seq.unsigned_abs() != part.start.seq
                || start_hash != part.start.hash
                || end != part.end
                || bytes != part.bytes
                || stamp(&part.path)? != Some((bytes, proved))
            {
                return Ok(number);
            }
        }
        drop(query);
        // The stamp says that nobody wrote; the last record itself says it once more.
        let last = &self.parts[active];
        if last.end.seq > last.start.seq
            && self
                .read(last, last.end.seq, last.end.seq, on_read)
                .is_err()
        {
            return Ok(active);
        }
        Ok(self.parts.len())
    }

    fn refresh(&mut self, on_read: &mut dyn FnMut(u64)) -> Result<(), Fault> {
        let first = self.first_unproved(on_read)?;
        let known: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))?;
        if first == self.parts.len() && known.unsigned_abs() == self.parts.len() as u64 {
            return Ok(());
        }
        let pruned = int(self.parts[0].start.seq)?;
        let proved = int(match self.parts.get(first) {
            Some(part) => part.start.seq,
            None => self.tail().seq,
        })?;
        let kept: std::collections::BTreeSet<&str> = self.parts[..first]
            .iter()
            .map(|part| part.name.as_str())
            .collect();
        let tx = begin_write(&self.db)?;
        {
            let names: Vec<String> = tx
                .prepare("SELECT name FROM files")?
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            for name in names.iter().filter(|name| !kept.contains(name.as_str())) {
                tx.execute("DELETE FROM files WHERE name=?1", [name])?;
            }
            tx.execute(
                "DELETE FROM events WHERE seq<=?1 OR seq>?2",
                params![pruned, proved],
            )?;
        }
        let active = self.parts.len() - 1;
        for number in first..self.parts.len() {
            prove(
                &tx,
                &self.log,
                &mut self.parts[number],
                number == active,
                on_read,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn tail(&self) -> &Tail {
        &self.parts[self.parts.len() - 1].end
    }

    pub(super) fn is_empty(&self) -> bool {
        self.parts[0].start.seq == self.tail().seq
    }

    /// The records `from` to `to` of one file. They are chained to each other, and to the
    /// proved end of the file when they reach it.
    fn read(
        &self,
        part: &Part,
        from: u64,
        to: u64,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<JsonValue>, Fault> {
        use std::io::{Read, Seek, SeekFrom};
        let place = |seq: u64| -> Result<u64, Fault> {
            Ok(self
                .db
                .query_row("SELECT at FROM events WHERE seq=?1", [int(seq)?], |row| {
                    row.get::<_, i64>(0)
                })?
                .unsigned_abs())
        };
        let start = place(from)?;
        let end = if to == part.end.seq {
            part.bytes
        } else {
            place(to + 1)?
        };
        let mut file = std::fs::File::open(&part.path).map_err(read_failed)?;
        file.seek(SeekFrom::Start(start)).map_err(read_failed)?;
        let mut bytes = Vec::new();
        file.take(end.saturating_sub(start))
            .read_to_end(&mut bytes)
            .map_err(read_failed)?;
        on_read(bytes.len() as u64);
        let mut hash = if from == part.start.seq + 1 {
            part.start.hash.clone()
        } else {
            let first = bytes.split(|byte| *byte == b'\n').next().unwrap_or(&[]);
            serde_json::from_slice::<serde_json::Value>(first)
                .ok()
                .and_then(|row| row.get("prev_hash")?.as_str().map(str::to_string))
                .ok_or_else(|| integrity("audit_invalid_record"))?
        };
        let mut seq = from - 1;
        let mut rows = Vec::new();
        scan(&bytes, &mut seq, &mut hash, &mut rows)?;
        if seq != to || (to == part.end.seq && hash != part.end.hash) {
            return Err(integrity("audit_link_mismatch").into());
        }
        Ok(rows)
    }

    /// All records after `after`. `None`: the index does not fit after all.
    pub(super) fn since(&self, after: u64, on_read: &mut dyn FnMut(u64)) -> Option<Vec<JsonValue>> {
        let mut rows = Vec::new();
        for part in &self.parts {
            let from = after.max(part.start.seq).saturating_add(1);
            if from <= part.end.seq {
                rows.extend(self.read(part, from, part.end.seq, on_read).ok()?);
            }
        }
        Some(rows)
    }

    /// All records of these actions, oldest first. `None`: the index does not fit after all.
    pub(super) fn of_actions(
        &self,
        actions: &[&str],
        on_read: &mut dyn FnMut(u64),
    ) -> Option<Vec<JsonValue>> {
        let mut found = Vec::new();
        let mut query = self
            .db
            .prepare("SELECT seq FROM events WHERE action=?1 AND seq>?2")
            .ok()?;
        let pruned = int(self.parts[0].start.seq).ok()?;
        for action in actions {
            for seq in query
                .query_map(params![action, pruned], |row| row.get::<_, i64>(0))
                .ok()?
            {
                found.push(seq.ok()?.unsigned_abs());
            }
        }
        found.sort_unstable();
        found.dedup();
        let mut rows = Vec::with_capacity(found.len());
        for seq in found {
            rows.extend(self.one(seq, on_read).ok()?);
        }
        Some(rows)
    }

    fn one(&self, seq: u64, on_read: &mut dyn FnMut(u64)) -> Result<Vec<JsonValue>, Fault> {
        let part = self
            .parts
            .iter()
            .find(|part| part.start.seq < seq && seq <= part.end.seq)
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        self.read(part, seq, seq, on_read)
    }

    /// The records with this outbox key: none, one, or two when the log holds it more than once.
    pub(super) fn find(&mut self, key: &str) -> Result<Vec<JsonValue>, WeftonError> {
        if let Ok(rows) = self.look_up(key) {
            return Ok(rows);
        }
        // The index names a record that is not there or cannot be read itself.
        *self = Self::made(&self.log, Place::Anew, &mut |_| {})?;
        self.look_up(key).map_err(|fault| match fault {
            Fault::Log(error) | Fault::Admission(error) => error,
            Fault::Index(_) => audit_io_error("audit_index_failed"),
        })
    }

    fn look_up(&self, key: &str) -> Result<Vec<JsonValue>, Fault> {
        let mut query = self
            .db
            .prepare("SELECT seq FROM events WHERE key=?1 ORDER BY seq LIMIT 2")?;
        let mut rows = Vec::new();
        for seq in query.query_map([key], |row| row.get::<_, i64>(0))? {
            rows.extend(self.one(seq?.unsigned_abs(), &mut |_| {})?);
        }
        if rows.iter().any(|row| record_key(row) != Some(key)) {
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        }
        Ok(rows)
    }

    /// Takes in the record that was just written and synced after `tail()`.
    pub(super) fn wrote(&mut self, record: &wefton_state_ports::audit::AuditRecord) {
        if self.note(record).is_err() {
            self.behind = true;
        }
        let last = self.parts.len() - 1;
        self.parts[last].end = Tail {
            seq: record.seq,
            hash: record.hash.clone(),
        };
    }

    fn note(&mut self, record: &wefton_state_ports::audit::AuditRecord) -> Result<(), Fault> {
        if self.behind {
            return Ok(());
        }
        let line = super::canonical_json(&record.raw).len() as u64 + 1;
        let last = self.parts.len() - 1;
        let path = self.parts[last].path.clone();
        let changed = || Fault::Log(integrity("audit_link_mismatch"));
        let (size, now) = stamp(&path)?.ok_or_else(changed)?;
        let tx = begin_write(&self.db)?;
        if size == line && self.parts[last].bytes > 0 {
            // The file was full: it is a sealed one now and this record began the next.
            let mut fresh = parts(&self.log, &load(&self.log)?)?;
            let next = fresh.pop().ok_or_else(changed)?;
            let sealed = fresh.pop().ok_or_else(changed)?;
            let (bytes, proved) = stamp(&sealed.path)?.ok_or_else(changed)?;
            if sealed.end != self.parts[last].end || bytes != self.parts[last].bytes {
                return Err(changed());
            }
            tx.execute("DELETE FROM files WHERE name=?1", [&next.name])?;
            put_file(&tx, &sealed, &proved)?;
            self.parts[last] = sealed;
            self.parts.push(next);
        }
        let part = self.parts.last_mut().ok_or_else(changed)?;
        let at = part.bytes;
        if at + line != size {
            return Err(changed());
        }
        part.bytes = size;
        part.end = Tail {
            seq: record.seq,
            hash: record.hash.clone(),
        };
        put_event(
            &mut tx.prepare(PUT_EVENT)?,
            record.seq,
            at,
            &record.action,
            record_key(&record.raw),
        )?;
        put_file(&tx, part, &now)?;
        tx.commit()?;
        Ok(())
    }
}

/// Reads one file from its first record to its last and writes down what it holds.
fn prove(
    db: &Connection,
    log: &AuditLog,
    part: &mut Part,
    active: bool,
    on_read: &mut dyn FnMut(u64),
) -> Result<(), Fault> {
    #[cfg(test)]
    FILES_PROVED.with(|count| count.set(count.get() + 1));
    // Taken before the bytes: a write that falls between the two leaves a stamp that does not fit.
    let before = stamp(&part.path)?;
    let bytes = match std::fs::read(&part.path) {
        Ok(bytes) => bytes,
        Err(error) if active && error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(read_failed(error).into()),
    };
    on_read(bytes.len() as u64);
    if !active && bytes.len() as u64 != part.bytes {
        return Err(integrity("audit_link_mismatch").into());
    }
    let mut end = part.start.clone();
    let mut at = 0;
    let mut row = Vec::new();
    let mut insert = db.prepare(PUT_EVENT)?;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        // A kill or a full disk in the middle of a write leaves the last line of the active file
        // without its end. A file with nothing else in it, and nothing before it, is no log.
        if active && line.last() != Some(&b'\n') && end.seq > 0 {
            break;
        }
        scan(line, &mut end.seq, &mut end.hash, &mut row)?;
        for value in row.drain(..) {
            let record = stored_record(&value)?;
            put_event(
                &mut insert,
                record.seq,
                at,
                &record.action,
                record_key(&value),
            )?;
        }
        at += line.len() as u64;
    }
    if !active && end != part.end {
        return Err(integrity("audit_link_mismatch").into());
    }
    let mut proved = before;
    if at < bytes.len() as u64 {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&part.path)
            .and_then(|file| file.set_len(at).and_then(|()| file.sync_all()))
            .map_err(|_| audit_io_error("audit_write_failed"))?;
        proved = stamp(&part.path)?;
    }
    part.end = end;
    part.bytes = at;
    if active && at > 0 {
        // The last writer may have died between its write and its sync.
        sync_log(log)?;
    }
    match proved {
        Some((_, proved)) => put_file(db, part, &proved),
        None => Ok(()),
    }
}

const PUT_EVENT: &str = "INSERT INTO events(seq,at,action,key) VALUES(?1,?2,?3,?4)";

fn put_event(
    insert: &mut rusqlite::Statement<'_>,
    seq: u64,
    at: u64,
    action: &str,
    key: Option<&str>,
) -> Result<(), Fault> {
    insert.execute(params![int(seq)?, int(at)?, action, key])?;
    Ok(())
}

fn put_file(db: &Connection, part: &Part, stamp: &str) -> Result<(), Fault> {
    db.execute(
        "INSERT OR REPLACE INTO files VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            part.name,
            int(part.start.seq)?,
            part.start.hash,
            int(part.end.seq)?,
            part.end.hash,
            int(part.bytes)?,
            stamp
        ],
    )?;
    Ok(())
}

/// Every use is under the audit lock, so the file is taken for this connection alone. Nothing in
/// it is synced per event: a lost end is read again from the log.
fn connect(path: &Path, write: bool) -> rusqlite::Result<Connection> {
    let db = sqlite_engine::open_write_connection(path, false)?;
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )?;
    db.busy_timeout(DB_TIMEOUT)?;
    db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    if write {
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "wal_autocheckpoint", 200)?;
        db.pragma_update(None, "journal_size_limit", 1 << 20)?;
    } else {
        db.pragma_update(None, "query_only", true)?;
    }
    Ok(db)
}

fn begin_write(db: &Connection) -> Result<rusqlite::Transaction<'_>, Fault> {
    // The audit lock orders access even when the caller also owns a writer
    // for the records DB. The cache gets its own SQLite admission check.
    sqlite_engine::begin_write(db, sqlite_engine::Budget::new(DB_TIMEOUT)).map_err(Fault::Admission)
}

/// A missing index is normal. A failed admission or a damaged index must
/// be visible to the maintenance command.
pub(super) fn checkpoint_file(dir: &Path) -> Result<super::AuditIndexCheckpoint, WeftonError> {
    let size = |path: &Path| match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(audit_io_error("audit_index_unreadable")),
    };
    let wal = dir.join(format!("{INDEX_FILE}-wal"));
    let wal_before = size(&wal)?.unwrap_or(0);
    let path = dir.join(INDEX_FILE);
    if size(&path)?.is_none() {
        if wal_before != 0 {
            return Err(audit_io_error("audit_index_missing"));
        }
        return Ok(super::AuditIndexCheckpoint {
            checkpointed: false,
            busy: false,
            wal_bytes_before: 0,
            wal_bytes_after: 0,
        });
    }
    let db =
        sqlite_engine::open_write_connection(&path, false).map_err(sqlite_engine::sqlite_error)?;
    db.busy_timeout(DB_TIMEOUT)
        .map_err(sqlite_engine::sqlite_error)?;
    sqlite_engine::check_write_format(&db, sqlite_engine::Budget::new(DB_TIMEOUT))?;
    let busy = crate::st_compact::checkpoint(&db)?;
    let wal_after = size(&wal)?.unwrap_or(0);
    Ok(super::AuditIndexCheckpoint {
        checkpointed: !busy,
        busy,
        wal_bytes_before: wal_before,
        wal_bytes_after: wal_after,
    })
}

/// Whether a new file helps; it does not against a full disk or a folder that refuses writes.
fn damaged(error: &rusqlite::Error) -> bool {
    !matches!(
        error.sqlite_error_code(),
        Some(
            ErrorCode::DatabaseBusy
                | ErrorCode::DatabaseLocked
                | ErrorCode::ReadOnly
                | ErrorCode::CannotOpen
                | ErrorCode::DiskFull
                | ErrorCode::PermissionDenied
                | ErrorCode::SystemIoFailure
        )
    ) && !matches!(error, rusqlite::Error::InvalidPath(_))
}

#[cfg(test)]
#[path = "st_audit_index_tests.rs"]
mod tests;

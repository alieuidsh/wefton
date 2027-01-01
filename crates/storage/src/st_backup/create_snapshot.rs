use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryKind, FilesystemBoundary, FilesystemPort, ListedKind,
};

use super::publish::{Payload, PayloadSource, StagedFile, Verify};
use super::{
    BackupFileEntry, BackupKey, BackupManifest, BackupSkipped, DataDirClassification,
    backup_key_fingerprint,
};

/// A walked state folder never goes deeper than this.
const MAX_WALK_DEPTH: usize = 16;
/// A backup never holds more payloads than this.
const MAX_PAYLOADS: usize = 100_000;
/// One payload never reads past this: a tripwire, not a size anyone reaches.
const MAX_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024 * 1024;
/// Skipped names reported back to the person; past this only the count grows.
const MAX_SKIPPED: usize = 64;

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_owned(),
        details: Default::default(),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn timestamp() -> Result<String, WeftonError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| error(ErrorCode::IoError, "backup clock unavailable"))?;
    let seconds = elapsed.as_secs();
    let days = i64::try_from(seconds / 86_400)
        .map_err(|_| error(ErrorCode::IoError, "backup clock unavailable"))?;
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    if !(0..=9999).contains(&year) {
        return Err(error(ErrorCode::IoError, "backup clock unavailable"));
    }
    let day_seconds = seconds % 86_400;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60,
        elapsed.subsec_millis()
    ))
}

fn backup_sqlite(message: &str) -> impl Fn(rusqlite::Error) -> WeftonError + Copy + '_ {
    move |cause| {
        let mut failure = crate::st_store::sqlite_engine::sqlite_error(cause);
        failure.message = message.to_owned();
        failure
    }
}

fn open_snapshot_source(path: &Path) -> Result<rusqlite::Connection, WeftonError> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = rusqlite::Connection::open_with_flags(path, flags)
        .map_err(backup_sqlite("backup SQLite open failed"))?;
    db.busy_timeout(Duration::from_secs(10))
        .map_err(backup_sqlite("backup SQLite configuration failed"))?;
    crate::st_store::sqlite_engine::wait_for_schema(&db, path, Duration::from_secs(10))?;
    // A database that says even reads need a newer wefton is refused before its
    // inventory is trusted: an old backup must not silently omit projects whose
    // meaning changed.
    let budget = crate::st_store::sqlite_engine::Budget::new(Duration::from_secs(10));
    let marks = crate::st_store::sqlite_migrate::read_marks(&db, budget)?;
    if crate::st_store::sqlite_migrate::STORE_FORMAT < marks.read_min {
        return Err(crate::st_store::sqlite_engine::too_new());
    }
    Ok(db)
}

fn registered_projects(db: &rusqlite::Connection) -> Result<Vec<String>, WeftonError> {
    let query_error = backup_sqlite("backup project inventory read failed");
    let has_records: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'records')",
            [],
            |row| row.get(0),
        )
        .map_err(query_error)?;
    if !has_records {
        return Ok(Vec::new());
    }
    let mut statement = db
        .prepare("SELECT id FROM records WHERE collection = 'projects' ORDER BY id")
        .map_err(query_error)?;
    let ids = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(query_error)?;
    ids.map(|id| {
        let id = id.map_err(query_error)?;
        wefton_foundation::core_ids::validate_id(&id)?;
        Ok(id)
    })
    .collect()
}

/// Copy a database into the scratch folder with SQLite's own backup call: one
/// self-contained file holding every committed row, including rows that live only
/// in the WAL while another connection stays open. Never as bytes and never
/// through memory: a `-wal` file beside the source is never needed.
fn snapshot_database(
    database: &Path,
    pin: &dyn wefton_state_ports::filesystem::PinnedEntry,
    scratch: &Path,
    file: &str,
) -> Result<(PathBuf, u64), WeftonError> {
    pin.check()?;
    let source = open_snapshot_source(database)?;
    let staged = scratch.join(file);
    let start = std::time::Instant::now();
    let deadline = start + Duration::from_secs(10);
    {
        let mut destination = rusqlite::Connection::open(&staged)
            .map_err(backup_sqlite("backup SQLite snapshot failed"))?;
        let backup = rusqlite::backup::Backup::new(&source, &mut destination)
            .map_err(backup_sqlite("backup SQLite snapshot failed"))?;
        loop {
            use rusqlite::backup::StepResult;
            match backup.step(128) {
                Ok(StepResult::Done) => break,
                Ok(StepResult::More) => {}
                Ok(StepResult::Busy | StepResult::Locked) => {
                    if std::time::Instant::now() >= deadline {
                        let mut failure = crate::st_store::sqlite_engine::sqlite_error_after(
                            rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(5), None),
                            start.elapsed(),
                        );
                        failure.message = "backup SQLite snapshot failed".to_owned();
                        return Err(failure);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                // A future step answer: going on copies more, stopping would cut
                // the snapshot short.
                Ok(_) => {}
                Err(cause) => {
                    return Err(backup_sqlite("backup SQLite snapshot failed")(cause));
                }
            }
        }
    }
    drop(source);
    pin.check()?;
    let bytes = std::fs::metadata(&staged)
        .map(|meta| meta.len())
        .map_err(|_| error(ErrorCode::IoError, "backup SQLite snapshot failed"))?;
    Ok((staged, bytes))
}

fn hash_staged(staged: &Path) -> Result<(u64, String), WeftonError> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(staged).map_err(|_| error(ErrorCode::IoError, "backup read failed"))?;
    let mut hash = Sha256::new();
    let mut block = vec![0u8; 64 * 1024];
    let mut bytes = 0u64;
    loop {
        let count = file
            .read(&mut block)
            .map_err(|_| error(ErrorCode::IoError, "backup read failed"))?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        hash.update(&block[..count]);
    }
    Ok((bytes, hex(&hash.finalize())))
}

/// A name the walk may descend into or copy: plain segments, bounded depth, no links.
fn walkable_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 1024 || name.contains('\\') {
        return false;
    }
    let mut depth = 0;
    for part in name.split('/') {
        depth += 1;
        if depth > MAX_WALK_DEPTH
            || part.is_empty()
            || part.len() > 255
            || part == "."
            || part == ".."
        {
            return false;
        }
    }
    true
}

fn push_payload(payloads: &mut Vec<Payload>, payload: Payload) -> Result<(), WeftonError> {
    // A state folder replaced by a file (or the reverse) can give the walk
    // a name that neither verify nor restore accepts. Never publish it.
    if !super::snapshot_names::is_snapshot_payload_name(&payload.name) {
        return Err(pre_write(error(
            ErrorCode::InvalidInput,
            &format!(
                "cannot back up '{}': check the file and folder layout / 無法備份「{}」，請檢查檔案與資料夾配置",
                payload.name, payload.name
            ),
        )));
    }
    if payloads.len() >= MAX_PAYLOADS {
        return Err(pre_write(error(
            ErrorCode::LimitExceeded,
            "backup refused: too many files to back up",
        )));
    }
    payloads.push(payload);
    Ok(())
}

/// Marks a walk-phase failure: nothing is written yet, so the output folder
/// is still empty and the caller must not report partial files.
fn pre_write(mut failure: WeftonError) -> WeftonError {
    failure
        .details
        .insert("pre_write".to_string(), JsonValue::Bool(true));
    failure
}

/// Names the database a snapshot failure came from. The SQLite message keeps
/// its own cause and next step; this only adds which database it was.
fn snapshot_context(entry: &str, mut failure: WeftonError) -> WeftonError {
    failure.message.push_str(&format!(" ('{entry}')"));
    failure
        .details
        .insert("entry".to_string(), JsonValue::String(entry.to_string()));
    pre_write(failure)
}

fn skip_name(
    skipped: &mut Vec<BackupSkipped>,
    skipped_overflow: &mut usize,
    name: String,
    reason: &'static str,
) {
    if skipped.len() < MAX_SKIPPED {
        skipped.push(BackupSkipped { name, reason });
    } else {
        *skipped_overflow += 1;
    }
}

/// A directory listing never grows a boundless answer.
fn bounded_list(len: usize, what: &str) -> Result<(), WeftonError> {
    if len > MAX_PAYLOADS {
        return Err(pre_write(error(
            ErrorCode::LimitExceeded,
            &format!("backup refused: too many {what} to back up"),
        )));
    }
    Ok(())
}

/// The signed manifest for one file table: written twice, once to measure the space
/// the backup needs, once to sign what really landed. The skipped list rides
/// along unsigned: it tells the person what stayed behind, and older readers
/// ignore it.
#[allow(clippy::too_many_arguments)]
fn build_manifest(
    created_at: &str,
    files: &[BackupFileEntry],
    fingerprint: &str,
    key: &BackupKey,
    wefton_version: &serde_json::Value,
    store_format: &serde_json::Value,
    audit_cut: &serde_json::Value,
    skipped: &[BackupSkipped],
    skipped_overflow: usize,
) -> Result<(Vec<u8>, String), WeftonError> {
    let files_value = serde_json::json!(
        files
            .iter()
            .map(|file| serde_json::json!({
                "name": file.name,
                "sha256": file.sha256,
                "bytes": file.bytes,
            }))
            .collect::<Vec<_>>()
    );
    let canonical = super::manifest::signed_bytes(
        &serde_json::Value::String(created_at.to_owned()),
        &files_value,
        fingerprint,
        Some(super::manifest::SignedV1 {
            wefton_version,
            store_format,
            audit_cut,
        }),
    );
    let mut mac = Hmac::<Sha256>::new_from_slice(&key._bytes)
        .map_err(|_| error(ErrorCode::InvalidInput, "backup key invalid"))?;
    mac.update(&canonical);
    let hmac = hex(&mac.finalize().into_bytes());
    let skipped_value = serde_json::json!(
        skipped
            .iter()
            .map(|skip| serde_json::json!({
                "name": skip.name,
                "reason": skip.reason,
            }))
            .collect::<Vec<_>>()
    );
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "createdAt": created_at,
        "files": files_value,
        "keyFingerprint": fingerprint,
        "hmac": hmac,
        "format": super::manifest::MANIFEST_FORMAT,
        "weftonVersion": wefton_version,
        "storeFormat": store_format,
        "auditCut": audit_cut,
        "skipped": skipped_value,
        "skippedOverflow": skipped_overflow,
    }))
    .map_err(|_| error(ErrorCode::IoError, "backup manifest encoding failed"))?;
    Ok((bytes, hmac))
}

pub(super) fn create(
    filesystem: &dyn FilesystemPort,
    classification: &dyn DataDirClassification,
    data_dir: &Path,
    target_dir: &Path,
    key: &BackupKey,
    check_space: &mut super::SpaceCheck<'_>,
) -> Result<BackupManifest, WeftonError> {
    if !data_dir.is_absolute() || !target_dir.is_absolute() || data_dir == target_dir {
        return Err(error(
            ErrorCode::InvalidInput,
            "backup requires distinct absolute directories",
        ));
    }
    if !classification.backup_name_allowed("wefton.db") {
        return Err(error(
            ErrorCode::Forbidden,
            "SQLite database is not classified for backup",
        ));
    }
    let source_pin = filesystem.checked_path(data_dir, false)?;
    let source_identity = source_pin
        .identity()
        .ok_or_else(|| error(ErrorCode::NotFound, "backup source not found"))?;
    let target_pin = filesystem.checked_path(target_dir, false)?;
    let target_identity = target_pin
        .identity()
        .ok_or_else(|| error(ErrorCode::NotFound, "backup target not found"))?;
    if source_identity.kind != EntryKind::Directory
        || target_identity.kind != EntryKind::Directory
        || source_identity == target_identity
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "backup requires distinct directories",
        ));
    }
    let source = filesystem.acquire(&AcquisitionRequest {
        registered_source: data_dir.to_path_buf(),
        authorized_identity: source_identity,
    })?;
    let target = filesystem.acquire(&AcquisitionRequest {
        registered_source: target_dir.to_path_buf(),
        authorized_identity: target_identity,
    })?;
    if !target.list(Path::new(""))?.is_empty() {
        return Err(error(ErrorCode::Conflict, "backup target is not empty"));
    }
    let scratch = tempfile::tempdir()
        .map_err(|_| error(ErrorCode::IoError, "backup scratch folder failed"))?;
    let mut database_path = data_dir.join("wefton.db");
    let original = filesystem.checked_path(&database_path, true)?;
    if original.identity().is_none() {
        // A first backup needs an empty store. Build it away from the
        // source so an interruption cannot strand a half-created database.
        let dir = scratch.path();
        let pin = crate::st_must_exist::pin_data_dir(dir)?;
        crate::st_store::sqlite_engine::open_pinned(dir, Duration::from_secs(10), true, &pin)
            .map_err(|failure| snapshot_context("wefton.db", failure))?;
        database_path = dir.join("wefton.db");
    }
    let database_pin = filesystem.checked_path(&database_path, false)?;
    if !matches!(database_pin.identity(), Some(identity) if identity.kind == EntryKind::File) {
        return Err(error(
            ErrorCode::NotFound,
            "backup SQLite database not found",
        ));
    }
    source.validate_for_launch()?;
    target.validate_for_launch()?;
    // One moment for the whole backup: every audited commit needs this lock, so none
    // can land between the database copies and the audit files. Before, the databases
    // were copied first and the audit log could be ahead of them in the backup.
    // Audit before database is the order `Plan::reserve` already uses, and writers
    // only try this lock, so no deadlock. The snapshot reads below take no lock
    // level, only SQLite read locks through the busy handler.
    let audit_at = |name: &str| {
        crate::st_audit_log::open_audit_log(crate::st_audit_log::AuditLogOptions {
            file: data_dir.join(name),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: crate::AUDIT_SEGMENT_BYTES_DEFAULT,
        })
    };
    let audit_guard = crate::st_audit_log::lock(&audit_at(wefton_foundation::AUDIT_LOG_FILE))?;
    let mut payloads: Vec<Payload> = Vec::new();
    let mut skipped: Vec<BackupSkipped> = Vec::new();
    let mut skipped_overflow = 0usize;
    // The databases first, then everything else, all under the one lock.
    let (staged, _) = snapshot_database(
        &database_path,
        database_pin.as_ref(),
        scratch.path(),
        "state.sqlite",
    )
    .map_err(|failure| snapshot_context("wefton.db", failure))?;
    let (bytes, sha256) = hash_staged(&staged)?;
    push_payload(
        &mut payloads,
        Payload {
            name: "state.sqlite".to_owned(),
            source: PayloadSource::TempFile(staged),
            bytes,
            sha256,
            verify: Verify::Fresh,
        },
    )?;
    let version_source = open_snapshot_source(&database_path)?;
    let store_format: u64 = version_source
        .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .map_err(backup_sqlite("backup store format read failed"))
        .map(|version| version.max(0) as u64)?;
    let project_ids = registered_projects(&version_source)?;
    drop(version_source);
    let projects_root = Path::new("projects");
    let has_projects = !project_ids.is_empty() && source.stat(projects_root)?.is_some();
    for id in project_ids.into_iter().filter(|_| has_projects) {
        #[cfg(windows)]
        let project = std::path::PathBuf::from(format!("projects/{id}"));
        #[cfg(not(windows))]
        let project = projects_root.join(&id);
        if source.stat(&project)?.is_none() {
            continue;
        }
        #[cfg(windows)]
        let relative = std::path::PathBuf::from(format!("projects/{id}/wefton.db"));
        #[cfg(not(windows))]
        let relative = project.join("wefton.db");
        let Some(expected) = source.stat(&relative)? else {
            continue;
        };
        let path = data_dir.join(&relative);
        let pin = filesystem.checked_path(&path, false)?;
        if expected.kind != EntryKind::File || pin.identity() != Some(expected) {
            return Err(error(
                ErrorCode::Forbidden,
                "backup project database identity changed",
            ));
        }
        let (staged, _) = snapshot_database(
            &path,
            pin.as_ref(),
            scratch.path(),
            &format!("project-{id}.sqlite"),
        )
        .map_err(|failure| snapshot_context(&format!("projects/{id}/wefton.db"), failure))?;
        let (bytes, sha256) = hash_staged(&staged)?;
        push_payload(
            &mut payloads,
            Payload {
                name: format!("project-{id}.sqlite"),
                source: PayloadSource::TempFile(staged),
                bytes,
                sha256,
                verify: Verify::Fresh,
            },
        )?;
    }
    // Every library database, whole through SQLite like the stores above: a byte
    // copy would silently drop committed rows that live only in the WAL. The walk
    // below skips these files; anything else under `libraries/` is copied as bytes.
    if matches!(source.stat(Path::new("libraries"))?, Some(identity) if identity.kind == EntryKind::Directory)
    {
        let listed = source.list(Path::new("libraries"))?;
        bounded_list(listed.len(), "libraries")?;
        let mut ids: Vec<String> = Vec::new();
        for entry in listed {
            let Some(id) = entry.to_str().map(str::to_owned) else {
                return Err(error(
                    ErrorCode::InvalidInput,
                    "backup library name is not UTF-8",
                ));
            };
            ids.push(id);
        }
        ids.sort();
        for (n, id) in ids.iter().enumerate() {
            // Only directories hold a library database; a file directly under
            // `libraries/` belongs to the walk below.
            let subdir = format!("libraries/{id}");
            if !matches!(source.stat(Path::new(&subdir))?, Some(identity) if identity.kind == EntryKind::Directory)
            {
                continue;
            }
            let relative = format!("libraries/{id}/library.db");
            if !walkable_name(&relative) {
                skip_name(&mut skipped, &mut skipped_overflow, relative, "local");
                continue;
            }
            let Some(expected) = source.stat(Path::new(&relative))? else {
                continue;
            };
            if expected.kind != EntryKind::File {
                continue;
            }
            let path = data_dir.join(&relative);
            let pin = filesystem.checked_path(&path, false)?;
            if pin.identity() != Some(expected) {
                return Err(error(
                    ErrorCode::Forbidden,
                    "backup library database identity changed",
                ));
            }
            let (staged, _) = snapshot_database(
                &path,
                pin.as_ref(),
                scratch.path(),
                &format!("library-{n}.sqlite"),
            )
            .map_err(|failure| snapshot_context(&relative, failure))?;
            let (bytes, sha256) = hash_staged(&staged)?;
            push_payload(
                &mut payloads,
                Payload {
                    name: relative,
                    source: PayloadSource::TempFile(staged),
                    bytes,
                    sha256,
                    verify: Verify::Fresh,
                },
            )?;
        }
    }
    // Sealed audit segments keep their own reader and name check.
    let segments = Path::new("audit-segments");
    if let Some(identity) = source.stat(segments)? {
        if identity.kind != EntryKind::Directory {
            return Err(error(
                ErrorCode::Forbidden,
                "backup audit segments is not a directory",
            ));
        }
        let listed = source.list(segments)?;
        bounded_list(listed.len(), "audit segments")?;
        for name in listed {
            let name = name.to_str().ok_or_else(|| {
                error(
                    ErrorCode::InvalidInput,
                    "backup audit segment name is not UTF-8",
                )
            })?;
            if !super::snapshot_names::is_snapshot_payload_name(&format!("audit-segments/{name}")) {
                return Err(error(
                    ErrorCode::Forbidden,
                    "backup audit segment name is invalid",
                ));
            }
            let relative = format!("audit-segments/{name}");
            let (bytes, sha256) = super::publish::digest_capped(
                source.as_ref(),
                Path::new(&relative),
                MAX_PAYLOAD_BYTES,
            )
            .map_err(|failure| refusal_for(&relative, failure))?;
            push_payload(
                &mut payloads,
                Payload {
                    name: relative.clone(),
                    source: PayloadSource::SourceFile(PathBuf::from(&relative)),
                    bytes,
                    sha256,
                    verify: Verify::Fresh,
                },
            )?;
        }
    }
    // The fetched runtimes stay; only their two list files are state.
    if matches!(source.stat(Path::new("runtimes"))?, Some(identity) if identity.kind == EntryKind::Directory)
    {
        skip_name(
            &mut skipped,
            &mut skipped_overflow,
            "runtimes".to_owned(),
            "cache",
        );
        for base in ["runtime-list.json", "runtime-list.seq"] {
            let relative = format!("runtimes/{base}");
            if source.stat(Path::new(&relative))?.is_some() {
                let (bytes, sha256) = super::publish::digest_capped(
                    source.as_ref(),
                    Path::new(&relative),
                    MAX_PAYLOAD_BYTES,
                )
                .map_err(|failure| refusal_for(&relative, failure))?;
                push_payload(
                    &mut payloads,
                    Payload {
                        name: relative.clone(),
                        source: PayloadSource::SourceFile(PathBuf::from(&relative)),
                        bytes,
                        sha256,
                        verify: Verify::Fresh,
                    },
                )?;
            }
        }
    } else if let Some(identity) = source.stat(Path::new("runtimes"))?
        && identity.kind != EntryKind::File
    {
        return Err(error(
            ErrorCode::Forbidden,
            "backup runtime list is not a directory",
        ));
    }
    // Everything else comes from the one class table: every State entry is taken,
    // secrets never leave, and what stays is named back to the person.
    let listed = source.list(Path::new(""))?;
    bounded_list(listed.len(), "data folder entries")?;
    let mut tops: Vec<String> = Vec::new();
    for entry in listed {
        let Some(name) = entry.to_str().map(str::to_owned) else {
            return Err(error(
                ErrorCode::InvalidInput,
                "backup data directory contains a non-UTF-8 name",
            ));
        };
        tops.push(name);
    }
    tops.sort();
    for top in tops {
        if top == "wefton.db" || top == "projects" || top == "audit-segments" || top == "runtimes" {
            continue;
        }
        if super::snapshot_names::is_transient_snapshot_name(&top)
            || classification.is_transient_name(&top)
        {
            continue;
        }
        if super::snapshot_names::backup_leaves_local(&top) {
            skip_name(&mut skipped, &mut skipped_overflow, top, "local");
            continue;
        }
        let Some(identity) = source.stat(Path::new(&top))? else {
            continue;
        };
        let class = wefton_foundation::data_layout::class(&top);
        match (identity.kind, class) {
            (EntryKind::File, wefton_foundation::data_layout::Class::State) => {
                let (bytes, sha256) = super::publish::digest_capped(
                    source.as_ref(),
                    Path::new(&top),
                    MAX_PAYLOAD_BYTES,
                )
                .map_err(|failure| refusal_for(&top, failure))?;
                // The audit cut is taken whole under the lock (segments inventoried,
                // index digested, tail read); the index keeps its frozen bytes, so a
                // seal between the freeze and the publish refuses with "run again"
                // instead of mixing a fresh index with a stale segment list.
                let verify = if top == "audit-segments.json" {
                    Verify::Strict
                } else {
                    Verify::Fresh
                };
                push_payload(
                    &mut payloads,
                    Payload {
                        name: top.clone(),
                        source: PayloadSource::SourceFile(PathBuf::from(&top)),
                        bytes,
                        sha256,
                        verify,
                    },
                )?;
            }
            (EntryKind::Directory, wefton_foundation::data_layout::Class::State) => {
                walk_state_dir(
                    source.as_ref(),
                    &top,
                    &mut payloads,
                    &mut skipped,
                    &mut skipped_overflow,
                )?;
            }
            (_, wefton_foundation::data_layout::Class::Secret) => {
                skip_name(&mut skipped, &mut skipped_overflow, top, "secret")
            }
            (_, wefton_foundation::data_layout::Class::Cache) => {
                skip_name(&mut skipped, &mut skipped_overflow, top, "cache")
            }
            (_, wefton_foundation::data_layout::Class::Lock) => {}
            (_, wefton_foundation::data_layout::Class::User) => {
                skip_name(&mut skipped, &mut skipped_overflow, top, "yours")
            }
        }
    }
    // Restore promotes the legacy log when it is the only one. Take the
    // cut from that same file, including its length, under the usual guard.
    use wefton_foundation::{AUDIT_LOG_FILE, LEGACY_AUDIT_LOG_FILE};
    let has = |name: &str| payloads.iter().any(|file| file.name == name);
    let active_name = if !has(AUDIT_LOG_FILE) && has(LEGACY_AUDIT_LOG_FILE) {
        LEGACY_AUDIT_LOG_FILE
    } else {
        AUDIT_LOG_FILE
    };
    let audit = audit_at(active_name);
    let (cut_seq, cut_hash, cut_bytes, cut_verified) = crate::st_audit_log::tail_cut(&audit)?;
    // A proven cut pins the active file to its leading bytes; anything appended
    // after the moment stays out of the backup. Without a proven cut the file
    // goes in whole and byte-faithful, like any other state file.
    if cut_verified
        && let Some(active) = payloads
            .iter_mut()
            .find(|payload| payload.name == active_name)
    {
        active.verify = Verify::Prefix(cut_bytes);
    }
    // A store created while we prepared an empty snapshot must not be lost.
    original.check()?;
    source_pin.check()?;
    drop(audit_guard);
    let fingerprint = backup_key_fingerprint(key);
    let created_at = timestamp()?;
    let audit_cut = serde_json::json!({
        "seq": cut_seq,
        "hash": cut_hash,
        "verified": cut_verified,
        "bytes": cut_bytes,
    });
    let wefton_version = serde_json::Value::String(env!("CARGO_PKG_VERSION").to_owned());
    let store_format_value = serde_json::Value::from(store_format);
    // The estimate freezes the file table as the freeze saw it: in a quiet store
    // the plan matches the backup byte for byte; while others write, the manifest
    // below signs what really landed instead.
    let planned: Vec<BackupFileEntry> = payloads
        .iter()
        .map(|payload| BackupFileEntry {
            name: payload.name.clone(),
            sha256: payload.sha256.clone(),
            bytes: payload.bytes,
        })
        .collect();
    let (planned_manifest, _) = build_manifest(
        &created_at,
        &planned,
        &fingerprint,
        key,
        &wefton_version,
        &store_format_value,
        &audit_cut,
        &skipped,
        skipped_overflow,
    )?;
    let needed = payloads
        .iter()
        .try_fold(planned_manifest.len() as u64, |total, payload| {
            total
                .checked_add(payload.bytes)
                .ok_or_else(|| error(ErrorCode::IoError, "backup size overflow"))
        })?;
    check_space(target_dir, needed)?;
    source_pin.check()?;
    target_pin.check()?;
    let mut built: Option<(Vec<BackupFileEntry>, String)> = None;
    super::publish::publish_streaming(
        filesystem,
        target_dir,
        target.as_ref(),
        source.as_ref(),
        &payloads,
        &mut |staged: &[StagedFile]| {
            let files: Vec<BackupFileEntry> = staged
                .iter()
                .map(|file| BackupFileEntry {
                    name: file.name.clone(),
                    sha256: file.sha256.clone(),
                    bytes: file.bytes,
                })
                .collect();
            let (bytes, hmac) = build_manifest(
                &created_at,
                &files,
                &fingerprint,
                key,
                &wefton_version,
                &store_format_value,
                &audit_cut,
                &skipped,
                skipped_overflow,
            )?;
            built = Some((files, hmac));
            Ok(bytes)
        },
    )?;
    let (files, hmac) = built.expect("backup publish builds its manifest");
    Ok(BackupManifest {
        created_at,
        files,
        hmac,
        key_fingerprint: fingerprint,
        audit_cut: Some(JsonValue::Object(
            [
                (
                    "seq".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(cut_seq)),
                ),
                ("hash".to_owned(), JsonValue::String(cut_hash)),
                ("verified".to_owned(), JsonValue::Bool(cut_verified)),
                (
                    "bytes".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(cut_bytes)),
                ),
            ]
            .into(),
        )),
        format: super::manifest::MANIFEST_FORMAT,
        wefton_version: env!("CARGO_PKG_VERSION").to_owned(),
        store_format,
        skipped,
        skipped_overflow,
    })
}

/// Build-output folders made again by their toolchain; with `.git` they are the
/// regenerable part of a worktree: unreadable entries below them are left out
/// and named, and never stop a backup.
const BUILD_OUTPUT_DIRS: &[&str] = &["target", "node_modules", "__pycache__"];

/// Whether a walked backup path can be made again: the git folders and the
/// build output below a worktree. Everything else walked is the person's own
/// state and irreplaceable.
pub(super) fn regenerable_backup_path(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("worktrees/") else {
        return false;
    };
    rest.split('/')
        .any(|part| part == ".git" || BUILD_OUTPUT_DIRS.contains(&part))
}

/// One unreadable entry: left out and named when it can be made again,
/// otherwise the pre-write refusal that names the path, the cause and the
/// next step. Nothing is written yet when this returns: the walk runs before
/// the publish, so refusing here leaves the output folder empty.
fn take_or_refuse(
    entry: &str,
    failure: WeftonError,
    skipped: &mut Vec<BackupSkipped>,
    skipped_overflow: &mut usize,
) -> Result<(), WeftonError> {
    if regenerable_backup_path(entry) && failure.code != ErrorCode::LimitExceeded {
        skip_name(skipped, skipped_overflow, entry.to_owned(), "unreadable");
        return Ok(());
    }
    Err(refusal_for(entry, failure))
}

/// The refusal for state that cannot be made again: the path, the cause and
/// the next step, marked pre-write so the caller reports an empty folder.
/// A size bound keeps its own precise message and only gains the entry.
fn refusal_for(entry: &str, failure: WeftonError) -> WeftonError {
    if failure.code == ErrorCode::LimitExceeded {
        let mut limited = failure;
        limited.message.push_str(&format!(" ('{entry}')"));
        limited
            .details
            .insert("entry".to_string(), JsonValue::String(entry.to_string()));
        return pre_write(limited);
    }
    let (cause_word, cause_en, cause_zh, step_en, step_zh) = refusal_cause(&failure);
    let mut details = BTreeMap::from([
        (
            "reason".to_string(),
            JsonValue::String("backup_refused_unreadable".to_string()),
        ),
        ("entry".to_string(), JsonValue::String(entry.to_string())),
        (
            "cause".to_string(),
            JsonValue::String(cause_word.to_string()),
        ),
        ("pre_write".to_string(), JsonValue::Bool(true)),
    ]);
    if let Some(path) = failure.details.get("path") {
        details.insert("path".to_string(), path.clone());
    }
    WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "backup refused: cannot take '{entry}' ({cause_en}). {step_en} / 備份已拒絕：無法取得 '{entry}'（{cause_zh}）。{step_zh}"
        ),
        details,
    }
}

/// The cause word, the cause sentence and the next step for a refusal.
fn refusal_cause(
    failure: &WeftonError,
) -> (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
) {
    let cause = failure.details.get("cause").and_then(|cause| match cause {
        JsonValue::String(cause) => Some(cause.as_str()),
        _ => None,
    });
    match cause {
        Some("permission_denied" | "foreign_owner" | "mode") => (
            "permission_denied",
            "permission denied",
            "權限不足",
            "make it readable or remove it, then run the backup again",
            "請使其可讀或移除，再重新執行備份",
        ),
        // A file replaced by a link or a special file between the listing and
        // the read changed under a live store: running again re-reads it.
        Some("not_found" | "changed" | "link" | "special_file" | "file_required") => (
            "changed",
            "it changed while it was read",
            "讀取時已變更",
            "run the backup again",
            "請再重新執行一次備份",
        ),
        Some("hard_link") => (
            "hard_link",
            "it is a hard link",
            "它是硬連結",
            "replace it with a plain copy, then run the backup again",
            "請以一般複本取代，再重新執行備份",
        ),
        Some("too_many_open_files") => (
            "too_many_open_files",
            "too many open files",
            "開啟檔案過多",
            "raise the open-file limit and run the backup again",
            "請提高可開啟檔案數上限，再重新執行備份",
        ),
        _ => (
            "unreadable",
            "it could not be read",
            "無法讀取",
            "check it and run the backup again",
            "請檢查後，再重新執行備份",
        ),
    }
}

/// Copy one state folder into the backup, piece by piece: plain files only, no links,
/// nothing transient, bounded depth and count.
fn walk_state_dir(
    source: &dyn FilesystemBoundary,
    top: &str,
    payloads: &mut Vec<Payload>,
    skipped: &mut Vec<BackupSkipped>,
    skipped_overflow: &mut usize,
) -> Result<(), WeftonError> {
    let mut stack = vec![top.to_owned()];
    while let Some(dir) = stack.pop() {
        let entries = match source.list_entries(Path::new(&dir)) {
            Ok(entries) => entries,
            Err(failure) => {
                take_or_refuse(&dir, failure, skipped, skipped_overflow)?;
                continue;
            }
        };
        bounded_list(entries.len(), "state folder entries")?;
        for entry in entries {
            let Some(base) = entry.name.to_str() else {
                let mut failure = error(
                    ErrorCode::InvalidInput,
                    &format!("backup state entry name is not UTF-8 in '{dir}'"),
                );
                failure
                    .details
                    .insert("pre_write".to_string(), JsonValue::Bool(true));
                return Err(failure);
            };
            let name = format!("{dir}/{base}");
            if !walkable_name(&name) {
                skip_name(skipped, skipped_overflow, name, "local");
                continue;
            }
            match entry.kind {
                ListedKind::Directory => stack.push(name),
                ListedKind::File => {
                    if super::snapshot_names::is_transient_snapshot_name(&name) {
                        continue;
                    }
                    // Library databases are snapshotted whole above, never copied as
                    // bytes: a byte copy would silently drop WAL-only rows.
                    if base == "library.db"
                        && dir
                            .strip_prefix("libraries/")
                            .is_some_and(|id| !id.contains('/'))
                    {
                        continue;
                    }
                    let digest =
                        super::publish::digest_capped(source, Path::new(&name), MAX_PAYLOAD_BYTES);
                    let (bytes, sha256) = match digest {
                        Ok(found) => found,
                        Err(failure) => {
                            take_or_refuse(&name, failure, skipped, skipped_overflow)?;
                            continue;
                        }
                    };
                    push_payload(
                        payloads,
                        Payload {
                            name: name.clone(),
                            source: PayloadSource::SourceFile(PathBuf::from(&name)),
                            bytes,
                            sha256,
                            verify: Verify::Fresh,
                        },
                    )?;
                }
                ListedKind::Symlink | ListedKind::Other => {
                    skip_name(skipped, skipped_overflow, name, "local");
                }
            }
        }
    }
    Ok(())
}

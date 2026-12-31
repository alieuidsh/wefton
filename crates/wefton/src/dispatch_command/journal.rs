//! All clients take the same advisory lock before reading a phase or
//! reserving work. The existing data directory is stable across appends.
use super::*;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;
use wefton_foundation::retention_dir::RetentionDir;

pub(super) fn lock(context: &GlobalContext) -> Result<File, WeftonError> {
    if !context.data_dir.is_dir() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    let root = File::open(&context.data_dir).map_err(io_failure)?;
    root.lock().map_err(io_failure)?;
    Ok(root)
}

pub(super) fn try_lock(context: &GlobalContext) -> Result<Option<File>, WeftonError> {
    let root = File::open(&context.data_dir).map_err(io_failure)?;
    match root.try_lock() {
        Ok(()) => Ok(Some(root)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(io_failure(error)),
    }
}

pub(super) struct Journal {
    pub rows: Vec<serde_json::Value>,
    pub generation: u64,
    pub fold_keys: Vec<[String; 2]>,
    needs_separator: bool,
    torn_at: Option<u64>,
}

// Retention normally keeps this well below the doctor warning at 64 MiB.
const MAX_PLAN_JOURNAL_BYTES: u64 = 128 * 1024 * 1024;
const PLANS: &str = "plans.jsonl";

pub(super) fn read_plans(data_dir: &Path) -> Result<Journal, WeftonError> {
    let open = || {
        RetentionDir::open(data_dir)?
            .dir("dispatcher")?
            .regular(PLANS)
    };
    match open() {
        Ok(file) => read_plan_file(&file),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => parse(&[], "plan_id"),
        Err(error) => Err(io_failure(error)),
    }
}

fn read_plan_file(file: &File) -> Result<Journal, WeftonError> {
    let mut bytes = Vec::new();
    file.take(MAX_PLAN_JOURNAL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_failure)?;
    if bytes.len() as u64 > MAX_PLAN_JOURNAL_BYTES {
        return Err(failure(
            ErrorCode::IntegrityFailure,
            "dispatch plans journal exceeds the read limit / 派工計畫日誌超過讀取上限",
            "plans_read_limit",
        ));
    }
    parse(&bytes, "plan_id")
}

pub(super) fn append_plan(
    context: &GlobalContext,
    value: &serde_json::Value,
) -> Result<(), WeftonError> {
    use rustix::fs::{self, FileType, Mode, OFlags};
    let (pin, root) = wefton_storage::st_must_exist::pin_retention_data_dir(&context.data_dir)?;
    let path = plans_path(context);
    let parent = path.parent().expect("dispatcher journal has a parent");
    pin.create_below(parent)?;
    let dir = root.dir("dispatcher").map_err(io_failure)?;
    let fd = fs::openat(
        dir.file(),
        PLANS,
        OFlags::RDWR
            | OFlags::APPEND
            | OFlags::CREATE
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|error| io_failure(error.into()))?;
    let file = File::from(fd);
    let stat = fs::fstat(&file).map_err(|error| io_failure(error.into()))?;
    let owner = fs::fstat(dir.file()).map_err(|error| io_failure(error.into()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_nlink != 1
        || stat.st_uid != owner.st_uid
        || stat.st_dev != owner.st_dev
    {
        return Err(io_failure(std::io::ErrorKind::PermissionDenied.into()));
    }
    let journal = read_plan_file(&file)?;
    journal.append_to(file, parent, value)
}

pub(super) fn read(path: &Path, key: &str) -> Result<Journal, WeftonError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(io_failure(error)),
    };
    parse(&bytes, key)
}

fn parse(bytes: &[u8], key: &str) -> Result<Journal, WeftonError> {
    let mut rows = Vec::new();
    let mut generation = 0;
    let mut fold_keys = Vec::new();
    let mut torn_at = None;
    for (index, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let number = index + 1;
        let parsed = serde_json::from_slice::<serde_json::Value>(line);
        if key == "plan_id" && !line.ends_with(b"\n") && parsed.is_err() {
            torn_at = Some((bytes.len() - line.len()) as u64);
            break;
        }
        // The prune's fold-generation marker is bookkeeping, not a row.
        if parsed
            .as_ref()
            .ok()
            .and_then(|row| row.get("kind"))
            .and_then(serde_json::Value::as_str)
            == Some(super::retention::FOLD_MARKER_KIND)
        {
            generation = generation.max(
                parsed
                    .ok()
                    .and_then(|row| row["generation"].as_u64())
                    .unwrap_or(0),
            );
            continue;
        }
        let row = parsed.ok()
            .filter(|row| row[key].as_str().is_some_and(|id| !id.is_empty()))
            .ok_or_else(|| {
                let reason = match key {
                    "plan_id" => "plans_corrupt",
                    "attempt_id" => "telemetry_corrupt",
                    _ => "overdue_corrupt",
                };
                failure(
                    ErrorCode::IntegrityFailure,
                    &format!("invalid dispatcher journal row {number}, repair the file before retrying / 派工紀錄第 {number} 行損毀，請修復後重試"),
                    reason,
                )
            })?;
        if key == "attempt_id" {
            fold_keys.push(super::retention::fold_keys(line));
        }
        rows.push(row);
    }
    Ok(Journal {
        rows,
        generation,
        fold_keys,
        torn_at,
        needs_separator: torn_at.is_none() && !bytes.is_empty() && !bytes.ends_with(b"\n"),
    })
}

impl Journal {
    pub(super) fn append(
        &self,
        pin: &wefton_storage::st_must_exist::DataDirPin,
        path: &Path,
        value: &serde_json::Value,
    ) -> Result<(), WeftonError> {
        let parent = path.parent().expect("dispatcher journal has a parent");
        // Through the pin: a gone or replaced data folder fails instead of
        // being rebuilt for the journal.
        pin.create_below(parent)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(io_failure)?;
        self.append_to(file, parent, value)
    }

    fn append_to(
        &self,
        mut file: File,
        parent: &Path,
        value: &serde_json::Value,
    ) -> Result<(), WeftonError> {
        if let Some(offset) = self.torn_at {
            // The dispatch lock covers read through append. Preserve the valid
            // prefix, including its newline, even if this append also tears.
            use wefton_state_ports::audit::AuditPort;
            let audit = wefton_storage::st_audit_log::open_audit_log(
                wefton_storage::st_audit_log::AuditLogOptions {
                    file: parent
                        .parent()
                        .expect("dispatcher data directory")
                        .join("audit.log"),
                    lock_timeout: std::time::Duration::from_secs(10),
                    max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
                },
            );
            let event = wefton_state_ports::audit::sanitize_audit_event(
                "system:dispatcher",
                "dispatch.journal.torn_tail",
                &JsonValue::Null,
                &JsonValue::Null,
                &JsonValue::Object(
                    [(
                        "offset".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            offset,
                        )),
                    )]
                    .into(),
                ),
                &wefton_foundation::redact::held_value_registry(),
            )?;
            audit.append(&event, &mut |_| {})?;
            file.set_len(offset).map_err(io_failure)?;
        }
        let prefix = if self.needs_separator { "\n" } else { "" };
        let line = format!("{prefix}{value}\n");
        file.write_all(&wefton_foundation::redact::scrub_bytes(line.as_bytes()))
            .map_err(io_failure)?;
        file.sync_data().map_err(io_failure)
    }
}

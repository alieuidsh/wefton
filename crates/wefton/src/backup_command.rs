use std::io::Write;
use std::path::PathBuf;

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_storage::st_backup::{DataDirClassification, RestoreEntry};

#[path = "backup_space.rs"]
mod backup_space;

#[path = "backup_command/verify.rs"]
mod verify;

#[cfg(test)]
#[path = "backup_command/int_f_storage_39_tests.rs"]
mod int_f_storage_39_tests;

struct SqliteClassification;

impl DataDirClassification for SqliteClassification {
    fn restore_entries(&self) -> Vec<RestoreEntry> {
        Vec::new()
    }

    fn is_transient_name(&self, name: &str) -> bool {
        name.ends_with("-wal") || name.ends_with("-shm")
    }

    fn backup_name_allowed(&self, name: &str) -> bool {
        // The one class table: backup takes State, and nothing else.
        wefton_foundation::data_layout::class(name) == wefton_foundation::data_layout::Class::State
    }

    fn unclassified_names(&self, names: &[String]) -> Vec<String> {
        names
            .iter()
            .filter(|name| {
                wefton_foundation::data_layout::class(name)
                    == wefton_foundation::data_layout::Class::User
                    && !self.is_transient_name(name)
            })
            .cloned()
            .collect()
    }
}

fn failure(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn named_error(mut error: WeftonError, reason: &str) -> WeftonError {
    if error.details.get("completed") == Some(&JsonValue::Bool(true)) {
        return error;
    }
    let suffix = match reason {
        "backup_restore_failed" => "Backup restore failed / 備份還原失敗",
        "backup_create_failed" => "Backup creation failed / 備份建立失敗",
        _ => "",
    };
    // Applied once, even when an inner step already named the failed command.
    if !suffix.is_empty() && !error.message.contains(suffix) {
        error.message.push_str(": ");
        error.message.push_str(suffix);
    }
    error
        .details
        .entry("reason".into())
        .or_insert_with(|| JsonValue::String(reason.into()));
    error
}

fn usage(message: &str) -> WeftonError {
    failure(ErrorCode::InvalidInput, message, "usage_error")
}

const RESTORE_USAGE: &str = "usage: backup restore <backup-dir> --data-dir <dir> --key-file <file>";

/// The path after a `backup restore` value flag. A missing value stays
/// missing (the checks below report it); another option in its place is
/// a usage error instead of a file name.
fn restore_path(
    args: &mut std::slice::Iter<String>,
) -> Result<Option<std::path::PathBuf>, WeftonError> {
    match args.next() {
        None => Ok(None),
        Some(value) if value.starts_with("--") => Err(usage(RESTORE_USAGE)),
        Some(value) => wefton::context_defaults::translate_cli_path(value)
            .map(|path| Some(std::path::PathBuf::from(path))),
    }
}

/// The `--flag=value` form of a path flag: the same translation, and an
/// empty or flag-looking value is a usage error like the space form's.
fn restore_inline_path(value: &str) -> Result<std::path::PathBuf, WeftonError> {
    if value.is_empty() || value.starts_with("--") {
        return Err(usage(RESTORE_USAGE));
    }
    wefton::context_defaults::translate_cli_path(value).map(std::path::PathBuf::from)
}

/// The value after a `backup restore` string flag. A missing value or a
/// following flag is refused: silently dropping `--actor` would let an
/// unverified acceptance run under the wrong name.
fn restore_value(args: &mut std::slice::Iter<String>) -> Result<Option<String>, WeftonError> {
    match args.next() {
        None => Err(usage(RESTORE_USAGE)),
        Some(value) if value.starts_with("--") || value.is_empty() => Err(usage(RESTORE_USAGE)),
        Some(value) => Ok(Some(value.clone())),
    }
}

/// Restoring a backup is a person's act: the one
/// [`wefton_cli::person::admit_person`] decides, and anything but a
/// person on the host is refused with the command for the person.
/// Nothing is read or written before this gate.
fn require_restore_person(
    flag: Option<String>,
    context: &GlobalContext,
    backup: &std::path::Path,
    data: &std::path::Path,
    key_file: &std::path::Path,
    secret_file: Option<&std::path::Path>,
    accept_unverified: bool,
) -> Result<wefton_cli::person::Person, WeftonError> {
    // Signed restores have always allowed the local host operator to
    // omit --actor. An unverified acceptance needs an explicit name.
    let actor = flag.or_else(|| context.actor.clone()).or_else(|| {
        (!accept_unverified).then(|| {
            let user = std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .unwrap_or_else(|_| "local".into());
            format!("human:{user}")
        })
    });
    if let Ok(person) =
        wefton_cli::person::admit_person(actor.as_deref(), context.data_source == "worker-cli")
    {
        return Ok(person);
    }
    let mut command =
        wefton_foundation::next_command::PrintedCommand::wefton(&["backup", "restore"])
            .arg(backup.to_string_lossy())
            .flag("data-dir", data.to_string_lossy())
            .flag("key-file", key_file.to_string_lossy());
    if let Some(secret) = secret_file {
        command = command.flag("secret-key-file", secret.to_string_lossy());
    }
    if accept_unverified {
        command = command.arg("--accept-unverified");
    }
    let command = command.flag_raw("actor", "human:<name>");
    let (what, what_zh) = if accept_unverified {
        ("an unverified backup", "未驗證的備份")
    } else {
        ("a backup", "備份")
    };
    Err(failure(
        ErrorCode::Forbidden,
        &format!(
            "only a person on the host can restore {what}: ask the person to run `{command}` / 只有主機上的人員可以還原{what_zh}：請該人員執行 `{command}`"
        ),
        "backup_restore_person_only",
    ))
}

/// Who accepted an unverified backup, recorded in the restored store
/// itself, so the trace lives with the data it vouches for.
fn audit_unverified_accept(
    request: &wefton_storage::st_backup::RestoreRequest,
    person: &wefton_cli::person::Person,
    repaired: bool,
) -> Result<(), WeftonError> {
    let actor = person.actor();
    let state = wefton::web_fetch::open_state_ports(&request.data_dir).map_err(|error| {
        failure(
            ErrorCode::IoError,
            &format!(
                "the restore completed, but the acceptance record failed: {} / 還原已完成，但無法寫入接受紀錄：{}",
                error.message, error.message
            ),
            "backup_accept_audit_failed",
        )
    })?;
    let mut fields = [
        (
            "backupDir".to_string(),
            JsonValue::String(request.backup_dir.display().to_string()),
        ),
        ("legacy".to_string(), JsonValue::Bool(true)),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    if repaired {
        fields.insert("repaired".to_string(), JsonValue::Bool(true));
    }
    let data = JsonValue::Object(fields);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "backup.restore.accepted_unverified",
        &JsonValue::Null,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state
        .audit()
        .append(&event, &mut |_| {})
        .map(|_| ())
        .map_err(|error| {
            failure(
                ErrorCode::IoError,
                &format!(
                    "the restore completed, but the acceptance record failed: {} / 還原已完成，但無法寫入接受紀錄：{}",
                    error.message, error.message
                ),
                "backup_accept_audit_failed",
            )
        })
}

#[cfg(windows)]
const KEYGEN_EXAMPLE: &str = "$rng = New-Object Security.Cryptography.RNGCryptoServiceProvider; $key = New-Object byte[] 32; $rng.GetBytes($key); [IO.File]::WriteAllBytes('backup.key', $key)";
#[cfg(not(windows))]
const KEYGEN_EXAMPLE: &str = "head -c 32 /dev/urandom > key-file";

pub(super) fn read_backup_key(
    path: &std::path::Path,
) -> Result<wefton_storage::st_backup::BackupKey, WeftonError> {
    let bytes = wefton_storage::st_backup::read_key_file(path).map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "backup key file missing or unreadable: {}; use any file of at least 32 random bytes, e.g. {} / 備份金鑰檔案遺失或無法讀取：{}；請使用至少含 32 個隨機位元組的檔案，例如 {}",
            path.display(),
            KEYGEN_EXAMPLE,
            path.display(),
            KEYGEN_EXAMPLE
        ),
        details: Default::default(),
    })?;
    wefton_storage::st_backup::backup_key(&bytes).map_err(|_| WeftonError {
        code: ErrorCode::InvalidInput,
        message:
            "backup key file must contain at least 32 random bytes / 備份金鑰檔案必須包含至少 32 個隨機位元組"
                .into(),
        details: Default::default(),
    })
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    stdout: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv.get(1).map(String::as_str) == Some("restore") {
        restore(argv, context, stdout)
            .map_err(|error| named_error(error, "backup_restore_failed"))?;
        return Ok(ExitCode::Success);
    }
    if argv.get(1).map(String::as_str) == Some("verify") {
        return verify::run_verify(argv, context, stdout)
            .map_err(|error| named_error(error, "backup_verify_failed"));
    }
    if argv.get(1).map(String::as_str) != Some("create") {
        return Err(usage("backup requires create, restore or verify"));
    }
    use wefton_feature_ports::commands::flags::{BACKUP_CREATE, find};
    let mut output = None;
    let mut key_file = None;
    let mut args = argv[2..].iter();
    while let Some(arg) = args.next() {
        let (name, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(name, value)| (name, Some(value)));
        match name {
            "--data-dir" if inline.is_some() => {}
            "--data-dir" => {
                args.next()
                    .ok_or_else(|| usage("--data-dir needs a value"))?;
            }
            option
                if option
                    .strip_prefix("--")
                    .and_then(|name| find(BACKUP_CREATE, name))
                    .is_some_and(|flag| flag.required) =>
            {
                let value = inline
                    .or_else(|| args.next().map(String::as_str))
                    .ok_or_else(|| usage("backup option needs a value"))?;
                if value.is_empty() || value.starts_with("--") {
                    return Err(usage("backup option needs a value"));
                }
                let slot = if name == "--output" {
                    &mut output
                } else {
                    &mut key_file
                };
                if slot
                    .replace(PathBuf::from(wefton::context_defaults::translate_cli_path(
                        value,
                    )?))
                    .is_some()
                {
                    return Err(usage("backup option given more than once"));
                }
            }
            _ => return Err(usage("unknown backup option")),
        }
    }
    let output = output.ok_or_else(|| usage("backup create needs --output"))?;
    let key_file = key_file.ok_or_else(|| usage("backup create needs --key-file"))?;
    if !context.data_dir.is_absolute() || !output.is_absolute() || !key_file.is_absolute() {
        return Err(usage("backup paths must be absolute"));
    }
    let describe = |error| named_error(error, "backup_create_failed");
    // Checked before the output folder is created, so a wrong data directory leaves nothing.
    if !context.data_dir.is_dir() {
        let shown = context.data_dir.display();
        return Err(describe(failure(
            ErrorCode::NotFound,
            &format!(
                "the data directory {shown} does not exist; there is nothing to back up / 資料目錄 {shown} 不存在；沒有可備份的內容"
            ),
            "data_dir_missing",
        )));
    }
    let key = read_backup_key(&key_file).map_err(describe)?;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&context.data_dir)
        .map_err(describe)?;
    let limits = effective_retention(context)?;
    in_target_folder(&output, Partial::Backup, || {
        create_into(context, &output, &key, &filesystem, &limits, stdout).map_err(describe)
    })
    .map_err(describe)?;
    Ok(ExitCode::Success)
}

/// Which command a folder left by a failure belongs to.
#[derive(Clone, Copy)]
enum Partial {
    Backup,
    Restore,
}

// Once storage has returned success, even a failed audit append or a full
// output device must never tell the person to delete the finished folder.
fn completed(mut error: WeftonError) -> WeftonError {
    error
        .details
        .insert("completed".into(), JsonValue::Bool(true));
    error
}

fn summary_failed(operation: Partial) -> WeftonError {
    let message = match operation {
        Partial::Backup => {
            "the backup completed, but writing the summary failed / 備份已完成，但無法輸出摘要"
        }
        Partial::Restore => {
            "the restore completed, but writing the summary failed / 還原已完成，但無法輸出摘要"
        }
    };
    completed(failure(ErrorCode::IoError, message, "output_failed"))
}

/// Runs `body` with `path` as the command's output folder. A path that does not exist yet
/// is created as a new private folder (its parent must exist; a link is refused). Nothing
/// is ever deleted: if `body` fails after this call created the folder, the folder stays
/// and the error names it as unfinished. A backup without its manifest (written last) and
/// a data directory with the unfinished-restore marker are refused at use.
fn in_target_folder<T>(
    path: &std::path::Path,
    partial: Partial,
    body: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    use wefton_host_state::new_folder::{Target, prepare};
    let target = prepare(path)?;
    match (body(), target) {
        (Err(mut error), Target::Created(folder)) => {
            // A pre-write refusal leaves the folder empty: nothing partial to
            // report, and retrying needs no cleanup.
            if error.details.get("completed") == Some(&JsonValue::Bool(true))
                || error.details.get("pre_write") == Some(&JsonValue::Bool(true))
                || std::fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_none())
            {
                return Err(error);
            }
            let shown = folder.display();
            let note = match partial {
                Partial::Backup => format!(
                    "The backup did not finish: {shown} holds partial files; remove it before retrying. / 備份未完成：{shown} 內有不完整的檔案；請先移除再重試。"
                ),
                Partial::Restore => format!(
                    "The restore did not finish: {shown} holds a partial data folder; remove it before retrying. / 還原未完成：{shown} 是不完整的資料資料夾；請先移除再重試。"
                ),
            };
            error.message.push_str(". ");
            error.message.push_str(&note);
            error.details.insert(
                "partial_folder".into(),
                JsonValue::String(folder.display().to_string()),
            );
            Err(error)
        }
        (result, _) => result,
    }
}

fn create_into(
    context: &GlobalContext,
    output: &std::path::Path,
    key: &wefton_storage::st_backup::BackupKey,
    filesystem: &wefton_host_state::fs_boundary::HostFilesystemAdapter,
    limits: &JsonValue,
    stdout: &mut dyn Write,
) -> Result<(), WeftonError> {
    let mut check_space = |path: &std::path::Path, needed| {
        use wefton_state_ports::filesystem::FilesystemPort;
        if let Some(warning) =
            backup_space::check(&|path| filesystem.disk_space(path), path, needed, limits)?
        {
            writeln!(stdout, "{warning}").map_err(|_| {
                failure(ErrorCode::IoError, "backup output failed", "output_failed")
            })?;
        }
        Ok(())
    };
    let manifest = wefton_storage::st_backup::create_backup_with_space_check(
        filesystem,
        &SqliteClassification,
        &context.data_dir,
        output,
        key,
        &mut check_space,
    )?;
    // What stayed behind, before the done line; verify and restore say the same.
    if let Some(line) =
        wefton_storage::st_backup::describe_skipped(&manifest.skipped, manifest.skipped_overflow)
    {
        writeln!(stdout, "{line}").map_err(|_| summary_failed(Partial::Backup))?;
    }
    let line = format!(
        "created backup: {} ({} files, {} bytes)",
        output.display(),
        manifest.files.len(),
        manifest.files.iter().map(|file| file.bytes).sum::<u64>()
    );
    writeln!(stdout, "{}", wefton_cli::text_table::localize("", &line))
        .map_err(|_| summary_failed(Partial::Backup))
}

fn restore(
    argv: &[String],
    context: &GlobalContext,
    stdout: &mut dyn Write,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::commands::flags::{BACKUP_RESTORE, find};
    use wefton_foundation::core_error::ErrorCode;
    let invalid = || usage(RESTORE_USAGE);
    let mut backup = None;
    let mut data = None;
    let mut key_file = None;
    let mut secret_file = None;
    let mut accept_unverified = false;
    let mut actor = None;
    let mut args = argv[2..].iter();
    while let Some(arg) = args.next() {
        if arg == "--data-dir" {
            data = restore_path(&mut args)?;
        } else if let Some(value) = arg.strip_prefix("--data-dir=") {
            data = Some(wefton::context_defaults::translate_cli_path(value)?.into());
        } else if arg == "--replace-audit" {
            return Err(usage(
                "--replace-audit is unsupported. Restore to an empty data directory to include the backup's audit log / 請還原至空資料夾以保留備份的稽核紀錄",
            ));
        } else if let Some(name) = arg.strip_prefix("--") {
            // Both flag forms, like every sibling command: `--actor
            // human:x` and `--actor=human:x`.
            let (name, inline) = match name.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (name, None),
            };
            let Some(flag) = find(BACKUP_RESTORE, name) else {
                return Err(invalid());
            };
            match flag.name {
                "key-file" => {
                    key_file = match inline {
                        Some(value) => Some(restore_inline_path(value)?),
                        None => restore_path(&mut args)?,
                    }
                }
                "secret-key-file" => {
                    secret_file = match inline {
                        Some(value) => Some(restore_inline_path(value)?),
                        None => restore_path(&mut args)?,
                    }
                }
                "accept-unverified" => {
                    if inline.is_some() {
                        return Err(invalid());
                    }
                    accept_unverified = true;
                }
                "actor" => {
                    actor = match inline {
                        Some(value) if !value.is_empty() && !value.starts_with("--") => {
                            Some(value.to_owned())
                        }
                        Some(_) => return Err(invalid()),
                        None => restore_value(&mut args)?,
                    }
                }
                _ => return Err(invalid()),
            }
        } else if !arg.starts_with('-') && backup.is_none() {
            backup = Some(std::path::PathBuf::from(
                wefton::context_defaults::translate_cli_path(arg)?,
            ));
        } else {
            return Err(invalid());
        }
    }
    let absolute = |path: std::path::PathBuf| -> Result<std::path::PathBuf, WeftonError> {
        if path.is_absolute() {
            Ok(path)
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .map_err(|_| invalid())
        }
    };
    let data = absolute(data.ok_or_else(invalid)?)?;
    let backup_dir = absolute(backup.ok_or_else(invalid)?)?;
    if !backup_dir.is_dir() {
        let shown = backup_dir.display();
        return Err(failure(
            ErrorCode::NotFound,
            &format!("the backup folder {shown} does not exist / 備份資料夾 {shown} 不存在"),
            "backup_not_found",
        ));
    }
    // Everything the restore reads is checked before its folder is created, so a wrong
    // argument or key file leaves nothing behind.
    let key_file = key_file.ok_or_else(|| usage("backup restore needs --key-file"))?;
    let person = require_restore_person(
        actor,
        context,
        &backup_dir,
        &data,
        &key_file,
        secret_file.as_deref(),
        accept_unverified,
    )?;
    let key = read_backup_key(&key_file)?;
    let secret_key = secret_file
        .map(|path| {
            read_key(&path).and_then(|bytes| wefton_storage::st_backup::restore_secret_key(&bytes))
        })
        .transpose()?;
    let request = wefton_storage::st_backup::RestoreRequest {
        backup_dir,
        data_dir: data.clone(),
        force: false,
        accept_unverified,
        key,
        secret_key,
    };
    in_target_folder(&data, Partial::Restore, || {
        restore_into(&request, context, stdout, &person)
            .map_err(|error| named_error(error, "backup_restore_failed"))
    })
}

fn read_key(path: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
    // The secret key gets the same hardened reader as the backup key:
    // no symlinks or hard links, and a bounded read.
    wefton_storage::st_backup::read_key_file(path).map_err(|_| WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "cannot read key file {} / 無法讀取金鑰檔案 {}",
            path.display(),
            path.display()
        ),
        details: Default::default(),
    })
}

/// Whether the restore refused only because its target already holds
/// a data directory: a completed restore cannot run again, but its
/// lost acceptance still can be completed.
fn refused_target_not_empty(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        && error.message.contains("target data directory is not empty")
}

fn file_digest(path: &std::path::Path) -> Option<(u64, String)> {
    let boundary = wefton::context_command::boundary_for(path.parent()?).ok()?;
    let name = std::path::Path::new(path.file_name()?);
    boundary.digest_file(name, 64 * 1024 * 1024 * 1024).ok()
}

/// Only records added after the restored history can acknowledge this restore.
/// An unreadable log or an unrecognizable prefix cannot authorize an append.
fn acceptance_missing(data_dir: &std::path::Path, files: &[serde_json::Value]) -> Option<bool> {
    use wefton_foundation::{AUDIT_LOG_FILE, LEGACY_AUDIT_LOG_FILE, fs_probe};
    let path = data_dir.join(AUDIT_LOG_FILE);
    let bytes = match fs_probe::read_regular_file_bounded(
        &path,
        wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    ) {
        Ok(bytes) => bytes,
        Err(_) if fs_probe::path_is_absent(&path) => Vec::new(),
        Err(_) => return None,
    };
    let entry = |name: &str| files.iter().find(|file| file["name"] == name);
    let appended =
        if let Some(file) = entry(AUDIT_LOG_FILE).or_else(|| entry(LEGACY_AUDIT_LOG_FILE)) {
            let size = usize::try_from(file["bytes"].as_u64()?).ok()?;
            let (before, after) = bytes.split_at_checked(size)?;
            if wefton_foundation::sha256_hex(before) != file["sha256"].as_str()? {
                return None;
            }
            after
        } else {
            bytes.as_slice()
        };
    Some(!String::from_utf8_lossy(appended).lines().any(|line| {
        serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|value| {
                value
                    .get("action")
                    .and_then(|action| action.as_str())
                    .map(str::to_owned)
            })
            .is_some_and(|action| action == "backup.restore.accepted_unverified")
    }))
}

/// Whether `request` names the same legacy backup this store holds:
/// its manifest reads legacy (no key fingerprint, or it carries its
/// own key), and its root snapshot matches the store's bytes. Only
/// then may a refused rerun complete the acceptance.
fn same_legacy_backup(request: &wefton_storage::st_backup::RestoreRequest) -> bool {
    let manifest = request.backup_dir.join("manifest.json");
    // A project can contribute thousands of file entries to this manifest.
    let Ok(bytes) =
        wefton_foundation::fs_probe::read_regular_file_bounded(&manifest, 128 * 1024 * 1024)
    else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let Some(manifest) = value.as_object() else {
        return false;
    };
    let fingerprinted = manifest
        .get("keyFingerprint")
        .and_then(|value| value.as_str())
        .is_some();
    let Some(files) = manifest.get("files").and_then(|value| value.as_array()) else {
        return false;
    };
    let carries_own_key = files.iter().any(|entry| entry["name"] == "backup.key");
    if fingerprinted && !carries_own_key {
        return false;
    }
    if acceptance_missing(&request.data_dir, files) != Some(true) {
        return false;
    }
    let backup_root = file_digest(&request.backup_dir.join("state.sqlite"));
    let stored_root = file_digest(&request.data_dir.join("wefton.db"));
    matches!((backup_root, stored_root), (Some(a), Some(b)) if a == b)
}

/// A completed restore whose acceptance never landed: the person
/// re-runs the same command, the restore still refuses (the target is
/// not empty), but the explicit re-acceptance completes the record.
/// Silent unless it lands: a rerun that cannot prove the same backup
/// repairs nothing.
fn repair_acceptance(
    request: &wefton_storage::st_backup::RestoreRequest,
    person: &wefton_cli::person::Person,
) {
    if !request.accept_unverified {
        return;
    }
    if !same_legacy_backup(request) {
        return;
    }
    let _ = audit_unverified_accept(request, person, true);
}

fn restore_into(
    request: &wefton_storage::st_backup::RestoreRequest,
    context: &GlobalContext,
    stdout: &mut dyn Write,
    person: &wefton_cli::person::Person,
) -> Result<(), WeftonError> {
    let adapter = wefton_host_state::fs_boundary::host_filesystem_adapter(&request.data_dir)?;
    let mut limits = None;
    let restored = match wefton_storage::st_backup::restore_backup_with_space_check(
        &adapter,
        request,
        &mut |path, needed| {
            use wefton_state_ports::filesystem::FilesystemPort;
            if limits.is_none() {
                limits = Some(effective_retention(context)?);
            }
            if let Some(warning) = backup_space::check(
                &|path| adapter.disk_space(path),
                path,
                needed,
                limits.as_ref().expect("initialized above"),
            )? {
                writeln!(stdout, "{warning}").map_err(|_| {
                    failure(ErrorCode::IoError, "backup output failed", "output_failed")
                })?;
            }
            Ok(())
        },
    ) {
        Ok(restored) => restored,
        Err(error) => {
            if refused_target_not_empty(&error) {
                repair_acceptance(request, person);
            }
            return Err(error);
        }
    };
    if !restored.marker_removed {
        warn_stuck_marker(stdout, &request.data_dir)?;
    }
    // What the backup left out, in create's own words.
    if let Some(line) =
        wefton_storage::st_backup::describe_skipped(&restored.skipped, restored.skipped_overflow)
    {
        writeln!(stdout, "{line}").map_err(|_| summary_failed(Partial::Restore))?;
    }
    // Who accepted content no key vouches for goes into the restored
    // store itself. The person gate above guarantees the person.
    if restored.unverified {
        audit_unverified_accept(request, person, false).map_err(completed)?;
        let actor = person.actor();
        writeln!(
            stdout,
            "{}",
            wefton_cli::text_table::localize(
                "",
                &format!(
                    "accepted unverified backup as {actor}; recorded in the restored audit log / 已由 {actor} 接受未驗證備份；已記入還原後的稽核紀錄"
                )
            )
        )
        .map_err(|_| summary_failed(Partial::Restore))?;
    }
    Ok(())
}

/// Warn that a finished restore left its restore-incomplete marker behind.
/// The directory is complete; only the marker removal failed.
fn warn_stuck_marker(
    stdout: &mut dyn Write,
    data_dir: &std::path::Path,
) -> Result<(), WeftonError> {
    let marker = data_dir
        .join(wefton_foundation::RESTORE_INCOMPLETE_FILE)
        .display()
        .to_string();
    writeln!(
        stdout,
        "warning: the restore finished, but the restore-incomplete marker could not be removed; remove {marker} by hand before using this data directory / 警告：還原已完成，但無法移除還原未完成標記；使用此資料目錄前請手動移除 {marker}"
    )
    .map_err(|_| summary_failed(Partial::Restore))
}

fn effective_retention(context: &GlobalContext) -> Result<JsonValue, WeftonError> {
    use wefton_state_ports::store::StorePort;
    let mut limits = JsonValue::Object(Default::default());
    // A restore target has no store yet: there the default limits apply.
    if let Some(project) = &context.project
        && context.data_dir.join("wefton.db").is_file()
    {
        let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
        let store = wefton_storage::st_store::open_pinned_file_store(
            &pin,
            wefton_storage::st_store::FileStoreOptions {
                dir: context.data_dir.clone(),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            },
        );
        let record = store.get("projects", project)?.ok_or_else(|| {
            failure(
                ErrorCode::NotFound,
                "backup project not found",
                "project_not_found",
            )
        })?;
        if let Some(JsonValue::Object(policy)) = record.fields.get("policy")
            && let Some(value) = policy.get("limits")
            && value != &JsonValue::Null
        {
            limits = value.clone();
        }
    }
    wefton_policy_rules::policy_limits::retention_limits_of(&limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_checks_nonempty_target_before_unknown_project() {
        let root = tempfile::tempdir().unwrap();
        let backup = root.path().join("backup");
        let target = root.path().join("target");
        std::fs::create_dir(&backup).unwrap();
        std::fs::create_dir(&target).unwrap();
        use wefton_state_ports::store::StorePort;
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: target.clone(),
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            });
        store
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: "other".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let context = GlobalContext {
            data_dir: target.clone(),
            data_source: "flag".into(),
            actor: None,
            project: Some("missing".into()),
            json_output: false,
            platform: "linux".into(),
        };
        let request = wefton_storage::st_backup::RestoreRequest {
            backup_dir: backup,
            data_dir: target,
            force: false,
            accept_unverified: false,
            key: wefton_storage::st_backup::backup_key(&[7; 32]).unwrap(),
            secret_key: None,
        };
        let error = restore_into(
            &request,
            &context,
            &mut Vec::new(),
            &wefton_cli::person::admit_person(Some("human:tester"), false).unwrap(),
        )
        .unwrap_err();
        assert!(
            error.message.contains("target data directory is not empty"),
            "{}",
            error.message
        );
    }

    #[test]
    fn restore_reaches_argument_validation() {
        let context = GlobalContext {
            data_dir: Default::default(),
            data_source: "none".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let argv = ["backup".into(), "restore".into()];
        let error = run(&argv, &context, &mut Vec::new()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(!error.message.contains("not built"));
    }

    fn restore_context(data_dir: std::path::PathBuf) -> GlobalContext {
        GlobalContext {
            data_dir,
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    fn restore_argv(
        backup: &std::path::Path,
        target: &std::path::Path,
        key_file: &std::path::Path,
        secret_file: &std::path::Path,
    ) -> Vec<String> {
        vec![
            "backup".to_string(),
            "restore".to_string(),
            backup.display().to_string(),
            "--data-dir".to_string(),
            target.display().to_string(),
            "--key-file".to_string(),
            key_file.display().to_string(),
            "--secret-key-file".to_string(),
            secret_file.display().to_string(),
        ]
    }

    #[cfg(unix)]
    #[test]
    fn restore_with_symlinked_secret_key_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let backup = root.path().join("backup");
        let target = root.path().join("target");
        std::fs::create_dir(&backup).unwrap();
        let key_file = root.path().join("backup.key");
        std::fs::write(&key_file, [9; 32]).unwrap();
        let secret = root.path().join("secret.key");
        std::fs::write(&secret, [7; 32]).unwrap();
        let link = root.path().join("link.key");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let context = restore_context(target.clone());
        let argv = restore_argv(&backup, &target, &key_file, &link);
        let error = run(&argv, &context, &mut Vec::new()).unwrap_err();
        assert!(
            error.message.contains("cannot read key file")
                && error.message.contains("無法讀取金鑰檔案"),
            "a symlinked secret key file must be refused bilingually: {}",
            error.message
        );
        assert!(
            !target.exists(),
            "a refused restore must leave nothing behind"
        );
    }

    #[test]
    fn restore_with_oversize_secret_key_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let backup = root.path().join("backup");
        let target = root.path().join("target");
        std::fs::create_dir(&backup).unwrap();
        let key_file = root.path().join("backup.key");
        std::fs::write(&key_file, [9; 32]).unwrap();
        let secret = root.path().join("secret.key");
        std::fs::write(&secret, vec![7_u8; 1_048_577]).unwrap();
        let context = restore_context(target.clone());
        let argv = restore_argv(&backup, &target, &key_file, &secret);
        let error = run(&argv, &context, &mut Vec::new()).unwrap_err();
        assert!(
            error.message.contains("cannot read key file")
                && error.message.contains("無法讀取金鑰檔案"),
            "an oversize secret key file must be refused bilingually: {}",
            error.message
        );
        assert!(
            !target.exists(),
            "a refused restore must leave nothing behind"
        );
    }

    #[test]
    fn restore_with_valid_secret_key_file_reaches_backup_checks() {
        let root = tempfile::tempdir().unwrap();
        let backup = root.path().join("backup");
        let target = root.path().join("target");
        std::fs::create_dir(&backup).unwrap();
        let key_file = root.path().join("backup.key");
        std::fs::write(&key_file, [9; 32]).unwrap();
        let secret = root.path().join("secret.key");
        std::fs::write(&secret, [7; 32]).unwrap();
        let context = restore_context(target.clone());
        let argv = restore_argv(&backup, &target, &key_file, &secret);
        let error = run(&argv, &context, &mut Vec::new()).unwrap_err();
        assert!(
            !error.message.contains("cannot read key file"),
            "a valid secret key file must pass the key stage: {}",
            error.message
        );
        assert!(
            error.message.contains("incomplete backup"),
            "an empty backup folder must be reported as unfinished: {}",
            error.message
        );
    }

    #[test]
    fn bad_verb_names_all_three_verbs() {
        let context = GlobalContext {
            data_dir: Default::default(),
            data_source: "none".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let argv = ["backup".to_string(), "bogus".to_string()];
        let error = run(&argv, &context, &mut Vec::new()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        for verb in ["create", "restore", "verify"] {
            assert!(
                error.message.contains(verb),
                "usage error must name {verb}: {}",
                error.message
            );
        }
    }

    #[test]
    fn stuck_marker_warning_names_the_marker_in_both_languages() {
        let mut stdout = Vec::new();
        let data = std::path::PathBuf::from("/tmp/data");
        warn_stuck_marker(&mut stdout, &data).unwrap();
        let text = String::from_utf8(stdout).unwrap();
        let marker = data
            .join(wefton_foundation::RESTORE_INCOMPLETE_FILE)
            .display()
            .to_string();
        assert!(text.contains(&marker), "{text}");
        assert!(
            text.contains("restore-incomplete marker could not be removed"),
            "{text}"
        );
        assert!(text.contains("無法移除還原未完成標記"), "{text}");
    }
}

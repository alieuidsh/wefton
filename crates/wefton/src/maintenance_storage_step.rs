use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
#[cfg(target_os = "linux")]
use wefton_foundation::retention_dir::RetentionDir;

use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError, error_code_text};
use wefton_policy_rules::policy_limits::retention_limits_of;
use wefton_storage::st_compact::compact_database;
use wefton_storage::st_message_archive::{MessageArchiveReport, maintain_message_archive};
use wefton_storage::st_must_exist::DataDirPin;
use wefton_storage::st_record_retention::{ProtectSet, prune_project_records};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_pinned_file_store};

use wefton_maintenance::ops_maintenance_steps::{
    MaintenanceStep, StepContext, StepOutcome, StepScope,
};

const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct StorageStep;

impl MaintenanceStep for StorageStep {
    fn name(&self) -> &'static str {
        "storage"
    }
    fn scope(&self) -> StepScope {
        StepScope::Global
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        let (fields, ok) = run_storage(ctx);
        StepOutcome {
            ok,
            fails_run: true,
            fields,
        }
    }
}

enum SubPart {
    Skipped(&'static str),
    Done { ok: bool, field: JsonValue },
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn error_fields(error: &WeftonError) -> BTreeMap<String, JsonValue> {
    let reason = error
        .details
        .get("reason")
        .cloned()
        .unwrap_or(JsonValue::Null);
    BTreeMap::from([
        (
            "code".into(),
            JsonValue::String(error_code_text(error.code)),
        ),
        ("reason".into(), reason),
        ("message".into(), JsonValue::String(error.message.clone())),
    ])
}

fn archive_render(report: &MessageArchiveReport) -> JsonValue {
    let mut fields = BTreeMap::from([
        ("moved".into(), number(report.moved.len() as u64)),
        ("pruned".into(), number(report.archive_pruned.len() as u64)),
        (
            "skipped".into(),
            number(report.skipped_conflicts.len() as u64),
        ),
    ]);
    if let Some(reason) = &report.archive_skipped {
        fields.insert("skipped".into(), JsonValue::String(reason.clone()));
    }
    JsonValue::Object(fields)
}

fn archive_sub_part(
    store: &FileStore,
    retention: &BTreeMap<String, JsonValue>,
    protect: &ProtectSet,
    now: SystemTime,
) -> SubPart {
    match maintain_message_archive(store, &JsonValue::Object(retention.clone()), protect, now) {
        Ok(report) => SubPart::Done {
            ok: true,
            field: archive_render(&report),
        },
        Err(error) => SubPart::Done {
            ok: false,
            field: JsonValue::Object(error_fields(&error)),
        },
    }
}

fn open_store(pin: &DataDirPin, dir: PathBuf) -> FileStore {
    open_pinned_file_store(
        pin,
        FileStoreOptions {
            dir,
            lock_timeout: LOCK_TIMEOUT,
            max_cache_bytes: 0,
        },
    )
}

fn render_collection(pruned: usize, kept: usize, reasons: &BTreeMap<String, usize>) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("pruned".into(), number(pruned as u64)),
        ("kept".into(), number(kept as u64)),
        (
            "keptByReason".into(),
            JsonValue::Object(
                reasons
                    .iter()
                    .map(|(reason, count)| (reason.clone(), number(*count as u64)))
                    .collect(),
            ),
        ),
    ]))
}

fn render_compact(report: &wefton_storage::st_compact::CompactReport) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        (
            "db".into(),
            JsonValue::Object(BTreeMap::from([
                ("bytesBefore".into(), number(report.bytes_before)),
                ("bytesAfter".into(), number(report.bytes_after)),
            ])),
        ),
        ("busy".into(), JsonValue::Bool(report.busy)),
        (
            "vacuumMode".into(),
            JsonValue::String(report.vacuum_mode.into()),
        ),
    ]))
}

enum CompactPart {
    Skipped(&'static str),
    Done(Result<wefton_storage::st_compact::CompactReport, WeftonError>),
}

/// Compact one store directory. A store that has no database file yet has
/// nothing to compact: report it as skipped instead of an open failure.
fn compact_part(dir: &Path) -> CompactPart {
    let db = dir.join("wefton.db");
    match std::fs::symlink_metadata(&db) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            CompactPart::Skipped("no_database")
        }
        _ => CompactPart::Done(compact_database(&db)),
    }
}

fn insert_compact_field(fields: &mut BTreeMap<String, JsonValue>, part: &CompactPart) {
    match part {
        CompactPart::Skipped(reason) => {
            fields.insert(
                "compact".into(),
                JsonValue::Object(BTreeMap::from([(
                    "skipped".into(),
                    JsonValue::String((*reason).into()),
                )])),
            );
        }
        CompactPart::Done(Ok(compact)) => {
            fields.insert("compact".into(), render_compact(compact));
        }
        CompactPart::Done(Err(error)) => {
            fields.insert(
                "compact".into(),
                JsonValue::Object(BTreeMap::from([(
                    "error".into(),
                    JsonValue::Object(error_fields(error)),
                )])),
            );
        }
    }
}

fn project_records(
    pin: &DataDirPin,
    dir: &Path,
    retention: &BTreeMap<String, JsonValue>,
    protect: &ProtectSet,
    now: SystemTime,
    dry_run: bool,
) -> SubPart {
    let store = open_store(pin, dir.to_path_buf());

    let archive = if dry_run {
        SubPart::Skipped("dry_run")
    } else {
        archive_sub_part(&store, retention, protect, now)
    };
    let limits = JsonValue::Object(retention.clone());
    let entries = prune_project_records(&store, &limits, protect, now, dry_run);
    let compact = if dry_run {
        None
    } else {
        Some(compact_part(dir))
    };
    let archive_ok = matches!(
        &archive,
        SubPart::Done { ok: true, .. } | SubPart::Skipped(_)
    );
    let ok = archive_ok
        && entries.is_ok()
        && compact
            .as_ref()
            .is_none_or(|part| matches!(part, CompactPart::Skipped(_) | CompactPart::Done(Ok(_))));
    let mut fields = BTreeMap::new();
    match archive {
        SubPart::Skipped(reason) => {
            fields.insert(
                "messages_archive".into(),
                JsonValue::Object(BTreeMap::from([(
                    "skipped".into(),
                    JsonValue::String(reason.into()),
                )])),
            );
        }
        SubPart::Done { ok: _, field } => {
            fields.insert("messages_archive".into(), field);
        }
    }
    match entries {
        Ok(entries) => {
            fields.insert(
                "records".into(),
                JsonValue::Object(
                    entries
                        .collections
                        .iter()
                        .map(|(name, entry)| {
                            (
                                name.clone(),
                                render_collection(
                                    entry.pruned.len(),
                                    entry.kept,
                                    &entry.kept_by_reason,
                                ),
                            )
                        })
                        .collect(),
                ),
            );
        }
        Err(error) => {
            fields.insert(
                "records".into(),
                JsonValue::Object(BTreeMap::from([(
                    "error".into(),
                    JsonValue::Object(error_fields(&error)),
                )])),
            );
        }
    }
    if let Some(part) = &compact {
        insert_compact_field(&mut fields, part);
    }
    SubPart::Done {
        ok,
        field: JsonValue::Object(fields),
    }
}

fn root_records(pin: &DataDirPin, dir: &Path, dry_run: bool) -> SubPart {
    // No maintenance write while the folder is gone or unreachable: the
    // pin refuses before the compact below touches the database.
    if let Err(error) = pin.check() {
        return SubPart::Done {
            ok: false,
            field: JsonValue::Object(error_fields(&error)),
        };
    }
    let compact = if dry_run {
        None
    } else {
        Some(compact_part(dir))
    };
    let mut fields = BTreeMap::from([(
        "messages_archive".into(),
        JsonValue::Object(BTreeMap::from([(
            "skipped".into(),
            JsonValue::String("root_store".into()),
        )])),
    )]);
    if let Some(part) = &compact {
        insert_compact_field(&mut fields, part);
    }
    let ok = !matches!(
        fields.get("compact"),
        Some(JsonValue::Object(compact)) if compact.contains_key("error")
    );
    SubPart::Done {
        ok,
        field: JsonValue::Object(fields),
    }
}

fn default_retention() -> BTreeMap<String, JsonValue> {
    match retention_limits_of(&JsonValue::Object(BTreeMap::new())) {
        Ok(JsonValue::Object(map)) => map,
        _ => BTreeMap::new(),
    }
}

fn retention_days(retention: &BTreeMap<String, JsonValue>, key: &str, default: u64) -> u64 {
    match retention.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(days))) => *days,
        Some(JsonValue::Number(JsonNumber::Signed(days))) if *days >= 0 => *days as u64,
        _ => default,
    }
}

/// Sealed audit segments are the one journal rotation leaves behind: every
/// command appends, segments seal at 5 MiB, and nothing removed them. The
/// size cap always applies; the age limit only when it is set (its default
/// is null, meaning audit history is kept for its evidence value).
fn audit_segments_part(
    #[cfg(target_os = "linux")] root: &RetentionDir,
    data_dir: &Path,
    retention: &BTreeMap<String, JsonValue>,
    now: SystemTime,
    dry_run: bool,
) -> SubPart {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    let audit = data_dir.join(wefton_foundation::AUDIT_LOG_FILE);
    #[cfg(target_os = "linux")]
    if let Err(error) = root.regular(wefton_foundation::AUDIT_LOG_FILE) {
        if error.kind() == std::io::ErrorKind::NotFound {
            return SubPart::Skipped("no_audit_log");
        }
        return skipped_retention_branch(wefton_foundation::AUDIT_LOG_FILE, &error);
    }
    #[cfg(not(target_os = "linux"))]
    if !audit.exists() {
        return SubPart::Skipped("no_audit_log");
    }
    let max_total_mb = retention_days(retention, "audit_max_total_mb", 200);
    let max_total = max_total_mb.saturating_mul(1024 * 1024);
    let max_age = match retention.get("audit_segments_days") {
        Some(JsonValue::Number(JsonNumber::Unsigned(days))) => {
            Duration::from_secs(days.saturating_mul(86_400))
        }
        Some(JsonValue::Number(JsonNumber::Signed(days))) if *days > 0 => {
            Duration::from_secs((*days as u64).saturating_mul(86_400))
        }
        _ => Duration::MAX,
    };
    let log = open_audit_log(AuditLogOptions {
        file: audit,
        lock_timeout: LOCK_TIMEOUT,
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    #[cfg(target_os = "linux")]
    let outcome = wefton_storage::st_audit_log::audit_segments::prune_sealed_segments_pinned(
        &log, root, max_age, max_total, now, dry_run,
    );
    #[cfg(not(target_os = "linux"))]
    let outcome = wefton_storage::prune_sealed_segments(&log, max_age, max_total, now, dry_run);
    match outcome {
        Ok(report) => SubPart::Done {
            ok: true,
            field: JsonValue::Object(BTreeMap::from([
                ("pruned".into(), number(report.removed.len() as u64)),
                ("bytesFreed".into(), number(report.bytes_freed)),
                (
                    "sizeEvictedWithinAgeLimit".into(),
                    JsonValue::Array(
                        report
                            .within_age_limit
                            .into_iter()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                ("kept".into(), number(report.kept_count as u64)),
                ("dryRun".into(), JsonValue::Bool(report.dry_run)),
            ])),
        },
        #[cfg(target_os = "linux")]
        Err(error) if error.message.contains("is a symlink") => SubPart::Done {
            ok: true,
            field: JsonValue::Object(BTreeMap::from([(
                "skipped".into(),
                JsonValue::String(sweep_skip(error.message)),
            )])),
        },
        Err(error) => SubPart::Done {
            ok: false,
            field: JsonValue::Object(error_fields(&error)),
        },
    }
}

/// The audit index (`audit-index.db`) never checkpoints on close, so its
/// `-wal` sidecar would grow with every command. The storage pass folds it
/// back regularly; a live writer or a missing file waits for the next pass.
fn audit_index_part(data_dir: &Path, dry_run: bool) -> SubPart {
    if dry_run {
        return SubPart::Skipped("dry_run");
    }
    match wefton_storage::st_audit_log::checkpoint_audit_index(data_dir) {
        Ok(report) => SubPart::Done {
            ok: true,
            field: JsonValue::Object(BTreeMap::from([
                ("checkpointed".into(), JsonValue::Bool(report.checkpointed)),
                ("busy".into(), JsonValue::Bool(report.busy)),
                ("walBytesBefore".into(), number(report.wal_bytes_before)),
                ("walBytesAfter".into(), number(report.wal_bytes_after)),
            ])),
        },
        Err(error) => SubPart::Done {
            ok: false,
            field: JsonValue::Object(error_fields(&error)),
        },
    }
}

// The pinned sweep supplies text with the affected path. Keep the original
// detail and translate the reason without splitting paths at punctuation.
#[cfg(target_os = "linux")]
fn sweep_skip(note: String) -> String {
    let reason = if note.ends_with(" is a symlink") {
        "這是符號連結，已略過"
    } else if note == "the data folder is not ours" {
        "資料夾不屬於目前的使用者，已略過"
    } else {
        "無法清理此項目，已略過"
    };
    format!("{note} / {reason}")
}

#[cfg(target_os = "linux")]
fn skipped_retention_branch(branch: &str, error: &std::io::Error) -> SubPart {
    let mut fields = BTreeMap::from([("pruned".into(), number(0)), ("kept".into(), number(0))]);
    if error.kind() != std::io::ErrorKind::NotFound {
        fields.insert(
            "skipped".into(),
            JsonValue::String(sweep_skip(format!("{branch}: {error}"))),
        );
    }
    SubPart::Done {
        ok: true,
        field: JsonValue::Object(fields),
    }
}

/// The dispatch command and its journals exist only on Linux; elsewhere
/// there is nothing to prune.
#[cfg(not(target_os = "linux"))]
fn dispatcher_part(_data_dir: &Path, _dry_run: bool) -> SubPart {
    SubPart::Skipped("no_dispatcher")
}

#[cfg(target_os = "linux")]
fn dispatcher_part(
    root: &RetentionDir,
    journals: &crate::commands::dispatch::dispatch_command::retention::JournalCutoffs,
    dry_run: bool,
) -> SubPart {
    use crate::commands::dispatch::dispatch_command::retention;
    let mut fields = BTreeMap::from([("pruned".into(), number(0)), ("kept".into(), number(0))]);
    let dir = match root.dir("dispatcher") {
        Ok(dir) => dir,
        Err(error) => return skipped_retention_branch("dispatcher", &error),
    };
    // Size is reported, never enforced.
    let sizes = retention::journal_sizes_pinned(&dir);
    fields.insert(
        "journalBytes".into(),
        JsonValue::Object(
            sizes
                .files
                .iter()
                .map(|(name, bytes)| (name.clone(), number(*bytes)))
                .collect(),
        ),
    );
    if let Some((en, _)) = retention::journal_size_note(&sizes) {
        fields.insert("journalSizeNote".into(), JsonValue::String(en));
    }
    match retention::prune_pinned(root, &dir, journals, dry_run) {
        Ok(report) => {
            fields.insert("pruned".into(), number(report.pruned()));
            fields.insert("kept".into(), number(report.kept()));
            fields.insert(
                "telemetry".into(),
                JsonValue::Object(BTreeMap::from([
                    ("pruned".into(), number(report.telemetry_pruned as u64)),
                    ("kept".into(), number(report.telemetry_kept as u64)),
                ])),
            );
            fields.insert(
                "overdue".into(),
                JsonValue::Object(BTreeMap::from([
                    ("pruned".into(), number(report.overdue_pruned as u64)),
                    ("kept".into(), number(report.overdue_kept as u64)),
                ])),
            );
            fields.insert(
                "plans".into(),
                JsonValue::Object(BTreeMap::from([
                    ("pruned".into(), number(report.plans_pruned as u64)),
                    ("kept".into(), number(report.plans_kept as u64)),
                ])),
            );
            SubPart::Done {
                ok: true,
                field: JsonValue::Object(fields),
            }
        }
        Err(error) if error.message.contains("is a symlink") => {
            fields.insert(
                "skipped".into(),
                JsonValue::String(sweep_skip(error.message)),
            );
            SubPart::Done {
                ok: true,
                field: JsonValue::Object(fields),
            }
        }
        Err(error) => {
            fields.extend(error_fields(&error));
            SubPart::Done {
                ok: false,
                field: JsonValue::Object(fields),
            }
        }
    }
}

/// Names wefton itself puts below `tmp/`: check images and scratch clones.
/// Anything else stays: the sweep only removes what wefton made.
const TMP_NAME_PREFIXES: [&str; 4] = [
    "checkimage-",
    "wefton-integrate-",
    "wefton-owed-",
    "wefton-batch-",
];

fn allows_tmp(name: &str, is_dir: bool) -> bool {
    is_dir
        && TMP_NAME_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Check logs are files named `<check>.log` for a check name wefton itself
/// accepts (`check_name_ok`: 1-40 lowercase letters, digits and dashes, the
/// exact form `verify_exec.rs` writes as `{command.name}.log`), and recorded
/// in a task's check evidence. A `*.log` alone is not enough: a foreign
/// `notes.log` stays, and so does our own log whose record is gone.
fn allows_verify_log(name: &str, is_dir: bool) -> bool {
    if is_dir {
        return false;
    }
    let Some(stem) = name.strip_suffix(".log") else {
        return false;
    };
    !stem.is_empty()
        && stem.len() <= 40
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Stems (`<check>` of `<check>.log`) of check logs wefton itself wrote, as
/// recorded in task check evidence (`verify_checks_store.rs`: each evidence
/// row carries `logPath`). A running check has no evidence row yet, so its
/// log is never in the set; it stays through its lock or open file instead.
fn owned_verify_logs(
    pin: &DataDirPin,
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    data_dir: &Path,
) -> (BTreeSet<String>, Vec<String>) {
    use wefton_state_ports::store::StorePort;
    let mut owned = BTreeSet::new();
    let mut problems = Vec::new();
    // Tasks live in project stores (`route` refuses them from the root
    // store): evidence rows are written where the reviews run.
    let mut dirs = Vec::new();
    match projects.projects() {
        Ok(mut listed) => {
            listed.sort_by(|a, b| a.id.cmp(&b.id));
            for project in &listed {
                dirs.push(data_dir.join("projects").join(&project.id));
            }
        }
        Err(_) => {
            problems.push("the project list is unreadable; check logs stay / 無法讀取專案清單，已保留檢查記錄".into());
            return (owned, problems);
        }
    }
    for dir in dirs {
        let store = open_store(pin, dir.clone());
        let rows = match store.list("tasks", &|_| true) {
            Ok(rows) => rows,
            Err(_) => {
                problems.push(format!(
                    "the task records below {} are unreadable; check logs stay / 無法讀取此資料夾下的任務資料，已保留檢查記錄",
                    dir.strip_prefix(data_dir).unwrap_or(&dir).display()
                ));
                continue;
            }
        };
        for row in rows {
            let Some(JsonValue::Array(checks)) = row.fields.get("checks") else {
                continue;
            };
            for check in checks {
                let JsonValue::Object(fields) = check else {
                    continue;
                };
                let Some(JsonValue::String(log)) = fields.get("logPath") else {
                    continue;
                };
                if let Some(stem) = Path::new(log)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.strip_suffix(".log"))
                {
                    owned.insert(stem.to_owned());
                }
            }
        }
    }
    (owned, problems)
}

struct SweepReport {
    removed: u64,
    kept: u64,
    foreign: u64,
    failed: u64,
    skipped: Option<String>,
}

/// Names wefton itself writes below the swept folders (SOAK B). Only these
/// are ever removed; everything else stays and is not even counted as ours.
///
/// | swept path form               | writer                                                      |
/// |-------------------------------|-------------------------------------------------------------|
/// | `tmp/checkimage-<opaque>`     | `ShellImage::create` (`app_entry/n01_check_image.rs`)      |
/// | `tmp/wefton-integrate-<rand>` | `n01_integrate_run.rs:86` (integrate scratch)               |
/// | `tmp/wefton-owed-<rand>`      | `n01_integrate_owed.rs:524` (owed scratch)                  |
/// | `tmp/wefton-batch-<rand>`     | `n01_review_bisect.rs:335` (bisect batch scratch)           |
/// | `logs/verify/<check>.log`     | `verify_exec.rs:662` (`{command.name}.log`, dir `verify`)  |
///
/// A file or folder of a live run stays whatever its age: the sweep keeps
/// an entry whose lock is held, that is open in a live run process, or that
/// the caller names through `live`. Crash-leftover folders carry no
/// file-to-run mapping by construction (their creators are dead), so the
/// storage step passes no live names: a live run's hold is its lock or an
/// open file descriptor, both probed below. Anything that cannot be judged
/// (unreadable metadata, unknown name, another owner, another device, a
/// link, or a folder that changed under the sweep) stays too.
#[cfg(target_os = "linux")]
fn sweep_branch_pinned(
    root: &RetentionDir,
    relative: &str,
    allows: &dyn Fn(&str, bool) -> bool,
    cutoff: Option<SystemTime>,
    dry_run: bool,
) -> SweepReport {
    use wefton_host_state::mod_store::{SweepRules, sweep_pinned};
    let rules = SweepRules {
        allow: allows,
        older_than: cutoff,
        live: &|_: &str| false,
    };
    let counts = sweep_pinned(root, &[relative], &rules, dry_run);
    let skipped = counts
        .skipped
        .into_iter()
        .map(sweep_skip)
        .collect::<Vec<_>>()
        .join("; ");
    SweepReport {
        removed: counts.removed,
        kept: counts.kept,
        foreign: counts.foreign,
        failed: counts.failed,
        skipped: (!skipped.is_empty()).then_some(skipped),
    }
}

/// One sweep for every crash-leftover folder (`tmp/`, `logs/verify/`): it
/// works below the pinned data folder, one entry at a time, without ever
/// following a link, and only deletes a regular file or folder that wefton
/// itself named, that belongs to this user, that lives on the same device
/// as the swept folder, and that is older than the window. A live run or
/// lease still touches its files, so the age window is also the liveness
/// guard: young entries stay. Anything that cannot be judged (unreadable
/// metadata, unknown name, another owner, another device, a link, or a
/// folder that changed under the sweep) stays too. A swept folder that is
/// itself a link is left alone with one sentence saying so.
#[cfg(not(target_os = "linux"))]
fn sweep_dir(
    pin: &DataDirPin,
    relative: &str,
    allows: &dyn Fn(&str, bool) -> bool,
    cutoff: Option<SystemTime>,
    dry_run: bool,
) -> SweepReport {
    let mut report = SweepReport {
        removed: 0,
        kept: 0,
        foreign: 0,
        failed: 0,
        skipped: None,
    };
    if pin.check().is_err() {
        report.failed += 1;
        report.skipped = Some("the data folder changed under the sweep; nothing was judged / 清理期間資料夾已變更，未判定任何項目".into());
        return report;
    }
    let root = pin.path().join(relative);
    let root_meta = match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return report,
        Err(_) => {
            report.failed += 1;
            return report;
        }
        Ok(meta) => meta,
    };
    if root_meta.file_type().is_symlink() {
        report.skipped = Some(format!(
            "{relative} is a symlink; nothing below a link is deleted / 這是符號連結，未刪除連結下的任何項目"
        ));
        return report;
    }
    if !root_meta.file_type().is_dir() {
        report.kept += 1;
        return report;
    }
    #[cfg(unix)]
    let (root_dev, root_ino) = {
        use std::os::unix::fs::MetadataExt;
        (root_meta.dev(), root_meta.ino())
    };
    #[cfg(unix)]
    #[allow(unsafe_code)]
    let me = unsafe { libc::geteuid() };
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return report,
        Err(_) => {
            report.failed += 1;
            return report;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !allows(&name, is_dir) {
            report.kept += 1;
            continue;
        }
        // Never through a link: metadata that follows one judges (and
        // deletes) outside the data folder.
        let meta = match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) if !meta.file_type().is_symlink() => meta,
            _ => {
                report.kept += 1;
                continue;
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != me || meta.dev() != root_dev {
                report.kept += 1;
                continue;
            }
        }
        if !meta.file_type().is_file() && !meta.file_type().is_dir() {
            report.kept += 1;
            continue;
        }
        let stale = cutoff.is_some_and(|cutoff| meta.modified().is_ok_and(|mtime| mtime <= cutoff));
        if !stale {
            report.kept += 1;
            continue;
        }
        // The folder may have been swapped while the sweep runs: the root
        // must still be the same folder, or nothing more is judged.
        let same_root = std::fs::symlink_metadata(&root).is_ok_and(|fresh| {
            fresh.file_type().is_dir() && !fresh.file_type().is_symlink() && {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    fresh.dev() == root_dev && fresh.ino() == root_ino
                }
                #[cfg(not(unix))]
                {
                    true
                }
            }
        });
        if !same_root || pin.check().is_err() {
            report.failed += 1;
            break;
        }
        if dry_run {
            report.removed += 1;
            continue;
        }
        // One last look before the delete: a swap between the judgement
        // above and the removal must not turn the delete outward.
        let kind = std::fs::symlink_metadata(entry.path()).map(|meta| meta.file_type());
        let path = entry.path();
        let done = kind.is_ok_and(|kind| {
            !kind.is_symlink()
                && (kind.is_dir() == is_dir)
                && (kind.is_file() || kind.is_dir())
                && if kind.is_dir() {
                    std::fs::remove_dir_all(&path).is_ok()
                } else {
                    std::fs::remove_file(&path).is_ok()
                }
        });
        if done {
            report.removed += 1;
        } else {
            report.failed += 1;
        }
    }
    report
}

/// Crash leftovers no other rule covers: check images and scratch entries in
/// `tmp/` (their owners remove them on a clean exit, `Drop` or tempdir) and
/// check logs in `logs/verify/`. Anything younger than its window stays, and
/// anything that cannot be judged stays too.
fn files_part(
    #[cfg(target_os = "linux")] root: &RetentionDir,
    pin: &DataDirPin,
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    retention: &BTreeMap<String, JsonValue>,
    now: SystemTime,
    dry_run: bool,
) -> SubPart {
    let tmp_cutoff = now.checked_sub(Duration::from_secs(
        retention_days(retention, "temp_days", 7).saturating_mul(86_400),
    ));
    let log_cutoff = now.checked_sub(Duration::from_secs(
        retention_days(retention, "run_log_days", 14).saturating_mul(86_400),
    ));
    let mut removed = 0_u64;
    let mut kept = 0_u64;
    let mut foreign = 0_u64;
    let mut failed = 0_u64;
    let mut skipped: Vec<String> = Vec::new();
    let data_dir = pin.path().to_path_buf();
    let (owned, mut problems) = owned_verify_logs(pin, projects, &data_dir);
    skipped.append(&mut problems);
    let allows_owned_verify = |name: &str, is_dir: bool| {
        allows_verify_log(name, is_dir)
            && name
                .strip_suffix(".log")
                .is_some_and(|stem| owned.contains(stem))
    };
    struct SweepSpec<'a> {
        relative: &'static str,
        allows: &'a dyn Fn(&str, bool) -> bool,
        cutoff: Option<SystemTime>,
    }
    for spec in [
        SweepSpec {
            relative: "tmp",
            allows: &allows_tmp,
            cutoff: tmp_cutoff,
        },
        SweepSpec {
            relative: "logs/verify",
            allows: &allows_owned_verify,
            cutoff: log_cutoff,
        },
    ] {
        #[cfg(target_os = "linux")]
        let report = sweep_branch_pinned(root, spec.relative, spec.allows, spec.cutoff, dry_run);
        #[cfg(not(target_os = "linux"))]
        let report = sweep_dir(pin, spec.relative, spec.allows, spec.cutoff, dry_run);
        removed += report.removed;
        kept += report.kept;
        foreign += report.foreign;
        failed += report.failed;
        if let Some(note) = report.skipped {
            skipped.push(note);
        }
    }
    let mut fields = BTreeMap::from([
        ("removed".into(), number(removed)),
        ("kept".into(), number(kept)),
        ("foreign".into(), number(foreign)),
        ("failed".into(), number(failed)),
    ]);
    if !skipped.is_empty() {
        fields.insert("skipped".into(), JsonValue::String(skipped.join("; ")));
    }
    SubPart::Done {
        ok: failed == 0,
        field: JsonValue::Object(fields),
    }
}

/// Day and size keys the global sweeps answer to. A project's limits only
/// ever delete that project's rows; audit segments, dispatcher journals,
/// leftover folders and index generations belong to no single project, so
/// they use the widest limit of all projects.
const GLOBAL_LIMIT_KEYS: [&str; 4] = [
    "run_log_days",
    "temp_days",
    "audit_max_total_mb",
    "audit_segments_days",
];

fn limit_days(value: Option<&JsonValue>) -> u64 {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(days))) => *days,
        Some(JsonValue::Number(JsonNumber::Signed(days))) if *days >= 0 => *days as u64,
        _ => 0,
    }
}

/// The widest of two limits for global data. An age limit that is not a
/// number keeps data without bound, which beats every number; sizes and
/// day counts take the maximum.
fn wider_limit(key: &str, have: Option<&JsonValue>, next: Option<&JsonValue>) -> JsonValue {
    if key == "audit_segments_days"
        && (have.is_none_or(|v| !matches!(v, JsonValue::Number(_)))
            || next.is_none_or(|v| !matches!(v, JsonValue::Number(_))))
    {
        return JsonValue::Null;
    }
    number(limit_days(have).max(limit_days(next)))
}

fn effective_map(
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    id: &str,
) -> Option<BTreeMap<String, JsonValue>> {
    let record =
        wefton_maintenance::ops_retention_data::project_with_effective_limits(projects, id).ok()?;
    let limits = match &record.policy {
        JsonValue::Object(policy) => policy.get("limits").cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    };
    match retention_limits_of(&limits) {
        Ok(JsonValue::Object(map)) => Some(map),
        _ => None,
    }
}

struct GlobalLimits {
    retention: BTreeMap<String, JsonValue>,
    #[cfg(target_os = "linux")]
    journals: crate::commands::dispatch::dispatch_command::retention::JournalCutoffs,
}

/// The widest limit of all projects for the global sweeps, plus one journal
/// cutoff per project so a project's rows are judged by its own window. A
/// project whose limits cannot be read vetoes every global sweep: failing
/// closed beats deleting another project's data on a guess.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn global_limits(
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    now: SystemTime,
) -> Option<GlobalLimits> {
    #[cfg(target_os = "linux")]
    use crate::commands::dispatch::dispatch_command::retention::JournalCutoffs;
    #[cfg(target_os = "linux")]
    let now_ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    #[cfg(target_os = "linux")]
    let cutoff = |days: u64| now_ms.saturating_sub(days.saturating_mul(86_400_000));
    let mut listed = projects.projects().ok()?;
    listed.sort_by(|a, b| a.id.cmp(&b.id));
    // The widest limit of all projects; with no projects at all the global
    // sweeps fall back to the defaults.
    let mut retention: BTreeMap<String, JsonValue> = default_retention();
    #[cfg(target_os = "linux")]
    let mut journals = JournalCutoffs {
        widest_ms: 0,
        by_project: BTreeMap::new(),
    };
    let mut seen = false;
    for project in &listed {
        let map = effective_map(projects, &project.id)?;
        #[cfg(target_os = "linux")]
        journals.by_project.insert(
            project.id.clone(),
            cutoff(retention_days(&map, "run_log_days", 14)),
        );
        if !seen {
            retention = map;
            seen = true;
            continue;
        }
        for key in GLOBAL_LIMIT_KEYS {
            let merged = wider_limit(key, retention.get(key), map.get(key));
            retention.insert(key.into(), merged);
        }
    }
    #[cfg(target_os = "linux")]
    {
        journals.widest_ms = cutoff(retention_days(&retention, "run_log_days", 14));
    }
    Some(GlobalLimits {
        retention,
        #[cfg(target_os = "linux")]
        journals,
    })
}

/// Code index generations keep the present generation and the one before
/// per lane (`prune_generations`); the storage step runs that bound
/// unattended for every index below the data folder, so generations stop
/// growing between typed `wefton index prune` runs. A dry run judges
/// nothing and stays a skip; a repository whose lock is held keeps its
/// generations until the next pass.
#[cfg(target_os = "linux")]
fn index_part(root: &RetentionDir, data_dir: &Path, now: SystemTime, dry_run: bool) -> SubPart {
    use wefton_code_index::generations::{
        DEFAULT_PRUNE_GRACE_MS, RepoIndexPaths, prune_generations_pinned,
    };
    if dry_run {
        return SubPart::Skipped("dry_run");
    }
    let index = match root.dir("index") {
        Ok(dir) => dir,
        Err(error) => return skipped_retention_branch("index", &error),
    };
    let mut names = match index.names() {
        Ok(names) => names,
        Err(error) => return skipped_retention_branch("index", &error),
    };
    names.sort();
    let now_ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    let mut pruned = 0;
    let mut kept = 0;
    let mut skipped_repos = 0;
    let mut skipped = Vec::new();
    let mut failed = false;
    for name in names {
        let Ok(paths) = RepoIndexPaths::new(data_dir, &name) else {
            kept += 1;
            continue;
        };
        let repo = match index.dir(&name) {
            Ok(repo) => repo,
            Err(error) => {
                skipped.push(sweep_skip(format!("index/{name}: {error}")));
                continue;
            }
        };
        match prune_generations_pinned(&paths, &repo, now_ms, DEFAULT_PRUNE_GRACE_MS) {
            Ok(report) => {
                pruned += report.removed.len() as u64;
                kept += report.kept.len() as u64;
            }
            Err(error)
                if error.details.get("reason")
                    == Some(&JsonValue::String("index_repo_locked".into())) =>
            {
                skipped_repos += 1;
            }
            Err(error) => {
                failed |= !error.message.contains("is a symlink");
                skipped.push(sweep_skip(format!("index/{name}: {}", error.message)));
            }
        }
    }
    let mut fields = BTreeMap::from([
        ("pruned".into(), number(pruned)),
        ("kept".into(), number(kept)),
        ("skippedRepos".into(), number(skipped_repos)),
    ]);
    if !skipped.is_empty() {
        fields.insert("skipped".into(), JsonValue::String(skipped.join("; ")));
    }
    SubPart::Done {
        ok: !failed,
        field: JsonValue::Object(fields),
    }
}

#[cfg(not(target_os = "linux"))]
fn index_part(data_dir: &Path, now: SystemTime, dry_run: bool) -> SubPart {
    use wefton_code_index::generations::{
        DEFAULT_PRUNE_GRACE_MS, RepoIndexPaths, prune_generations,
    };
    if dry_run {
        return SubPart::Skipped("dry_run");
    }
    let now_ms = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    let mut pruned = 0_u64;
    let mut kept = 0_u64;
    let mut skipped_repos = 0_u64;
    let mut failed = 0_u64;
    let entries = match std::fs::read_dir(data_dir.join("index")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SubPart::Done {
                ok: true,
                field: JsonValue::Object(BTreeMap::from([
                    ("pruned".into(), number(0)),
                    ("kept".into(), number(0)),
                    ("skippedRepos".into(), number(0)),
                ])),
            };
        }
        Err(_) => {
            return SubPart::Done {
                ok: false,
                field: JsonValue::Object(BTreeMap::from([(
                    "error".into(),
                    JsonValue::String("index_dir_unreadable".into()),
                )])),
            };
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Only real folders wefton made: the paths constructor validates
        // the repository id, and links or files are never repositories.
        let usable = std::fs::symlink_metadata(entry.path())
            .is_ok_and(|meta| meta.file_type().is_dir() && !meta.file_type().is_symlink());
        let paths = if usable {
            RepoIndexPaths::new(data_dir, &name).ok()
        } else {
            None
        };
        let Some(paths) = paths else {
            kept += 1;
            continue;
        };
        match prune_generations(&paths, now_ms, DEFAULT_PRUNE_GRACE_MS) {
            Ok(report) => {
                pruned += report.removed.len() as u64;
                kept += report.kept.len() as u64;
            }
            Err(error)
                if error.details.get("reason")
                    == Some(&JsonValue::String("index_repo_locked".into())) =>
            {
                skipped_repos += 1;
            }
            Err(_) => {
                failed += 1;
            }
        }
    }
    SubPart::Done {
        ok: failed == 0,
        field: JsonValue::Object(BTreeMap::from([
            ("pruned".into(), number(pruned)),
            ("kept".into(), number(kept)),
            ("skippedRepos".into(), number(skipped_repos)),
        ])),
    }
}

fn run_storage(ctx: &StepContext<'_>) -> (BTreeMap<String, JsonValue>, bool) {
    let data_dir = ctx.request.data_dir.clone();
    let now = ctx.request.now;

    let resolved: Option<BTreeMap<String, JsonValue>> = match &ctx.request.project_id {
        Some(id) => effective_map(ctx.coordinator.projects().as_ref(), id),
        // Without a project only the global sweeps can run, on the widest
        // limit of all projects; the project rows stay untouched.
        None => None,
    };
    let global: Option<GlobalLimits> = global_limits(ctx.coordinator.projects().as_ref(), now);
    let protect: Result<ProtectSet, WeftonError> = match &ctx.request.project_id {
        Some(id) => ctx.coordinator.busy_agent_ids(id).map(|set| ProtectSet {
            busy_agent_ids: set,
        }),
        None => Ok(ProtectSet::default()),
    };
    let busy_error = |error: &WeftonError| SubPart::Done {
        ok: false,
        field: JsonValue::Object(error_fields(error)),
    };

    // One pin for the whole pass: nothing below a gone or unreachable
    // folder is written or remade; the failure shows in both parts.
    #[cfg(target_os = "linux")]
    let opened = wefton_storage::st_must_exist::pin_retention_data_dir(&data_dir);
    #[cfg(not(target_os = "linux"))]
    let opened = wefton_storage::st_must_exist::pin_data_dir(&data_dir);
    let pin = match opened {
        Ok(pin) => pin,
        Err(error) => {
            let field = JsonValue::Object(error_fields(&error));
            let mut fields = BTreeMap::new();
            fields.insert("project_records".into(), field.clone());
            fields.insert("root_records".into(), field);
            return (fields, false);
        }
    };

    #[cfg(target_os = "linux")]
    let (pin, root) = pin;
    let project_part = match (&ctx.request.project_id, &resolved, &protect) {
        (None, _, _) => SubPart::Skipped("no_project"),
        (Some(_), None, _) => SubPart::Skipped("limits_unresolved"),
        (Some(_), Some(_), Err(error)) => busy_error(error),
        (Some(id), Some(retention), Ok(protect)) => project_records(
            &pin,
            &data_dir.join("projects").join(id),
            retention,
            protect,
            now,
            ctx.request.dry_run,
        ),
    };
    let root_part = match (&ctx.request.project_id, &protect) {
        // A project that does not exist has no records and no busy agents:
        // skip before the busy-agent lookup can fail the part. A lookup
        // failure for an existing project is still told below.
        (Some(_), _) if resolved.is_none() => SubPart::Skipped("limits_unresolved"),
        (Some(_), Err(error)) => busy_error(error),
        _ => root_records(&pin, &data_dir, ctx.request.dry_run),
    };

    let mut fields = BTreeMap::new();
    let mut failed = 0_u32;
    let mut merged_records: BTreeMap<String, JsonValue> = BTreeMap::new();
    let mut compact_before = 0_u64;
    let mut compact_after = 0_u64;
    let mut compact_busy = false;
    let mut vacuum_mode: Option<String> = None;
    let mut compact_present = false;
    let mut record_sub = |name: &str, part: &SubPart| match part {
        SubPart::Skipped(reason) => {
            fields.insert(
                name.into(),
                JsonValue::Object(BTreeMap::from([(
                    "skipped".into(),
                    JsonValue::String((*reason).into()),
                )])),
            );
        }
        SubPart::Done { ok, field } => {
            if !ok {
                failed += 1;
            }
            fields.insert(name.into(), field.clone());
            if let JsonValue::Object(part_fields) = field {
                if let Some(JsonValue::Object(records)) = part_fields.get("records") {
                    for (collection, entry) in records {
                        merged_records.insert(collection.clone(), entry.clone());
                    }
                }
                if let Some(JsonValue::Object(compact)) = part_fields.get("compact") {
                    if let Some(JsonValue::Object(db)) = compact.get("db") {
                        let bytes = |key: &str| match db.get(key) {
                            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
                            Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => *n as u64,
                            _ => 0,
                        };
                        compact_before = compact_before.saturating_add(bytes("bytesBefore"));
                        compact_after = compact_after.saturating_add(bytes("bytesAfter"));
                    }
                    compact_busy =
                        compact_busy || matches!(compact.get("busy"), Some(JsonValue::Bool(true)));
                    if vacuum_mode.is_none() {
                        vacuum_mode = match compact.get("vacuumMode") {
                            Some(JsonValue::String(mode)) => Some(mode.clone()),
                            _ => None,
                        };
                    }
                    compact_present = compact_present || compact.contains_key("db");
                }
            }
        }
    };
    record_sub("project_records", &project_part);
    record_sub("root_records", &root_part);
    match &global {
        None => {
            for name in ["audit_segments", "dispatcher", "files", "index"] {
                record_sub(name, &SubPart::Skipped("limits_unresolved"));
            }
        }
        Some(limits) => {
            let dry_run = ctx.request.dry_run;
            record_sub(
                "audit_segments",
                &audit_segments_part(
                    #[cfg(target_os = "linux")]
                    &root,
                    &data_dir,
                    &limits.retention,
                    now,
                    dry_run,
                ),
            );
            #[cfg(target_os = "linux")]
            record_sub(
                "dispatcher",
                &dispatcher_part(&root, &limits.journals, dry_run),
            );
            #[cfg(not(target_os = "linux"))]
            record_sub("dispatcher", &dispatcher_part(&data_dir, dry_run));
            record_sub(
                "files",
                &files_part(
                    #[cfg(target_os = "linux")]
                    &root,
                    &pin,
                    ctx.coordinator.projects().as_ref(),
                    &limits.retention,
                    now,
                    dry_run,
                ),
            );
            #[cfg(target_os = "linux")]
            record_sub("index", &index_part(&root, &data_dir, now, dry_run));
            #[cfg(not(target_os = "linux"))]
            record_sub("index", &index_part(&data_dir, now, dry_run));
        }
    }

    record_sub(
        "audit_index",
        &audit_index_part(&data_dir, ctx.request.dry_run),
    );

    if !merged_records.is_empty() {
        fields.insert("records".into(), JsonValue::Object(merged_records));
    }
    if compact_present {
        fields.insert(
            "compact".into(),
            JsonValue::Object(BTreeMap::from([
                (
                    "db".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("bytesBefore".into(), number(compact_before)),
                        ("bytesAfter".into(), number(compact_after)),
                    ])),
                ),
                ("busy".into(), JsonValue::Bool(compact_busy)),
                (
                    "vacuumMode".into(),
                    vacuum_mode.map_or(JsonValue::Null, JsonValue::String),
                ),
            ])),
        );
    }

    // The broker folders of killed turns go at every turn start; the
    // maintenance round takes them too (a dry run only counts them).
    #[cfg(target_os = "linux")]
    {
        let broker_reaped = if ctx.request.dry_run {
            crate::app_entry::worker_cli::count_stale_broker_dirs()
        } else {
            crate::app_entry::worker_cli::reap_stale_broker_dirs()
        };
        fields.insert("broker_reaped".into(), number(broker_reaped as u64));
    }

    let ok = failed == 0;
    (fields, ok)
}

pub fn installed_steps() -> Vec<Box<dyn MaintenanceStep>> {
    use wefton_maintenance::ops_maintenance_steps::default_steps;
    let mut steps = default_steps();
    steps.push(Box::new(StorageStep));
    steps.push(Box::new(
        wefton_maintenance::ops_integration_branches::IntegrationBranchesStep,
    ));
    steps
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn sweep_skip_explains_links_in_both_languages() {
    let folder = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("missing", folder.path().join("tmp")).unwrap();
    let root = RetentionDir::open(folder.path()).unwrap();
    let report = sweep_branch_pinned(&root, "tmp", &allows_tmp, None, true);
    let note = report.skipped.unwrap();
    assert!(
        note.contains("tmp is a symlink") && note.contains("符號連結"),
        "{note}"
    );
    assert!(sweep_skip("the data folder is not ours".into()).contains("不屬於"));
}

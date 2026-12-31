//! Check the published release and hand the verified files to its installer.

use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::app_entry::runtime_fetch::FETCH_BUDGET;
use crate::app_entry::setup_fetch::fetch_wefton_release_asset;
use crate::n01_commands::shared::{Flags, io_failure, usage};
use crate::uninstall_command::{RECORD, RECORD_MAX_BYTES, matching_install_entry, prefix_of};
use sha2::{Digest, Sha256};
use wefton_artifacts::http_transfer::WEFTON_LATEST_RELEASE;
use wefton_cli::cli_output::ExitCode;
use wefton_cli::ui_text::pick;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::runtime_list::resolve::{compare, parse_version};
use wefton_execution_ports::http::{HttpTransferRequest, HttpTransferResult};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::fs_probe::read_regular_file_bounded;

pub(crate) const SUMS: &str = "SHA256SUMS";
pub(crate) const SCRIPT: &str = "install.sh";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const ARCHIVE_SUFFIX: &str = "-x86_64-unknown-linux-gnu.tar.gz";
pub(crate) const SUMS_LIMIT: u64 = 64 * 1024;
const SCRIPT_LIMIT: u64 = 256 * 1024;
// Match the release installer's archive and program caps.
const ARCHIVE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const PROGRAM_LIMIT: u64 = 512 * 1024 * 1024;

fn error(code: ErrorCode, reason: &str, english: &str, chinese: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{english} / {chinese}"),
        details: [
            ("reason".into(), JsonValue::String(reason.into())),
            ("message_zh_tw".into(), JsonValue::String(chinese.into())),
        ]
        .into(),
    }
}

fn require_host_authority(argv: &[String], context: &GlobalContext) -> Result<(), WeftonError> {
    use wefton_cli::sandbox_role::{SandboxPlace, answer};
    if context.data_source == "worker-cli" || answer().place != SandboxPlace::Outside {
        return Err(error(
            ErrorCode::Forbidden,
            "sandbox_person_refused",
            "Run wefton update on the host outside the sandbox.",
            "請在沙盒外的主機上執行 wefton update。",
        ));
    }
    let _ = wefton_cli::caller::admit(argv, &wefton_cli::caller::binding())?;
    Ok(())
}

/// Installing an update is a person's act: the one
/// [`wefton_cli::person::admit_person`] decides, and anything but a
/// person on the host (a leader with a live lease included) is refused
/// with the command for the person. Read-only `--check` stays open to
/// every caller; this gate runs only before the install.
fn require_install_person(
    argv: &[String],
    flag_actor: Option<&str>,
    context: &GlobalContext,
) -> Result<wefton_cli::person::Person, WeftonError> {
    let actor = flag_actor.or(context.actor.as_deref());
    if let Ok(person) = wefton_cli::person::admit_person(actor, context.data_source == "worker-cli")
    {
        return Ok(person);
    }
    let mut command = wefton_foundation::next_command::PrintedCommand::wefton(&["update"]);
    if argv.iter().any(|arg| arg == "--json") {
        command = command.arg("--json");
    }
    let command = command.flag_raw("actor", "human:<name>").to_string();
    // Update takes no --data-dir flag, so a folder chosen through the
    // environment is pinned with WEFTON_DATA_DIR: pasted as printed
    // the person approves the same folder the refused run saw.
    let command = if context.data_source == "env" {
        match context.data_dir.to_str() {
            Some(dir) => format!(
                "WEFTON_DATA_DIR={} {command}",
                wefton_foundation::next_command::quote(dir)
            ),
            None => command,
        }
    } else {
        command
    };
    Err(error(
        ErrorCode::Forbidden,
        "update_person_only",
        &format!(
            "Only a person on the host can install an update: ask the person to run `{command}`."
        ),
        &format!("只有主機上的人員可以安裝更新：請該人員執行 `{command}`。"),
    ))
}

/// Who installed which release, recorded in the data directory's own
/// audit log. A machine that never kept wefton state has no log to
/// extend; the update then leaves the install record as its trace.
/// An install whose record is not yet in the audit log: written before
/// the install runs, removed after its record lands. A later run finds
/// it and completes the record, so a failed append is never lost
/// forever. Beside the store it vouches for; nothing without a store
/// leaves one.
const INSTALL_MARKER: &str = "update.pending.json";

fn store_kept(data_dir: &std::path::Path) -> bool {
    data_dir
        .join(wefton_foundation::data_folder::DATA_STORE_FILE)
        .is_file()
}

fn write_install_marker(
    data_dir: &std::path::Path,
    from: &str,
    to: &str,
) -> Result<(), WeftonError> {
    if !store_kept(data_dir) {
        return Ok(());
    }
    let body = serde_json::json!({"fromVersion": from, "toVersion": to}).to_string();
    let tmp = data_dir.join(format!("{INSTALL_MARKER}.{}.tmp", std::process::id()));
    if let Err(error) = std::fs::write(&tmp, body) {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_failure(error));
    }
    if let Err(error) = std::fs::rename(&tmp, data_dir.join(INSTALL_MARKER)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_failure(error));
    }
    Ok(())
}

fn read_install_marker(data_dir: &std::path::Path) -> Option<(String, String)> {
    let bytes = read_regular_file_bounded(&data_dir.join(INSTALL_MARKER), 1024).ok()?;
    let marker: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let from = marker.get("fromVersion")?.as_str()?;
    let to = marker.get("toVersion")?.as_str()?;
    if from.is_empty() || to.is_empty() || from.len() > 64 || to.len() > 64 {
        return None;
    }
    Some((from.to_owned(), to.to_owned()))
}

/// Remove the marker only when it still vouches for this run's own
/// install: a concurrent update's marker is never ours to clear.
fn clear_install_marker(data_dir: &std::path::Path, from: &str, to: &str) {
    let mine = read_install_marker(data_dir)
        .is_some_and(|(have_from, have_to)| have_from == from && have_to == to);
    if mine {
        let _ = std::fs::remove_file(data_dir.join(INSTALL_MARKER));
    }
}

/// A marker whose install completed but whose record never landed:
/// append it now, marked as repaired, and clear the marker. Only a
/// person repairs; anyone else leaves the marker for a later person
/// run. Best effort on a read that cannot fail the run's own answer:
/// no marker, or no store left to repair into, is simply nothing.
fn repair_install_record(
    argv: &[String],
    flags_actor: Option<&str>,
    context: &GlobalContext,
) -> Result<(), WeftonError> {
    let marker = match read_install_marker(&context.data_dir) {
        Some(marker) => marker,
        None => return Ok(()),
    };
    if !store_kept(&context.data_dir) {
        let _ = std::fs::remove_file(context.data_dir.join(INSTALL_MARKER));
        return Ok(());
    }
    let Ok(person) = require_install_person(argv, flags_actor, context) else {
        return Ok(());
    };
    audit_installed(context, &person, &marker.0, &marker.1, true)?;
    clear_install_marker(&context.data_dir, &marker.0, &marker.1);
    Ok(())
}

fn audit_installed(
    context: &GlobalContext,
    person: &wefton_cli::person::Person,
    from: &str,
    to: &str,
    repaired: bool,
) -> Result<(), WeftonError> {
    let actor = person.actor();
    if !store_kept(&context.data_dir) {
        return Ok(());
    }
    let state = crate::web_fetch::open_state_ports(&context.data_dir).map_err(|audit_error| {
        error(
            ErrorCode::IoError,
            "update_audit_failed",
            &format!(
                "Updated wefton, but the install record failed: {}.",
                audit_error.message
            ),
            &format!(
                "已更新 wefton，但無法寫入安裝紀錄：{}。",
                audit_error.message
            ),
        )
    })?;
    let mut fields = [
        (
            "fromVersion".to_string(),
            JsonValue::String(from.to_owned()),
        ),
        ("toVersion".to_string(), JsonValue::String(to.to_owned())),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    if repaired {
        fields.insert("repaired".to_string(), JsonValue::Bool(true));
    }
    let data = JsonValue::Object(fields);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "update.installed",
        &JsonValue::Null,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state
        .audit()
        .append(&event, &mut |_| {})
        .map(|_| ())
        .map_err(|append_error| {
            error(
                ErrorCode::IoError,
                "update_audit_failed",
                &format!(
                    "Updated wefton, but the install record failed: {}.",
                    append_error.message
                ),
                &format!(
                    "已更新 wefton，但無法寫入安裝紀錄：{}。",
                    append_error.message
                ),
            )
        })
}

fn installation_prefix() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if exe.file_name()? != "wefton" {
        return None;
    }
    let prefix = prefix_of(&exe)?;
    let record = read_regular_file_bounded(&prefix.join(RECORD), RECORD_MAX_BYTES).ok()?;
    let record = std::str::from_utf8(&record).ok()?;
    // Hash what the kernel is executing, even if another installer has
    // since replaced the path. The record must name this exact program.
    let mut running = File::open("/proc/self/exe").ok()?;
    let digest = hash_file(&mut running, PROGRAM_LIMIT).ok()??;
    matching_install_entry(record, &exe, &digest)?;
    Some(prefix.to_path_buf())
}

pub(crate) fn hash_file(file: &mut File, cap: u64) -> std::io::Result<Option<String>> {
    let mut limited = file.take(cap + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = limited.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok((limited.limit() != 0).then(|| wefton_contracts::runtime_list::hex(&hash.finalize())))
}

pub(crate) fn release_asset(
    stage: &Path,
    name: &str,
    cap: u64,
    budget: std::time::Duration,
) -> Result<HttpTransferResult, WeftonError> {
    let request = HttpTransferRequest {
        source_ref: format!("{WEFTON_LATEST_RELEASE}{name}"),
        staging_destination: stage.to_path_buf(),
        max_bytes: cap,
        expected_sha512_sri: None,
        declared_redirect_host: None,
        deadline: PlatformDeadline {
            operation_id: "wefton-update".into(),
            phase: "fetch".into(),
            remaining_ms: u64::try_from(budget.as_millis()).unwrap_or(0),
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    fetch_wefton_release_asset(&request).map_err(|cause| {
        let mut result = error(
            cause.code,
            "update_download_failed",
            &format!("Could not download {name} from the wefton release. Nothing was changed."),
            &format!("無法從 wefton 發行版本下載 {name}。未做任何更動。"),
        );
        if let Some(reason) = cause.details.get("reason") {
            result.details.insert("cause".into(), reason.clone());
        }
        if let Some(status) = cause.details.get("http_status") {
            result.details.insert("http_status".into(), status.clone());
        }
        result
    })
}

pub(crate) fn no_release(error: &WeftonError) -> bool {
    error.details.get("cause") == Some(&JsonValue::String("http_release_gone".into()))
        && error.details.get("http_status")
            == Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(404),
            ))
}

fn listed_name(line: &str) -> Option<&str> {
    let name = line.split_ascii_whitespace().nth(1)?;
    Some(name.strip_prefix('*').unwrap_or(name))
}

pub(crate) fn archive_version(sums: &str) -> Option<(&str, &str)> {
    let mut archives = sums.lines().filter_map(|line| {
        let name = listed_name(line)?;
        let version = name.strip_prefix("wefton-")?.strip_suffix(ARCHIVE_SUFFIX)?;
        Some((name, version))
    });
    let (name, version) = archives.next()?;
    (archives.next().is_none() && version.trim() == version && parse_version(version).is_ok())
        .then_some((name, version))
}

pub(crate) fn expected_hash<'a>(sums: &'a str, name: &str) -> Result<&'a str, WeftonError> {
    let mut entries = sums.lines().filter(|line| listed_name(line) == Some(name));
    if let Some(line) = entries.next()
        && entries.next().is_none()
        && let Some((hash, rest)) = line.split_at_checked(64)
        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        && (rest.strip_prefix("  ") == Some(name) || rest.strip_prefix(" *") == Some(name))
    {
        return Ok(hash);
    }
    Err(error(
        ErrorCode::IntegrityFailure,
        "update_bad_sums",
        &format!("{SUMS} must contain exactly one valid checksum for {name}. Nothing was changed."),
        &format!("{SUMS} 必須包含一筆且僅一筆有效的 {name} 檢查碼。未做任何更動。"),
    ))
}

fn check_hash(name: &str, expected: &str, actual: &str) -> Result<(), WeftonError> {
    if expected == actual {
        return Ok(());
    }
    Err(error(
        ErrorCode::IntegrityFailure,
        "update_checksum_mismatch",
        &format!("Checksum mismatch for {name}. Nothing was changed."),
        &format!("{name} 的檢查碼不符。未做任何更動。"),
    ))
}

/// Runs the installer. Takes the person's proof, minted by
/// `require_install_person` above: what does not ask does not compile.
fn install(
    _person: &wefton_cli::person::Person,
    stage: &Path,
    prefix: &Path,
    sums_path: &Path,
    sums: &str,
    name: &str,
) -> Result<(), WeftonError> {
    let script_hash = expected_hash(sums, SCRIPT)?;
    let archive_hash = expected_hash(sums, name)?;
    let script = release_asset(stage, SCRIPT, SCRIPT_LIMIT, FETCH_BUDGET)?;
    let mut script = File::open(script.staged_path).map_err(io_failure)?;
    let actual = hash_file(&mut script, SCRIPT_LIMIT)
        .map_err(io_failure)?
        .unwrap_or_default();
    check_hash(SCRIPT, script_hash, &actual)?;
    script.rewind().map_err(io_failure)?;
    let archive = release_asset(stage, name, ARCHIVE_LIMIT, FETCH_BUDGET)?;
    check_hash(name, archive_hash, &archive.sha256)?;
    // The installer needs the original archive basename. It verifies its
    // own private snapshot against these same sums before extracting.
    let named_archive = stage.join(name);
    fs::rename(archive.staged_path, &named_archive).map_err(io_failure)?;
    // Run the very handle that was hashed. The installer owns the lock and
    // both renames. Bound its wait around the existing tar and flock limits.
    let status = Command::new("/usr/bin/timeout")
        .args([
            "--foreground",
            "--kill-after=5s",
            "900s",
            "/bin/sh",
            "-s",
            "--",
            "--archive",
        ])
        .arg(named_archive)
        .arg("--sums")
        .arg(sums_path)
        .arg("--prefix")
        .arg(prefix)
        .env("TMPDIR", stage)
        .stdin(script)
        .stdout(Stdio::null())
        .status();
    if status.is_ok_and(|status| status.success()) {
        return Ok(());
    }
    Err(error(
        ErrorCode::IoError,
        "update_install_failed",
        "The release installer did not complete successfully.",
        "發行版本的安裝程式未順利完成。",
    ))
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv
        .iter()
        .any(|arg| arg == "--data-dir" || arg.starts_with("--data-dir="))
    {
        return Err(usage(
            "wefton update does not take --data-dir / wefton update 不接受 --data-dir",
        ));
    }
    let flags = Flags::parse_declared(&argv[1..], wefton_feature_ports::commands::flags::UPDATE)?;
    if !flags.words.is_empty() {
        return Err(usage(
            "wefton update takes no positional arguments / wefton update 不接受位置參數",
        ));
    }
    require_host_authority(argv, context)?;
    if !cfg!(all(target_arch = "x86_64", target_env = "gnu")) {
        return Err(error(
            ErrorCode::Unsupported,
            "update_platform_unsupported",
            "There is no install.sh release for this platform.",
            "目前的發行版本未提供適用於這個平台的 install.sh。",
        ));
    }
    let prefix = installation_prefix().ok_or_else(|| {
        error(
            ErrorCode::Forbidden,
            "update_not_installed",
            "This program has no matching install.sh record. Use the README installation steps or update it with the tool you installed it with.",
            "找不到符合此程式的 install.sh 紀錄。請依 README 安裝，或用原本的安裝工具更新。",
        )
    })?;
    let tmp = std::path::absolute(std::env::temp_dir()).map_err(io_failure)?;
    let stage = tempfile::Builder::new()
        .prefix("wefton-update-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(tmp)
        .map_err(io_failure)?;
    let fetched_sums = match release_asset(stage.path(), SUMS, SUMS_LIMIT, FETCH_BUDGET) {
        Ok(sums) => sums,
        Err(error) if no_release(&error) => {
            stage.close().map_err(io_failure)?;
            let en = "no release published yet";
            let zh = "尚未發布任何版本";
            if flags.has_json() {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({
                        "status": "no_release", "currentVersion": CURRENT,
                        "latestVersion": null, "message": en, "messageZhTw": zh,
                    })
                )
                .map_err(io_failure)?;
            } else {
                writeln!(out, "{en} / {zh}").map_err(io_failure)?;
            }
            return Ok(ExitCode::Success);
        }
        Err(error) => return Err(error),
    };
    let sums = read_regular_file_bounded(&fetched_sums.staged_path, SUMS_LIMIT)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let (sums, name, latest) = sums
        .as_deref()
        .and_then(|sums| archive_version(sums).map(|(name, version)| (sums, name, version)))
        .ok_or_else(|| {
            error(
                ErrorCode::IntegrityFailure,
                "update_bad_sums",
                "SHA256SUMS must name exactly one wefton archive for this machine.",
                "SHA256SUMS 必須列出一個且僅一個適用於這台機器的 wefton 壓縮檔。",
            )
        })?;
    let (status, en, zh) = match compare(latest, CURRENT) {
        Ordering::Less => {
            // A newer binary is already installed; a marker left by its
            // install still wants its record. Read-only `--check`
            // repairs nothing.
            if !flags.has("check") {
                repair_install_record(argv, flags.value("actor"), context)?;
            }
            (
                "installed_newer",
                "The installed version is newer than the latest release.",
                "已安裝的版本比最新發行版本更新。",
            )
        }
        Ordering::Equal => {
            // Already the newest version; a marker left by its install
            // still wants its record. Read-only `--check` repairs
            // nothing.
            if !flags.has("check") {
                repair_install_record(argv, flags.value("actor"), context)?;
            }
            (
                "already_newest",
                "Already the newest version.",
                "目前已是最新版本。",
            )
        }
        Ordering::Greater if flags.has("check") => {
            ("available", "An update is available.", "有可用的更新。")
        }
        Ordering::Greater => {
            // Installing is a person's act; the version compare
            // above stays open to every caller.
            let person = require_install_person(argv, flags.value("actor"), context)?;
            // An older marker's record lands first, so this install
            // never buries it.
            repair_install_record(argv, flags.value("actor"), context)?;
            write_install_marker(&context.data_dir, CURRENT, latest)?;
            if let Err(error) = install(
                &person,
                stage.path(),
                &prefix,
                &fetched_sums.staged_path,
                sums,
                name,
            ) {
                // The install never completed: no record is owed.
                clear_install_marker(&context.data_dir, CURRENT, latest);
                return Err(error);
            }
            // The install completed; the marker stays until its record
            // lands, so a failed append is repaired by a later run.
            audit_installed(context, &person, CURRENT, latest, false)?;
            clear_install_marker(&context.data_dir, CURRENT, latest);
            (
                "updated",
                "Updated wefton. Restart a running runner (`wefton runner stop --project <id>`, then `wefton runner start --project <id>`): until then it cannot start new turns.",
                "已更新 wefton。請重新啟動執行中的 runner（先 `wefton runner stop --project <id>`，再 `wefton runner start --project <id>`）；在此之前它無法開始新的回合。",
            )
        }
    };
    stage.close().map_err(io_failure)?;
    if flags.has_json() {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "status": status, "currentVersion": CURRENT, "latestVersion": latest,
                "message": en, "messageZhTw": zh,
            })
        )
        .map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "{}",
            pick(
                &format!("Installed version {CURRENT}. Latest release {latest}. {en}"),
                &format!("原本安裝的版本為 {CURRENT}。最新發行版本為 {latest}。{zh}"),
            )
        )
        .map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

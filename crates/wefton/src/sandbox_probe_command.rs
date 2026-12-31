//! `wefton sandbox probe --mode process-container`: proves or refuses the optional
//! process-container sandbox mode on this Windows build.
//!
//! On a usage error, below the OS floor (or when the build cannot be read), or when this
//! wefton build has no full source commit or executable hash, it refuses with one bilingual
//! line (one JSON object with `--json`), starts nothing and writes nothing. Above the floor it
//! takes the probe lock, replaces any earlier record with an in-progress marker, runs the full
//! canary through real process-container launches and writes the finished record over the
//! marker, bound to this OS build (build plus update number) and this wefton build; `status`
//! and `doctor` read that record. Every refusal goes through one formatter. It never selects
//! the mode: the base mode stays the restricted token.

use std::path::{Path, PathBuf};

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[cfg(windows)]
use wefton_isolation_backends::mxc_mode::CheckLine;
use wefton_isolation_backends::mxc_mode::{
    self, Availability, MODE_PROCESS_CONTAINER, MODE_RESTRICTED_TOKEN, OsBuild, ProbeRecord,
    REASON_BELOW_FLOOR, REASON_BUILD_IDENTITY, REASON_OS_UNREADABLE, WeftonBuild,
};

const USAGE_EN: &str = "use: wefton sandbox probe --mode process-container [--json]";
const USAGE_ZH: &str = "請使用：wefton sandbox probe --mode process-container [--json]";
/// Folder under the data directory that holds one scratch folder per probe run.
#[cfg(windows)]
pub(crate) const SCRATCH_DIR: &str = "sandbox-probe";
/// Same override as the Linux setup canary: the outside service the outbound checks reach.
#[cfg(windows)]
const CONNECT_ENV: &str = "WEFTON_CANARY_CONNECT";
#[cfg(windows)]
const DEFAULT_CONNECT: &str = "api.openai.com:443";
#[cfg(windows)]
const SCRATCH_STALE: std::time::Duration = std::time::Duration::from_secs(3600);

fn usage(detail: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{detail}; {USAGE_EN} / {USAGE_ZH}"),
        details: [
            ("reason".into(), JsonValue::String("usage_error".into())),
            ("message_zh_tw".into(), JsonValue::String(USAGE_ZH.into())),
        ]
        .into(),
    }
}

struct Request {
    json: bool,
}

fn parse(argv: &[String], context: &GlobalContext) -> Result<Request, WeftonError> {
    let mut json = context.json_output;
    let mut mode: Option<String> = None;
    let mut items = argv.iter().skip(2);
    while let Some(arg) = items.next() {
        let Some(name) = arg.strip_prefix("--") else {
            return Err(usage("unexpected argument"));
        };
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (name, None),
        };
        match name {
            "json" if inline.is_none() => json = true,
            "data-dir" => {
                if inline.is_none() {
                    items.next();
                }
            }
            "mode" => {
                if mode.is_some() {
                    return Err(usage("a flag was given twice"));
                }
                let value = inline.or_else(|| items.next().cloned()).unwrap_or_default();
                if value.is_empty() || value.starts_with("--") {
                    return Err(usage("a flag needs a value"));
                }
                mode = Some(value);
            }
            _ => return Err(usage("unknown flag")),
        }
    }
    match mode.as_deref() {
        Some(MODE_PROCESS_CONTAINER) => Ok(Request { json }),
        Some(_) => Err(usage("only the process-container mode can be probed")),
        None => Err(usage("--mode is required")),
    }
}

/// The full source commit of this build: the checkout's commit, or the commit of a valid
/// source-archive build-info line; `None` when neither gives a full commit.
pub(crate) fn full_commit() -> Option<String> {
    let from_archive = || {
        let text = option_env!("WEFTON_BUILD_ARCHIVE")?;
        wefton_cli::cli_version_status::parse_build_info(text)?;
        text.split('|').next().map(str::to_owned)
    };
    let commit = option_env!("WEFTON_BUILD_REVISION")
        .map(str::to_owned)
        .or_else(from_archive)?
        .to_ascii_lowercase();
    (matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(commit)
}

/// The wefton build a probe record is bound to: version, full source commit and the sha256 of
/// the running executable. A field that is not known reads `unknown` / `unreadable`; such a
/// build is refused by the probe and never matches a record.
pub(crate) fn current_build() -> WeftonBuild {
    WeftonBuild {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        source: full_commit().unwrap_or_else(|| "unknown".to_owned()),
        exe_sha256: std::env::current_exe()
            .ok()
            .and_then(|exe| sha256_file(&exe))
            .unwrap_or_else(|| "unreadable".to_owned()),
    }
}

fn sha256_file(path: &Path) -> Option<String> {
    use sha2::Digest as _;
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

#[cfg(windows)]
fn read_os_build() -> Option<OsBuild> {
    wefton_isolation_backends::mxc_mode_win::read_os_build()
}

#[cfg(not(windows))]
fn read_os_build() -> Option<OsBuild> {
    None
}

/// Availability of the process-container mode for this data directory.
pub(crate) fn availability(data_dir: &Path) -> Availability {
    mxc_mode::availability(
        read_os_build(),
        mxc_mode::read_record(data_dir),
        current_build,
    )
}

/// The `sandbox` object of `status --json` and `doctor` on Windows.
pub(crate) fn sandbox_status(data_dir: &Path) -> serde_json::Value {
    mxc_mode::sandbox_status_json(&availability(data_dir))
}

fn refusal(reason: &str, en: &str, zh: &str, os: Option<OsBuild>) -> WeftonError {
    let mut details: std::collections::BTreeMap<String, JsonValue> = [
        ("reason".to_owned(), JsonValue::String(reason.to_owned())),
        ("message_zh_tw".to_owned(), JsonValue::String(zh.to_owned())),
    ]
    .into();
    if let Some(os) = os {
        details.insert("os_build".into(), JsonValue::String(os.to_string()));
        if let Some(floor) = mxc_mode::floor_verdict(os).floor() {
            details.insert("os_floor".into(), JsonValue::String(floor.to_string()));
        }
    }
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("{en} / {zh}"),
        details: details.into_iter().collect(),
    }
}

fn write(out: &mut dyn std::io::Write, text: &str) -> Result<(), WeftonError> {
    writeln!(out, "{text}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: [("reason".into(), JsonValue::String("io_error".into()))].into(),
    })
}

fn detail<'a>(error: &'a WeftonError, key: &str) -> Option<&'a str> {
    match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

/// Every refusal of the command goes through here: with `--json` one JSON object on stdout,
/// otherwise the error itself (printed as one line). `recordState` says what happened to the
/// earlier record: `unchanged` (nothing written), `cleared`, or `incomplete` (the in-progress
/// marker stays, so status reports a probe that did not finish).
fn refuse(
    error: WeftonError,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if !json {
        return Err(error);
    }
    let text = |key: &str| detail(&error, key).map(str::to_owned);
    let en = error
        .message
        .split(" / ")
        .next()
        .unwrap_or(&error.message)
        .to_owned();
    let value = serde_json::json!({
        "ok": false,
        "reason": text("reason"),
        "message": en,
        "message_zh_tw": text("message_zh_tw"),
        "os": text("os_build"),
        "floor": text("os_floor"),
        "mode": MODE_RESTRICTED_TOKEN,
        "recordWritten": false,
        "recordState": text("record_state").unwrap_or_else(|| "unchanged".to_owned()),
    });
    write(out, &value.to_string())?;
    Ok(if error.code == ErrorCode::InvalidInput {
        ExitCode::UsageError
    } else {
        ExitCode::RuntimeFailure
    })
}

/// The OS build when the probe may run; otherwise the refusal that applies before anything
/// runs (build unreadable, or below the floor).
pub(crate) fn checked_os(os: Option<OsBuild>) -> Result<OsBuild, WeftonError> {
    let Some(os) = os else {
        let (en, zh) = mxc_mode::os_unreadable_text();
        return Err(refusal(REASON_OS_UNREADABLE, &en, &zh, None));
    };
    let verdict = mxc_mode::floor_verdict(os);
    if verdict.is_at_or_above() {
        return Ok(os);
    }
    let (en, zh) = mxc_mode::below_floor_text(os, verdict);
    Err(refusal(REASON_BELOW_FLOOR, &en, &zh, Some(os)))
}

fn data_dir_refusal(data_dir: &Path) -> Option<WeftonError> {
    let usable = std::fs::symlink_metadata(data_dir).is_ok_and(|meta| meta.is_dir());
    (!usable).then(|| WeftonError {
        code: ErrorCode::NotFound,
        message: "the data directory does not exist; run `wefton setup` first / 資料目錄不存在；請先執行 `wefton setup`".into(),
        details: [
            ("reason".into(), JsonValue::String("data_dir_missing".into())),
            (
                "message_zh_tw".into(),
                JsonValue::String("資料目錄不存在；請先執行 `wefton setup`".into()),
            ),
        ]
        .into(),
    })
}

/// `wefton sandbox probe`.
pub fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let json = context.json_output || argv.iter().skip(2).any(|arg| arg == "--json");
    match probe(argv, context, out) {
        Ok(code) => Ok(code),
        Err(error) => refuse(error, json, out),
    }
}

fn probe(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    // Nothing is written before the probe starts: usage, OS, data directory and build
    // identity are all checked first.
    let request = parse(argv, context)?;
    let os = checked_os(read_os_build())?;
    if let Some(error) = data_dir_refusal(&context.data_dir) {
        return Err(error);
    }
    let build = current_build();
    if !build.is_known() {
        let (en, zh) = mxc_mode::build_identity_text();
        return Err(refusal(REASON_BUILD_IDENTITY, &en, &zh, Some(os)));
    }
    let (record, path) =
        probe_and_record(&context.data_dir, os, build).map_err(|error| with_os(error, os))?;
    report(&record, &path, request.json, out)?;
    Ok(if record.passed() {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

/// Adds this computer's OS build and floor to a refusal that does not name them yet.
fn with_os(mut error: WeftonError, os: OsBuild) -> WeftonError {
    error
        .details
        .entry("os_build".into())
        .or_insert_with(|| JsonValue::String(os.to_string()));
    if let Some(floor) = mxc_mode::floor_verdict(os).floor() {
        error
            .details
            .entry("os_floor".into())
            .or_insert_with(|| JsonValue::String(floor.to_string()));
    }
    error
}

#[cfg(windows)]
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// An error after the probe started: the in-progress marker stays.
#[cfg(windows)]
fn started_error(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{en} / {zh}"),
        details: [
            ("reason".into(), JsonValue::String(reason.into())),
            ("message_zh_tw".into(), JsonValue::String(zh.into())),
            (
                "record_state".into(),
                JsonValue::String("incomplete".into()),
            ),
        ]
        .into(),
    }
}

/// Marks the probe as started (replacing any earlier record), runs every check and writes the
/// finished record over the marker.
#[cfg(windows)]
fn probe_and_record(
    data_dir: &Path,
    os: OsBuild,
    build: WeftonBuild,
) -> Result<(ProbeRecord, PathBuf), WeftonError> {
    use wefton_isolation_backends::mxc_mode_win::begin_probe;
    let session = begin_probe(data_dir, &mxc_mode::in_progress_json(os, &build, now_ms()))?;
    let checks = run_checks(data_dir, os)?;
    let record = ProbeRecord {
        os,
        wefton: build,
        probed_at_ms: now_ms(),
        checks,
    };
    let path = session.finish(&record)?;
    Ok((record, path))
}

#[cfg(not(windows))]
fn probe_and_record(
    _: &Path,
    _: OsBuild,
    _: WeftonBuild,
) -> Result<(ProbeRecord, PathBuf), WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "the process-container mode exists on Windows only / process-container 模式只在 Windows 上提供".into(),
        details: [
            ("reason".into(), JsonValue::String("windows_only".into())),
            (
                "message_zh_tw".into(),
                JsonValue::String("process-container 模式只在 Windows 上提供".into()),
            ),
        ]
        .into(),
    })
}

/// Removes scratch folders older than an hour (left by a probe that was stopped).
#[cfg(windows)]
fn sweep_scratch(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let stale = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > SCRATCH_STALE);
        let plain = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if name.to_string_lossy().starts_with("run-") && stale && plain {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(windows)]
fn scratch_for(data_dir: &Path) -> Result<PathBuf, WeftonError> {
    // Through the pin: a gone or replaced data folder fails instead of
    // being rebuilt for the probe.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    let root = data_dir.join(SCRATCH_DIR);
    if std::fs::symlink_metadata(&root).is_ok_and(|meta| !meta.is_dir() || meta.is_symlink()) {
        return Err(started_error(
            "space_folder_not_plain",
            &format!(
                "{} is not a plain folder, so the probe could not run its checks",
                root.display()
            ),
            &format!("{} 不是一般資料夾，因此測試無法執行檢查", root.display()),
        ));
    }
    sweep_scratch(&root);
    let scratch = root.join(format!("run-{}-{}", std::process::id(), now_ms()));
    if let Err(error) = pin.create_below(&scratch) {
        use wefton_storage::st_must_exist::{is_data_dir_gone, is_data_dir_unreachable};
        if is_data_dir_gone(&error) || is_data_dir_unreachable(&error) {
            return Err(error);
        }
        return Err(started_error(
            "probe_folder_failed",
            "the probe folder could not be created, so the probe could not run its checks",
            "無法建立測試資料夾，因此測試無法執行檢查",
        ));
    }
    Ok(scratch)
}

#[cfg(windows)]
fn run_checks(data_dir: &Path, os: OsBuild) -> Result<Vec<CheckLine>, WeftonError> {
    use wefton_isolation_backends::mxc_mode_judge::assemble;
    use wefton_isolation_backends::mxc_mode_win::{CanaryInputs, find_git, run_canary};
    let exe = std::env::current_exe().map_err(|error| {
        started_error(
            "exe_unreadable",
            &format!("the wefton executable path is unknown ({:?})", error.kind()),
            "無法取得 wefton 執行檔路徑",
        )
    })?;
    let scratch = scratch_for(data_dir)?;
    let outbound = std::env::var(CONNECT_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_CONNECT.to_owned());
    let mut lines = vec![floor_line(os)];
    lines.extend(run_canary(&CanaryInputs {
        scratch: &scratch,
        exe: &exe,
        outbound: &outbound,
        git: find_git(std::env::var_os("PATH")),
        control: &data_dir.join(mxc_mode::CONTROL_DIR),
    }));
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(assemble(lines))
}

#[cfg(windows)]
fn floor_line(os: OsBuild) -> CheckLine {
    let verdict = mxc_mode::floor_verdict(os);
    let floor = verdict
        .floor()
        .map_or_else(|| "no known floor".to_owned(), |f| format!("floor {f}"));
    CheckLine::new(
        "os_floor",
        if verdict.is_at_or_above() {
            format!("ok: {os} ({floor})")
        } else {
            format!("below: {os} ({floor})")
        },
    )
}

fn report(
    record: &ProbeRecord,
    path: &Path,
    json: bool,
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    let floor = mxc_mode::floor_verdict(record.os).floor();
    if json {
        let value = serde_json::json!({
            "ok": record.passed(),
            "mode": MODE_RESTRICTED_TOKEN,
            "os": record.os.to_string(),
            "floor": floor.map(|f| f.to_string()),
            "recordWritten": true,
            "recordState": "written",
            "recordPath": path.display().to_string(),
            "record": record.to_json(),
        });
        return write(out, &value.to_string());
    }
    write(
        out,
        &format!(
            "sandbox probe / 沙盒測試: process-container on Windows {} (floor {}) with wefton {}",
            record.os,
            floor.map_or_else(|| "unknown".to_owned(), |f| f.to_string()),
            record.wefton.label()
        ),
    )?;
    for check in &record.checks {
        write(
            out,
            &format!(
                "{:<4} {} | expected {} | observed {}",
                if check.ok { "ok" } else { "FAIL" },
                check.id,
                check.expected,
                check.observed
            ),
        )?;
    }
    let verdict = if record.passed() {
        "passed: the process-container mode can be selected on this build / 通過：此組建可以選用 process-container 模式"
    } else {
        "failed: the process-container mode is not available on this build; the restricted-token mode stays in use / 未通過：此組建無法使用 process-container 模式，維持受限權杖模式"
    };
    write(out, &format!("result / 結果: {verdict}"))?;
    write(out, &format!("record / 紀錄: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(data_dir: &Path, json: bool) -> GlobalContext {
        GlobalContext {
            data_dir: data_dir.to_path_buf(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: json,
            platform: std::env::consts::OS.into(),
        }
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn parse_requires_the_process_container_mode() {
        let ctx = context(Path::new("/nowhere"), false);
        let reason = |words: &[&str]| match parse(&argv(words), &ctx) {
            Ok(_) => "ok".to_owned(),
            Err(error) => format!("{:?} {}", error.details.get("reason"), error.message),
        };
        assert_eq!(
            reason(&["sandbox", "probe", "--mode", "process-container"]),
            "ok"
        );
        assert_eq!(
            reason(&["sandbox", "probe", "--mode=process-container"]),
            "ok"
        );
        assert!(reason(&["sandbox", "probe"]).contains("--mode is required"));
        assert!(reason(&["sandbox", "probe", "--mode", "restricted-token"]).contains("only"));
        assert!(reason(&["sandbox", "probe", "--mode"]).contains("needs a value"));
        assert!(reason(&["sandbox", "probe", "--bogus"]).contains("unknown flag"));
        assert!(reason(&["sandbox", "probe", "extra"]).contains("unexpected"));
    }

    #[test]
    fn below_floor_refusal_is_one_line_with_the_same_reason_in_text_and_json() {
        let pc = OsBuild::new(26200, 8246);
        let error = checked_os(Some(pc)).expect_err("below the floor");
        assert!(!error.message.contains('\n'));
        assert!(error.message.contains("26200.9278") && error.message.contains("26200.8246"));
        let (en, zh) = error
            .message
            .split_once(" / ")
            .expect("English then Chinese");
        assert!(en.is_ascii(), "{en}");
        assert!(zh.contains("受限權杖"), "{zh}");
        let mut out = Vec::new();
        let exit = refuse(error.clone(), true, &mut out).unwrap();
        assert_eq!(exit, ExitCode::RuntimeFailure);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["reason"], REASON_BELOW_FLOOR);
        assert_eq!(value["floor"], "26200.9278");
        assert_eq!(value["recordWritten"], false);
        assert_eq!(value["recordState"], "unchanged");
        let text_error = refuse(error, false, &mut Vec::new()).unwrap_err();
        assert_eq!(
            text_error.details.get("reason"),
            Some(&JsonValue::String(REASON_BELOW_FLOOR.into()))
        );
        assert_eq!(
            checked_os(Some(OsBuild::new(26300, 10251))).ok(),
            Some(OsBuild::new(26300, 10251))
        );
        assert_eq!(
            checked_os(None)
                .err()
                .and_then(|e| e.details.get("reason").cloned()),
            Some(JsonValue::String(REASON_OS_UNREADABLE.into()))
        );
    }

    /// A usage error with `--json` comes out of the same formatter (one JSON object, the
    /// usage exit code) and writes nothing; in text mode it is the one-line error.
    #[test]
    fn usage_errors_use_the_common_formatter_and_write_nothing() {
        let data = std::env::temp_dir().join(format!("wefton-probe-usage-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        let mut out = Vec::new();
        let exit = run(
            &argv(&["sandbox", "probe", "--json", "--bogus"]),
            &context(&data, false),
            &mut out,
        )
        .unwrap();
        assert_eq!(exit, ExitCode::UsageError);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["reason"], "usage_error");
        assert_eq!(value["recordState"], "unchanged");
        assert!(value["message_zh_tw"].as_str().is_some());
        let error = run(
            &argv(&["sandbox", "probe", "--bogus"]),
            &context(&data, false),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(!error.message.contains('\n'));
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn later_refusals_name_the_os_build_and_floor() {
        let error = WeftonError {
            code: ErrorCode::Conflict,
            message: "busy / 忙碌".into(),
            details: [("reason".into(), JsonValue::String("mode_probe_busy".into()))].into(),
        };
        let mut out = Vec::new();
        refuse(with_os(error, OsBuild::new(26300, 10251)), true, &mut out).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(value["os"], "26300.10251");
        assert_eq!(value["floor"], "26300.9550");
        assert_eq!(value["reason"], "mode_probe_busy");
    }

    /// This build is bound by its full commit, never a 12-digit prefix or a label.
    #[test]
    fn current_build_is_bound_by_the_full_commit_and_the_executable_hash() {
        let build = current_build();
        assert_eq!(build.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(build.exe_sha256.len(), 64, "{}", build.exe_sha256);
        if let Some(commit) = full_commit() {
            assert!(matches!(commit.len(), 40 | 64), "{commit}");
            assert_eq!(build.source, commit);
            assert!(build.is_known());
        } else {
            assert!(!build.is_known());
        }
    }

    #[cfg(windows)]
    #[test]
    fn scratch_sweep_removes_only_old_run_folders() {
        let root = std::env::temp_dir().join(format!("wefton-probe-sweep-{}", std::process::id()));
        let fresh = root.join("run-1-1");
        let other = root.join("keep-me");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        sweep_scratch(&root);
        assert!(fresh.is_dir() && other.is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }
}

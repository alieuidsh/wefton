use std::borrow::Cow;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_artifacts::native_release::acquire::fetch::{
    FetchError, FetchOutcome, FetchReason, FetchRequest, table_fetch_target,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_setup::front::n01_front::{
    SetupCommitWriter, SetupSandboxOwner, boundary_setup_writer, validate_setup_target,
};
use wefton_setup::front::{
    PackageContext, SetupFronts, route_machine_front, route_setup_front, setup_exit_status,
};
use wefton_setup::n01_setup_args::parse_setup_args;
use wefton_setup_rules::engine::{SetupEngineResult, SetupEvaluationInput, setup_defaults};
use wefton_setup_rules::front_args::{
    SetupFront, SetupFrontArgs, SetupOperation, validate_front_args, validate_operation_args,
};
use wefton_state_ports::filesystem::FilesystemBoundary;
use wefton_state_ports::store::StatePorts;

const PROBE_COLLECTION: &str = "runtime-probes";

pub type LoginVerifier<'a> =
    dyn Fn(&str, &Path, &str, SystemTime, SystemTime) -> Result<SystemTime, WeftonError> + 'a;

pub type BoundaryFactory =
    dyn Fn(&Path) -> Result<Arc<dyn FilesystemBoundary>, WeftonError> + Send + Sync;

/// What setup may fetch with on a first use: the reviewed table and the
/// transfer port. None (tests, offline fronts) disables first-use fetching.
pub struct SetupFetchCap {
    pub http: Arc<dyn wefton_execution_ports::http::HttpPort>,
    pub table_text: String,
}

pub struct SetupHandlerPorts<'a> {
    pub state: &'a dyn StatePorts,
    pub clock: &'a dyn ClockPort,
    pub verify_login: &'a LoginVerifier<'a>,
    pub fronts: SetupFronts,
    pub package: PackageContext,
    pub boundary: Arc<BoundaryFactory>,
    pub sandbox: Option<Arc<dyn SetupSandboxOwner>>,
    pub host_probe: Option<super::host_probe::HostProbePorts>,
    /// Optional home directory override for login auto-discovery (Linux only).
    /// When None, uses std::env::var_os("HOME"). Used by tests to inject a fixture home.
    pub home_dir: Option<&'a Path>,
    /// Fetch capability for first-use copies. None disables fetching.
    pub fetch: Option<SetupFetchCap>,
}

fn invalid(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn invalid_with_reason(message: &str, reason: &str) -> WeftonError {
    let mut error = invalid(message);
    error
        .details
        .insert("reason".to_string(), JsonValue::String(reason.to_string()));
    error
}

/// Login flags are all-or-nothing: giving some but not all of
/// `--login-volume`, `--login-file` and `--login-not-before` is a user error
/// that names the missing flags, never a silent unsigned-in.
pub fn login_flags_error(flags: &LoginFlags) -> Option<WeftonError> {
    let mut missing = Vec::new();
    if flags.volume.is_none() {
        missing.push("--login-volume");
    }
    if flags.file.is_none() {
        missing.push("--login-file");
    }
    if flags.not_before.is_none() {
        missing.push("--login-not-before");
    }
    if missing.is_empty() || missing.len() == 3 {
        return None;
    }
    let missing = missing.join(", ");
    Some(invalid_with_reason(
        &format!(
            "login flags incomplete: missing {missing}; give all of --login-volume, --login-file and --login-not-before together, or none of them to use automatic login discovery on Linux / 登入旗標不完整：缺少 {missing}；請同時給 --login-volume、--login-file、--login-not-before，或都不給以在 Linux 上使用自動尋找登入"
        ),
        "login_flags_incomplete",
    ))
}

#[cfg(target_os = "linux")]
#[path = "login_candidates.rs"]
mod login_candidates;
#[cfg(target_os = "linux")]
pub(super) use login_candidates::auto_login_candidates;
#[cfg(all(target_os = "linux", test))]
pub(crate) use login_candidates::auto_login_candidates_in;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LoginFlags {
    pub volume: Option<PathBuf>,
    pub file: Option<String>,
    pub not_before: Option<u64>,
    pub actor: Option<String>,
}

pub fn split_login_flags(argv: &[String]) -> Result<(LoginFlags, Vec<String>), WeftonError> {
    let mut flags = LoginFlags::default();
    let mut rest = Vec::new();
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (word.as_str(), None),
        };
        use wefton_feature_ports::commands::flags::{SETUP, find};
        if !flag.strip_prefix("--").is_some_and(|name| {
            find(SETUP, name).is_some()
                && matches!(
                    name,
                    "login-volume" | "login-file" | "login-not-before" | "actor"
                )
        }) {
            rest.push(word.clone());
            continue;
        }
        let value = match inline {
            Some(value) => value,
            None => words
                .next()
                .map(String::as_str)
                .ok_or_else(|| invalid(&format!("{flag} needs a value")))?,
        };
        if value.is_empty() {
            return Err(invalid(&format!("{flag} needs a value")));
        }
        match flag {
            "--login-volume" => {
                if flags.volume.replace(PathBuf::from(value)).is_some() {
                    return Err(invalid("--login-volume takes one value"));
                }
            }
            "--login-file" => {
                if flags.file.replace(value.to_string()).is_some() {
                    return Err(invalid("--login-file takes one value"));
                }
            }
            "--actor" => {
                if flags.actor.replace(value.to_string()).is_some() {
                    return Err(invalid("--actor takes one value"));
                }
            }
            _ => {
                if flags.not_before.is_some() {
                    return Err(invalid("--login-not-before takes one value"));
                }
                flags.not_before = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| invalid("--login-not-before needs whole unix seconds"))?,
                );
            }
        }
    }
    Ok((flags, rest))
}

/// Community runtimes are not list-probed: setup verifies them through
/// the plugin registry (offered) and the login flags (signed in). Take
/// their --runtime flag out of the host-probe argv, where the list
/// would refuse them as not offered in this release; the peeked value
/// still selects them for sign-in. Vendor flags pass through untouched.
#[cfg(test)]
fn strip_community_filter(argv: &[String]) -> Vec<String> {
    match super::host_probe::split_runtime_filter(argv) {
        Ok((Some(selected), rest)) if selected.starts_with("unverified.") => rest,
        _ => argv.to_vec(),
    }
}

fn is_operation_request(argv: &[String]) -> bool {
    argv.iter()
        .any(|word| word == "--operation" || word.starts_with("--operation="))
}

fn parse_operation_name(name: &str) -> Result<SetupOperation, WeftonError> {
    match name {
        "actions" => Ok(SetupOperation::Actions),
        "describe" => Ok(SetupOperation::Describe),
        "action" => Ok(SetupOperation::Action),
        "agents-select" => Ok(SetupOperation::AgentsSelect),
        "image-prewarm" => Ok(SetupOperation::ImagePrewarm),
        "image-prewarm-progress" => Ok(SetupOperation::ImagePrewarmProgress),
        "skills" => Ok(SetupOperation::Skills),
        "skills-copy" => Ok(SetupOperation::SkillsCopy),
        "login-options" => Ok(SetupOperation::LoginOptions),
        "login-terminal" => Ok(SetupOperation::LoginTerminal),
        "login-prepare" => Ok(SetupOperation::LoginPrepare),
        "login-start" => Ok(SetupOperation::LoginStart),
        "login-status" => Ok(SetupOperation::LoginStatus),
        "login-answer" => Ok(SetupOperation::LoginAnswer),
        "login-cancel" => Ok(SetupOperation::LoginCancel),
        "logins-recheck" => Ok(SetupOperation::LoginsRecheck),
        "discover" => Ok(SetupOperation::Discover),
        "prepare-settings" => Ok(SetupOperation::PrepareSettings),
        "prepare-progress" => Ok(SetupOperation::PrepareProgress),
        "action-progress" => Ok(SetupOperation::ActionProgress),
        "resume-claim" => Ok(SetupOperation::ResumeClaim),
        "restart" => Ok(SetupOperation::Restart),
        "api-options" => Ok(SetupOperation::ApiOptions),
        "api-test" => Ok(SetupOperation::ApiTest),
        _ => Err(invalid("unknown setup operation / 未知的設定操作")),
    }
}

fn operation_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    rest: &mut std::slice::Iter<'a, String>,
) -> Result<&'a str, WeftonError> {
    match inline {
        Some(value) => Some(value),
        None => rest
            .next()
            .map(String::as_str)
            .filter(|value| !value.starts_with("--")),
    }
    .filter(|value| !value.is_empty())
    .ok_or_else(|| invalid(&format!("{flag} needs a value / {flag} 需要一個值")))
}

/// The built-in defaults, with the search answer this data folder has stored.
fn defaults_here(data_dir: &Path) -> wefton_setup_rules::engine::SetupAnswers {
    use wefton_setup_rules::engine::OnOffChoice;
    let mut defaults = setup_defaults(data_dir, None);
    if let Some(on) = wefton_library::parts::meaning(data_dir) {
        defaults.search_by_meaning = Some(if on {
            OnOffChoice::On
        } else {
            OnOffChoice::Off
        });
    }
    defaults
}

fn parse_operation_args(argv: &[String]) -> Result<(SetupFrontArgs, Vec<String>), WeftonError> {
    let mut args = SetupFrontArgs {
        front: SetupFront::Operation,
        operation: None,
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: None,
        overwrite: false,
        confirmed: false,
    };
    let mut positionals = Vec::new();
    let mut rest = argv.iter();
    while let Some(word) = rest.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (word.as_str(), None),
        };
        match flag {
            "--operation" => {
                args.operation = Some(parse_operation_name(operation_value(
                    flag, inline, &mut rest,
                )?)?);
            }
            "--lang" => args.lang = Some(operation_value(flag, inline, &mut rest)?.to_string()),
            "--json" if inline.is_some() => {
                return Err(invalid("--json takes no value / --json 不接受值"));
            }
            "--json" => args.json = true,
            "--runtime" => {
                args.runtime = Some(operation_value(flag, inline, &mut rest)?.to_string());
            }
            "--variant" => {
                if !matches!(
                    operation_value(flag, inline, &mut rest)?,
                    "plain" | "browser" | "desktop"
                ) {
                    return Err(invalid(
                        "--variant needs plain, browser or desktop / --variant 需要 plain、browser 或 desktop",
                    ));
                }
            }
            "--provider" => {
                return Err(invalid(
                    "unknown setup flag: --provider / 未知的設定旗標：--provider",
                ));
            }
            "--name" => args.name = Some(operation_value(flag, inline, &mut rest)?.to_string()),
            "--id" => args.id = Some(operation_value(flag, inline, &mut rest)?.to_string()),
            "--target" => {
                args.target = Some(operation_value(flag, inline, &mut rest)?.to_string());
            }
            "--overwrite" if inline.is_some() => {
                return Err(invalid("--overwrite takes no value / --overwrite 不接受值"));
            }
            "--overwrite" => args.overwrite = true,
            "--confirmed" | "--confirm" if inline.is_some() => {
                return Err(invalid(&format!("{flag} takes no value / {flag} 不接受值")));
            }
            // `--confirm` is the text front's spelling; accept it here too
            // so the two fronts stop disagreeing (T10).
            "--confirmed" | "--confirm" => args.confirmed = true,
            _ if !word.starts_with('-') => positionals.push(word.clone()),
            _ => {
                return Err(invalid("unknown setup flag / 未知的設定旗標"));
            }
        }
    }
    validate_front_args(&args, &positionals)?;
    validate_operation_args(&args)?;
    Ok((args, positionals))
}

fn text<'a>(row: &'a wefton_state_ports::store::StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn nanos(row: &wefton_state_ports::store::StoredRecord, key: &str) -> Option<u128> {
    text(row, key)?.parse::<u128>().ok()
}

/// Check and read a bounded receipt through the same open file.
fn read_receipt_bounded(path: &Path, fetched_root: &Path, limit: u64) -> Option<String> {
    if !path.starts_with(fetched_root) {
        return None;
    }
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(path, limit).ok()?;
    String::from_utf8(bytes).ok()
}

const MAX_FETCHED_IDS: usize = 64;
const MAX_FETCHED_VERSIONS: usize = 64;

fn split_fetched_dir(name: &str) -> Option<(&str, &str, &str)> {
    let name = match name.split_once('~') {
        Some((base, suffix))
            if suffix.len() == 12
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            base
        }
        Some(_) => return None,
        None => name,
    };
    let mut parts = name.rsplitn(3, '-');
    let arch = parts.next()?;
    let os = parts.next()?;
    let version = parts.next()?;
    if version.is_empty() || os.is_empty() || arch.is_empty() {
        return None;
    }
    Some((version, os, arch))
}

fn fetched_id_dirs(fetched: &Path) -> Vec<String> {
    match fetched.symlink_metadata() {
        Ok(meta) if !super::runtime_isolated::is_link_or_reparse(&meta) && meta.is_dir() => {}
        _ => return Vec::new(),
    }
    let entries = match std::fs::read_dir(fetched) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut ids = Vec::new();
    for entry in entries.take(MAX_FETCHED_IDS) {
        let Ok(entry) = entry else {
            continue;
        };
        let id_path = fetched.join(entry.file_name());
        let Ok(meta) = id_path.symlink_metadata() else {
            continue;
        };
        if super::runtime_isolated::is_link_or_reparse(&meta) || !meta.is_dir() {
            continue;
        }
        ids.push(entry.file_name().to_string_lossy().into_owned());
    }
    ids.sort();
    ids
}

pub(crate) fn fetched_version_dirs(fetched: &Path, id: &str) -> Vec<(String, PathBuf)> {
    if !wefton_artifacts::native_release::acquire::fetch::valid_runtime_id(id)
        || super::host_pin::path_has_reparse(&fetched.join(id))
    {
        return Vec::new();
    }
    let versions = match std::fs::read_dir(fetched.join(id)) {
        Ok(versions) => versions,
        Err(_) => return Vec::new(),
    };
    let mut candidates = Vec::new();
    for entry in versions.take(MAX_FETCHED_VERSIONS) {
        let Ok(entry) = entry else {
            continue;
        };
        let version_path = fetched.join(id).join(entry.file_name());
        let Ok(meta) = version_path.symlink_metadata() else {
            continue;
        };
        if super::runtime_isolated::is_link_or_reparse(&meta) || !meta.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((version, os, arch)) = split_fetched_dir(&name) else {
            continue;
        };
        if os != std::env::consts::OS || arch != std::env::consts::ARCH {
            continue;
        }
        candidates.push((version.to_owned(), version_path));
    }
    candidates
}

fn fetched_executable(dir: &Path, executable: &str) -> Option<PathBuf> {
    if executable.contains(['\\', ':'])
        || executable
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    let mut path = dir.to_path_buf();
    let mut parts = executable.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = path.symlink_metadata().ok()?;
        if super::runtime_isolated::is_link_or_reparse(&meta) {
            return None;
        }
        if parts.peek().is_none() {
            if !meta.is_file() {
                return None;
            }
        } else if !meta.is_dir() {
            return None;
        }
    }
    Some(path)
}

/// Only receipts in the selected runtime's own tree can identify a download.
pub(crate) struct FetchedCopyReceipt {
    pub executable: Option<String>,
}

pub(crate) fn receipt_in(
    fetched: &Path,
    dir: &Path,
    id: &str,
    version: &str,
) -> Option<FetchedCopyReceipt> {
    const RECEIPT_LIMIT: u64 = 65536;
    let text = read_receipt_bounded(&dir.join("fetch-receipt.json"), fetched, RECEIPT_LIMIT)?;
    let document: serde_json::Value = serde_json::from_str(&text).ok()?;
    let field = |key: &str| {
        document
            .get(key)
            .and_then(|value| value.as_str())
            .map(str::to_owned)
    };
    if field("runtime_id").as_deref() != Some(id) || field("version").as_deref() != Some(version) {
        return None;
    }
    Some(FetchedCopyReceipt {
        executable: field("executable"),
    })
}

pub(crate) fn fetched_executable_path(dir: &Path, executable: &str) -> Option<PathBuf> {
    fetched_executable(dir, executable)
}

/// Named programs are checked as supplied. Even a refusal must not silently
/// substitute another executable or trigger a download.
pub(crate) fn first_use_fetch_wanted(
    results: &[super::host_probe::HostProbeResult],
    selected: &str,
) -> bool {
    results.iter().any(|row| {
        row.runtime == selected
            && !row.probed
            && row.reason.as_deref() == Some(super::host_probe::NOT_SUPPLIED)
    })
}

/// Resolve a receipt and its executable together. Both login and setup
/// consider only real files for this platform under the fetched tree.
pub(crate) fn newest_fetched_program(data_dir: &Path, id: &str) -> Option<(String, PathBuf)> {
    let fetched = data_dir.join("runtimes/fetched");
    fetched_version_dirs(&fetched, id)
        .into_iter()
        .filter_map(|(version, dir)| {
            let receipt = receipt_in(&fetched, &dir, id, &version)?;
            let path = fetched_executable(&dir, receipt.executable.as_deref()?)?;
            Some((version, path))
        })
        .max_by(|a, b| wefton_contracts::runtime_list::resolve::compare_for(id, &a.0, &b.0))
}

pub(crate) fn newest_present_fetched(data_dir: &Path, id: &str) -> Option<String> {
    newest_fetched_program(data_dir, id).map(|(version, _)| version)
}

/// Query only this data directory's registrations. A check for presence
/// never grants permission to run the file.
pub(crate) fn registered_program(data_dir: &Path, id: &str) -> Option<PathBuf> {
    if !data_dir.join("runtimes").is_dir() {
        return None;
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir).ok()?;
    let entries = wefton_plugins::registry::n01_registry_file::inventory(&fs).ok()?;
    let path = super::setup_fetch_ports::admitted_entries(&entries)
        .into_iter()
        .find(|row| row.id == id)?
        .path
        .as_deref()
        .map(PathBuf::from)?;
    (path.is_absolute()
        && path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        && super::runtime_launch::executable(&path))
    .then_some(path)
}

/// A first-use fetch decided but not started: the table target (what,
/// version, size bound, source) and the superseded present copy, if any.
/// No network has happened: the screen gets these words before the first
/// byte is asked for.
pub(crate) struct FirstUsePlan {
    pub(crate) version: String,
    pub(crate) url: String,
    pub(crate) max_bytes: u64,
    pub(crate) present: Option<String>,
    signed: Option<wefton_contracts::runtime_list::refresh::PlannedFetch>,
}

/// Follow the signed first-install policy used by setup fetch. The built-in
/// table is a fallback and must never supersede a signed replacement.
fn first_use_plan(
    table_text: &str,
    id: &str,
    data_dir: &Path,
    signed_list: Option<&wefton_contracts::runtime_list::document::ListDocument>,
    registered: Option<&wefton_feature_ports::plugins::ManifestEntry>,
) -> Option<FirstUsePlan> {
    use wefton_contracts::runtime_list::resolve::{Target, compare_for};
    let target = Target {
        runtime_id: id,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    };
    let signed = signed_list.and_then(|list| {
        wefton_contracts::runtime_list::refresh::plan_signed_install(
            list,
            &target,
            &super::runtime_install::has_codec,
        )
        .into_iter()
        .find_map(|(_, plan)| plan.ok()?.fetch_spec())
    });
    let table = table_fetch_target(table_text, id, target.os, target.arch).filter(|row| {
        !signed_list
            .and_then(|list| list.block(id))
            .and_then(|block| block.row(row.version(), target.os, target.arch))
            .is_some_and(|row| row.replaces.is_some())
    });
    let signed = signed.filter(|spec| {
        table
            .as_ref()
            .is_none_or(|row| !compare_for(id, &spec.version, row.version()).is_lt())
    });
    let (version, url, max_bytes) = if let Some(spec) = &signed {
        (spec.version.clone(), spec.url.clone(), spec.max_bytes)
    } else {
        let table = table?;
        (
            table.version().to_owned(),
            table.url().to_owned(),
            table.max_bytes(),
        )
    };
    let present = newest_present_fetched(data_dir, id);
    if let Some(current) = present.as_deref() {
        let order = compare_for(id, &version, current);
        // Resume a placed archive whose admission was interrupted. The
        // acquisition layer verifies the cached payload and its SRI before
        // returning evidence, with no GET or transfer notice on a hit.
        use super::runtime_staged::{StagedKind, policy_kind};
        let interrupted = registered
            .is_none_or(|entry| compare_for(id, &entry.plugin_version, current).is_lt())
            && matches!(
                policy_kind(id),
                Some(StagedKind::Archive | StagedKind::Binary)
            );
        let replaces = signed.is_some()
            && signed_list
                .and_then(|list| list.block(id))
                .is_some_and(|block| {
                    registered.is_some_and(|entry| {
                        wefton_contracts::runtime_list::refresh::replaces_installed(
                            block,
                            &target,
                            current,
                            &entry.digest,
                        )
                    })
                });
        // A matching signed executable can be admitted directly; a receipt alone cannot prove it.
        let reviewed = !replaces
            && signed
                .as_ref()
                .is_none_or(|spec| !compare_for(id, &spec.version, current).is_gt())
            && signed_list.is_some_and(|list| {
                newest_fetched_program(data_dir, id).is_some_and(|(_, path)| {
                    std::fs::File::open(path)
                        .ok()
                        .and_then(|mut file| super::startup_probe::hash_reader(&mut file).ok())
                        .is_some_and(|hash| {
                            list.block(id)
                                .and_then(|block| {
                                    block
                                        .row_by_hash(&hash, target.os, target.arch)
                                        .ok()
                                        .flatten()
                                })
                                .is_some_and(|(listed, _)| listed == current)
                        })
                })
            });
        if reviewed || order.is_lt() || (order.is_eq() && !interrupted && !replaces) {
            return None;
        }
    }
    Some(FirstUsePlan {
        version,
        url: super::setup_fetch::download_address(&url).into_owned(),
        max_bytes,
        present,
        signed,
    })
}

/// Run a decided first-use fetch: the transfer, verified, capped and
/// atomically placed, with its attempt recorded for `doctor`. The screen
/// already named the plan; the caller says when the transfer failed.
/// Pass the verified acquisition to admission in memory.
#[allow(clippy::too_many_arguments)]
fn first_use_execute(
    fetch: &SetupFetchCap,
    id: &str,
    data_dir: &Path,
    clock: &dyn ClockPort,
    plan: &FirstUsePlan,
    list: &wefton_contracts::runtime_list::document::ListDocument,
    announce: impl FnMut() -> std::io::Result<()>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<FetchOutcome, FetchError> {
    let request = FetchRequest {
        runtime_id: id,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        data_dir,
        deadline: Duration::from_millis(wefton_artifacts::native_release::phase_bound_ms(
            wefton_artifacts::native_release::AcquisitionPhase::Download,
        )),
        exclusion: super::setup_fetch::fetch_exclusion(data_dir),
    };
    let at = clock
        .now()
        .duration_since(UNIX_EPOCH)
        .map(|ago| ago.as_secs())
        .unwrap_or(0);
    let note = |version: String, address: String, outcome: &str| {
        super::setup_attempts::record_attempts(
            data_dir,
            id,
            &[super::setup_attempts::SetupAttempt {
                at,
                kind: "fetch".to_owned(),
                version,
                address,
                outcome: outcome.to_owned(),
            }],
        );
    };
    match super::setup_fetch::fetch_newest_provable(
        &fetch.table_text,
        plan.signed.as_ref(),
        &request,
        fetch.http.as_ref(),
        list,
        announce,
        consent,
    ) {
        Ok(outcome) => {
            if !outcome.already_present {
                note(outcome.version.clone(), outcome.url.clone(), "ok");
            }
            Ok(outcome)
        }
        Err(error) => {
            if super::setup_fetch::fetch_unreachable(&error) {
                note(plan.version.clone(), plan.url.clone(), "unreachable");
            }
            Err(error)
        }
    }
}

/// Flushed before transfer. Only successful admission claims a copy in use.
fn first_use_intent(selected: &str, plan: &FirstUsePlan) -> (String, String) {
    const MB: u64 = 1024 * 1024;
    let mb = plan.max_bytes.div_ceil(MB).max(1);
    let version = plan.version.as_str();
    let limit = plan.max_bytes;
    let fetching_en = format!(
        "fetching {version} (up to {mb} MB, {limit} bytes) from {}.",
        plan.url
    );
    let fetching_zh = format!(
        "正在下載 {version}（至多 {mb} MB，{limit} 位元組，來自 {url}）。",
        url = plan.url
    );
    let prior = plan
        .present
        .as_deref()
        .filter(|current| *current != version);
    let en = match prior {
        Some(present) => format!(
            "setup: the checked copy of {selected} on this machine ({present}) is older than {version}. Wefton is {fetching_en}"
        ),
        None => {
            format!("setup: no checked copy of {selected} is installed. Wefton is {fetching_en}")
        }
    };
    let zh = match prior {
        Some(present) => {
            format!("設定：本機 {selected} 的已檢查副本（{present}）比 {version} 舊。{fetching_zh}")
        }
        None => format!("設定：{selected} 沒有已安裝的已檢查副本。{fetching_zh}"),
    };
    let en =
        format!("{en} Allow about 60 to 565 MB per vendor. Your own programs are not touched.");
    let zh = format!("{zh}每家廠商約需下載 60 至 565 MB。您安裝的程式不會被更動。");
    (en, zh)
}

/// The words when the planned download breaks off: what failed and why.
/// A copy the transfer placed but admission refused says it was placed
/// but is not used; every other failure installed nothing.
fn first_use_failure(
    data: &std::path::Path,
    selected: &str,
    version: &str,
    error: &FetchError,
) -> (String, String) {
    let placed = error.reason == FetchReason::AdmissionRefused;
    let en = if placed {
        format!(
            "setup: fetching {selected} {version} failed: {} The placed copy is not used. Your installed program is not touched.",
            error.reason.message_en()
        )
    } else {
        format!(
            "setup: fetching {selected} {version} failed: {} Nothing was installed. Your installed program is not touched.",
            error.reason.message_en()
        )
    };
    let zh = if placed {
        format!(
            "設定：下載 {selected} {version} 失敗：{}已放置的副本未被使用。您安裝的程式不會被更動。",
            error.reason.message_zh_tw()
        )
    } else {
        format!(
            "設定：下載 {selected} {version} 失敗：{}未安裝任何副本。您安裝的程式不會被更動。",
            error.reason.message_zh_tw()
        )
    };
    super::setup_attempts::with_path_hint(data, selected, &en, &zh)
}

/// The words when a fetched copy is not admitted for this run: only the
/// (b) line below may claim a copy in use.
fn first_use_unadmitted(selected: &str, version: &str) -> (String, String) {
    (
        format!("setup: fetched {selected} {version}, but no fetched copy is used for this run."),
        format!("設定：已下載 {selected} {version}，但本次執行未使用任何擷取副本。"),
    )
}

/// Re-probe previously chosen downloads, newest first. A registered named
/// path remains in force even when an older download is still on disk.
#[allow(clippy::too_many_arguments)]
fn admit_fetched_trees(
    ready: &[&wefton_feature_ports::plugins::ManifestEntry],
    outcomes: &[FetchOutcome],
    results: &mut [super::host_probe::HostProbeResult],
    ports: &SetupHandlerPorts<'_>,
    admission: &super::host_probe::AdmissionPorts,
    actor: Option<&str>,
    data_dir: &Path,
    consent: Option<super::paid_models::PaidConsent>,
) -> Vec<(String, String)> {
    let mut fills = Vec::new();
    let Some(actor) = actor else {
        return fills;
    };
    let fetched = data_dir.join("runtimes").join("fetched");
    for id in fetched_id_dirs(&fetched) {
        if id == super::host_probe::RETIRED_RUNTIME_ID {
            continue;
        }
        // Without consent in hand, a fetched pi tree is never admitted.
        if !super::paid_models::runtime_allowed(&id, consent) {
            continue;
        }
        let Some(index) = results.iter().position(|result| result.runtime == id) else {
            continue;
        };
        if !first_use_fetch_wanted(results, &id) {
            continue;
        }
        let registered = ready.iter().find(|entry| entry.id == id);
        if registered
            .is_some_and(|entry| !super::runtime_install::wefton_owned(data_dir, &id, entry))
        {
            continue;
        }
        let mut candidates = fetched_version_dirs(&fetched, &id);
        let current = registered
            .and_then(|entry| entry.source_path().or(entry.path.as_deref()))
            .map(Path::new);
        let acquired = outcomes.iter().find(|copy| copy.runtime_id == id);
        let priority = |dir: &Path| {
            (
                acquired.is_some_and(|copy| copy.install_dir == dir),
                current.is_some_and(|path| path.starts_with(dir)),
            )
        };
        // Several copies can share a version after a signed replacement.
        candidates.sort_by(|left, right| {
            wefton_contracts::runtime_list::resolve::compare_for(&id, &right.0, &left.0)
                .then_with(|| priority(&right.1).cmp(&priority(&left.1)))
        });
        let mut refusal: Option<super::host_probe::HostProbeResult> = None;
        let needs_login = |row: &super::host_probe::HostProbeResult| {
            row.reason.as_deref() == Some("human_login_required")
        };
        for (version, dir) in candidates {
            let Some(executable) =
                receipt_in(&fetched, &dir, &id, &version).and_then(|r| r.executable)
            else {
                continue;
            };
            let Some(path) = fetched_executable(&dir, &executable) else {
                continue;
            };
            let Some(executable) = path.to_str() else {
                continue;
            };
            let argv = [
                "--runtime".to_owned(),
                id.clone(),
                "--runtime-binary".to_owned(),
                executable.to_owned(),
            ];
            let evidence = acquired
                .filter(|copy| copy.executable == path)
                .and_then(super::setup_fetch::fetch_evidence);
            let Ok((report, _)) = super::host_probe::run_admission_entry(
                &argv,
                admission,
                ports.state,
                ports.clock,
                Some(actor),
                evidence.as_ref(),
                consent,
            ) else {
                continue;
            };
            let Some(row) = report
                .results
                .iter()
                .find(|result| result.runtime == id)
                .cloned()
            else {
                continue;
            };
            if row.probed {
                fills.push((id.clone(), row.version.clone().unwrap_or(version)));
                results[index] = row;
                refusal = None;
                break;
            }
            if refusal.is_none() || needs_login(&row) {
                refusal = Some(row);
            }
        }
        if let Some(row) = refusal {
            results[index] = row;
        }
    }
    fills
}

fn fetched_fill_lines((id, version): &(String, String)) -> (String, String) {
    (
        format!("setup: using wefton-fetched {id} {version}."),
        format!("設定：使用 Wefton 下載的 {id} {version}。"),
    )
}

/// Reuse a recent verification for a matching registration or managed copy.
/// An explicit path's refusal remains in force.
fn surface_stored_probes(
    results: &mut [super::host_probe::HostProbeResult],
    state: &dyn StatePorts,
    project: Option<&str>,
    now: SystemTime,
    data_dir: &Path,
    explicit_binary: bool,
) {
    let Ok(now_nanos) = now.duration_since(UNIX_EPOCH).map(|ago| ago.as_nanos()) else {
        return;
    };
    // The recorded binary paths are canonical; resolve the data dir the
    // same way so verbatim prefixes and short names agree on Windows.
    // When the data dir does not resolve, nothing under it can surface.
    let fetched = match std::fs::canonicalize(data_dir) {
        Ok(dir) => dir.join("runtimes").join("fetched"),
        Err(_) => return,
    };
    let fresh = |row: &wefton_state_ports::store::StoredRecord| {
        text(row, "runtime").is_some()
            && nanos(row, "observedAtNanos").is_some_and(|observed| observed <= now_nanos)
            && nanos(row, "expiresAtNanos").is_some_and(|expires| expires > now_nanos)
    };
    let store = match project {
        Some(project) => match state.project_store(project) {
            Ok(store) => store,
            Err(_) => return,
        },
        None => state.store(),
    };
    let rows = match store.list(PROBE_COLLECTION, &fresh) {
        Ok(rows) => rows,
        Err(_) => return,
    };
    let records =
        match wefton_plugins::registry::n01_runtime_list_store::read_admissions(state.filesystem())
        {
            Ok(records) => records,
            Err(_) => return,
        };
    let Ok(entries) = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
    else {
        return;
    };
    let ready = super::setup_fetch_ports::admitted_entries(&entries);
    for result in results.iter_mut().filter(|result| {
        !result.probed
            && result.reason.as_deref() != Some(wefton_contracts::runtime_list::LIST_EXPIRED)
            && (!explicit_binary
                || result.reason.as_deref() == Some(super::host_probe::NOT_SUPPLIED))
    }) {
        let mut best: Option<&wefton_state_ports::store::StoredRecord> = None;
        for row in rows
            .iter()
            .filter(|row| text(row, "runtime") == Some(result.runtime.as_str()))
        {
            let observed = nanos(row, "observedAtNanos").unwrap_or(0);
            let best_observed = best
                .and_then(|row| nanos(row, "observedAtNanos"))
                .unwrap_or(0);
            if best.is_none() || observed > best_observed {
                best = Some(row);
            }
        }
        let Some(row) = best else {
            continue;
        };
        let (Some(version), Some(hash), Some(binary)) = (
            text(row, "runtimeVersion"),
            text(row, "binaryHash"),
            text(row, "binaryPath"),
        ) else {
            continue;
        };
        if version.is_empty() || hash.is_empty() {
            continue;
        }
        // A fresh probe for a named program is useful only while the exact
        // path and digest remain registered. A probe alone must never bring
        // back an old choice or override a newer registration. In particular
        // a private snapshot does not require revisiting the original file.
        if !Path::new(binary).is_file() {
            continue;
        }
        let source = text(row, "sourcePath").filter(|path| !path.is_empty());
        if let Some(entry) = ready.iter().find(|entry| entry.id == result.runtime) {
            if entry.digest != hash || entry.path.as_deref() != Some(binary) {
                continue;
            }
        } else if !std::fs::canonicalize(source.unwrap_or(binary))
            .is_ok_and(|resolved| resolved.starts_with(&fetched))
        {
            continue;
        }
        let admission = records
            .iter()
            .find(|record| {
                record.is_for(
                    &result.runtime,
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    hash,
                )
            })
            .map_or("signed", |record| record.admission.as_str());
        *result = super::host_probe::HostProbeResult {
            runtime: result.runtime.clone(),
            probed: true,
            version: Some(version.to_owned()),
            binary_hash: Some(hash.to_owned()),
            admission: Some(admission),
            ..Default::default()
        };
    }
}

pub fn offered_runtimes(
    state: &dyn StatePorts,
    project: Option<&str>,
    now: SystemTime,
) -> Result<Vec<String>, WeftonError> {
    let now_nanos = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid("the clock is before the unix epoch"))?
        .as_nanos();
    let fresh = |row: &wefton_state_ports::store::StoredRecord| {
        text(row, "runtime").is_some()
            && nanos(row, "observedAtNanos").is_some_and(|observed| observed <= now_nanos)
            && nanos(row, "expiresAtNanos").is_some_and(|expires| expires > now_nanos)
    };
    let store = match project {
        Some(project) => state.project_store(project)?,
        None => state.store(),
    };
    let mut offered = store
        .list(PROBE_COLLECTION, &fresh)?
        .into_iter()
        .filter_map(|row| text(&row, "runtime").map(str::to_owned))
        .collect::<std::collections::BTreeSet<_>>();
    // Community runtimes have no probe rows: their admission lives in the
    // plugin registry until `runtime community remove` takes it back. READY
    // unverified entries are offered like probed vendor runtimes; anything
    // else in the registry is not, so a stale vendor install can never
    // resurrect from here. An unreadable registry leaves probe-only offers.
    if let Ok(entries) =
        wefton_plugins::registry::n01_registry_file::snapshot_entries(state.filesystem())
    {
        for entry in entries {
            let JsonValue::Object(fields) = &entry else {
                continue;
            };
            let ready = matches!(fields.get("state"), Some(JsonValue::String(state))
                if state == "READY");
            if let Some(JsonValue::String(id)) = fields.get("id")
                && id.starts_with("unverified.")
                && ready
            {
                offered.insert(id.clone());
            }
        }
    }

    if offered.is_empty() && project.is_some() {
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "setup_runtime_probes_unavailable".to_string(),
            details: [(
                "reason".to_string(),
                JsonValue::String("setup_runtime_probes_unavailable".to_string()),
            )]
            .into(),
        });
    }
    Ok(offered.into_iter().collect())
}

pub fn signed_in_runtimes(
    selected: Option<&str>,
    offered: &[String],
    flags: &LoginFlags,
    verify: &LoginVerifier<'_>,
    now: SystemTime,
    data_dir: Option<&Path>,
) -> (Vec<String>, Option<WeftonError>, Option<PathBuf>) {
    let mut signed_in = Vec::new();
    let mut refusal = None;
    let mut discovered_codex_path = None;
    if let Some(runtime) = selected
        && offered.iter().any(|id| id == runtime)
    {
        if let (Some(volume), Some(file), Some(not_before)) = (
            flags.volume.as_deref(),
            flags.file.as_deref(),
            flags.not_before,
        ) {
            let not_before = UNIX_EPOCH + Duration::from_secs(not_before);
            match verify(runtime, volume, file, not_before, now) {
                Ok(_) => {
                    signed_in.push(runtime.to_string());
                    discovered_codex_path = Some(volume.join(file));
                }
                Err(error) => {
                    refusal = Some(error);
                }
            }
        } else if flags.volume.is_some() || flags.file.is_some() || flags.not_before.is_some() {
            // Partial flags are reported by login_flags_error in the setup entry;
            // never silently treat them as unsigned-in here.
        } else {
            #[cfg(target_os = "linux")]
            for (volume, file) in auto_login_candidates(runtime, data_dir) {
                if verify(runtime, &volume, &file, UNIX_EPOCH, now).is_ok() {
                    signed_in.push(runtime.to_string());
                    discovered_codex_path = Some(volume.join(file));
                    break;
                }
            }
            #[cfg(not(target_os = "linux"))]
            let _ = data_dir;
        }
    }
    // The guided setup counts the distinct vendors really signed in on this
    // machine, not only the chosen runtime: every other offered runtime with
    // a verifying login on disk counts too.
    #[cfg(target_os = "linux")]
    for id in offered {
        if signed_in.iter().any(|known| known == id) {
            continue;
        }
        for (volume, file) in auto_login_candidates(id, data_dir) {
            if verify(id, &volume, &file, UNIX_EPOCH, now).is_ok() {
                signed_in.push(id.clone());
                break;
            }
        }
    }
    (signed_in, refusal, discovered_codex_path)
}

/// How many vendors are really signed in: distinct known vendors, plus
/// every sign-in whose vendor cannot be told (it cannot be proven the
/// same vendor as another, so each counts). Mirrors the setup engine's
/// count, so the finished line and the review advice agree.
fn distinct_setup_vendors(signed_in: &[String]) -> usize {
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    let mut known: Vec<Vendor> = Vec::new();
    let mut unknown = 0usize;
    for id in signed_in {
        let vendor = vendor_of_runtime_model(id, "");
        if vendor.is_unknown() {
            unknown += 1;
        } else if !known.iter().any(|seen| !Vendor::differs(seen, &vendor)) {
            known.push(vendor);
        }
    }
    known.len() + unknown
}

fn from_serde(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
        serde_json::Value::Number(number) => JsonValue::Number(if let Some(n) = number.as_u64() {
            JsonNumber::from_u64(n)
        } else if let Some(n) = number.as_i64() {
            JsonNumber::from_i64(n)
        } else {
            JsonNumber::Float(number.as_f64().unwrap_or(0.0))
        }),
        serde_json::Value::String(text) => JsonValue::String(text),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.into_iter().map(from_serde).collect())
        }
        serde_json::Value::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, from_serde(v))).collect())
        }
    }
}

pub(crate) fn read_answers_file(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    const LIMIT: u64 = wefton_contracts::setup_context::MAX_BYTES as u64;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LIMIT).then_some(bytes)
}

pub fn load_answers(path: Option<&Path>) -> Result<JsonValue, WeftonError> {
    let Some(path) = path else {
        return Ok(JsonValue::Object(Default::default()));
    };
    let bytes = read_answers_file(path).ok_or_else(|| {
        invalid("the answers file cannot be read (use a regular JSON file up to 64 KiB)")
    })?;
    let parsed: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| invalid("the answers file is not valid JSON"))?;
    match from_serde(parsed) {
        object @ JsonValue::Object(_) => Ok(object),
        _ => Err(invalid("the answers file must hold a JSON object")),
    }
}

fn json_quoted(value: &str) -> String {
    serde_json::Value::String(value.to_string()).to_string()
}

fn answer_is_off(answers: &JsonValue) -> bool {
    matches!(answers, JsonValue::Object(map)
        if map.get("allowApiKeyModels").is_some_and(|value| matches!(value, JsonValue::String(off) if off == "off")))
}

fn refusal_line(message: &str, reason: Option<&str>) -> String {
    let line = match reason {
        Some(reason) => format!(
            "{{\"front\":\"machine\",\"outcome\":\"invalid\",\"exit\":2,\"reason\":{},\"error\":{}}}",
            json_quoted(reason),
            json_quoted(message)
        ),
        None => format!(
            "{{\"front\":\"machine\",\"outcome\":\"invalid\",\"exit\":2,\"error\":{}}}",
            json_quoted(message)
        ),
    };
    // A line with no reason of its own gets the general one.
    let line = match reason {
        Some(_) => line,
        None => format!("{},\"reason\":\"usage_error\"}}", &line[..line.len() - 1]),
    };
    crate::refusal_shape::extend(line, reason.unwrap_or("usage_error"), message)
}

struct LazyWriter {
    root: PathBuf,
    boundary: Arc<BoundaryFactory>,
    sandbox: Option<Arc<dyn SetupSandboxOwner>>,
    codex_sign_in_file: Option<PathBuf>,
    explicit_review: bool,
    explicit_allow_api_key: bool,
}

impl LazyWriter {
    #[allow(clippy::too_many_arguments)]
    fn publish(
        &self,
        boundary: Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        context: &Path,
        document: &serde_json::Value,
        sandbox: Option<&Path>,
        result: &SetupEngineResult,
        observed: Option<wefton_state_ports::filesystem::EntryIdentity>,
    ) -> Result<(), WeftonError> {
        let relative = Path::new("context.json");
        let mut document = document.clone();
        if sandbox.is_none() && observed.is_some() {
            let bytes =
                boundary.read_bounded(relative, wefton_contracts::setup_context::MAX_BYTES + 1)?;
            let existing = wefton_contracts::setup_context::decode(&bytes);
            if existing.as_ref() != Some(&document) {
                return Err(invalid_with_reason(
                    "Inspect context.json before retrying setup / 請檢查 context.json 後再重試設定",
                    "setup_context_invalid",
                ));
            }
        }
        if sandbox.is_some() && observed.is_some() {
            let bad = || {
                invalid_with_reason(
                    "Inspect context.json before retrying setup",
                    "setup_context_invalid",
                )
            };
            let bytes =
                boundary.read_bounded(relative, wefton_contracts::setup_context::MAX_BYTES + 1)?;
            let mut existing = wefton_contracts::setup_context::decode(&bytes).ok_or_else(bad)?;
            if existing["dataDir"] != document["dataDir"]
                || existing["setupSandbox"] != document["setupSandbox"]
                || !existing["answers"]["runtime"].is_string()
            {
                return Err(bad());
            }
            let logins = existing["answers"]["loginRuntimes"]
                .as_array_mut()
                .ok_or_else(bad)?;
            for runtime in &result.answers.login_runtimes {
                if !logins.iter().any(|value| value == runtime) {
                    logins.push(runtime.clone().into());
                }
            }
            if self.explicit_review
                && let Some(review) = document["answers"].get("reviewMode")
            {
                existing["answers"]["reviewMode"] = review.clone();
            }
            if self.explicit_allow_api_key
                && let Some(allow) = document["answers"].get("allowApiKeyModels")
            {
                existing["answers"]["allowApiKeyModels"] = allow.clone();
            }
            if let Some(options) = document["answers"].get("runtimeOptions") {
                if wefton_contracts::setup_context::stored_runtime_options(options).is_none() {
                    return Err(bad());
                }
                existing["answers"]["runtimeOptions"] = options.clone();
            }
            if let Some(answers) = existing["answers"].as_object_mut() {
                for key in [
                    "variant",
                    "cliUpdates",
                    "connectors",
                    "provider",
                    "keyEnv",
                    "keyTarget",
                ] {
                    answers.remove(key);
                }
            }
            document = existing;
        }
        // A pair an old setup recorded outside wefton's own place is stale:
        // readers refuse it, so take it out with the one line before a
        // fresh recording below.
        #[cfg(target_os = "linux")]
        if super::current_policy::strip_stale_codex_pair(&mut document, &self.root) {
            wefton_foundation::eprintln_clean!(
                "{}",
                super::current_policy::stale_codex_pair_line()
            );
        }
        if result.answers.runtime.as_deref() == Some("openai.codex")
            && let Some(path) = &self.codex_sign_in_file
        {
            let recorded = path
                .to_str()
                .ok_or_else(|| invalid("login file path must be UTF-8"))?;
            document["codexSignInFile"] = serde_json::Value::String(recorded.into());
            // Record the exact verified file. Readers only accept it inside
            // wefton's own `<data-dir>/logins`; anything outside stays
            // refused, approved or not. No credential is copied.
            document["codexSignInApprovedFile"] = serde_json::Value::String(recorded.into());
        }
        let context_json = document.to_string() + "\n";
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let (pin, root) = wefton_storage::st_must_exist::pin_retention_data_dir(&self.root)?;
            let metadata = root
                .file()
                .metadata()
                .map_err(|error| invalid(&error.to_string()))?;
            let identity = boundary.identity();
            if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory
                || identity.device != metadata.dev()
                || identity.inode != metadata.ino()
            {
                return Err(invalid_with_reason(
                    "The setup data folder changed; retry setup / 設定資料夾已變更，請重新執行 setup",
                    "data_dir_gone",
                ));
            }
            wefton_storage::st_store::with_pinned_format_write(&pin, || {
                pin.check()?;
                boundary_setup_writer(self.root.clone(), boundary, self.sandbox.clone())?
                    .commit_with_expected(context, &context_json, sandbox, result, observed)
            })?;
        }
        #[cfg(windows)]
        {
            let pin = wefton_storage::st_must_exist::pin_data_dir(&self.root)?;
            if !pin.matches_boundary(&boundary.identity()) {
                return Err(invalid_with_reason(
                    "The setup data folder changed; retry setup / 設定資料夾已變更，請重新執行 setup",
                    "data_dir_gone",
                ));
            }
            wefton_storage::st_store::with_pinned_format_write(&pin, || {
                pin.check()?;
                boundary_setup_writer(self.root.clone(), boundary, self.sandbox.clone())?
                    .commit_with_expected(context, &context_json, sandbox, result, observed)
            })?;
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        boundary_setup_writer(self.root.clone(), boundary, self.sandbox.clone())?
            .commit_with_expected(context, &context_json, sandbox, result, observed)?;
        // The library reads its own setting file.
        if let Some(choice) = &result.answers.search_by_meaning {
            let on = matches!(choice, wefton_setup_rules::engine::OnOffChoice::On);
            wefton_library::parts::set_meaning(&self.root, on)?;
        }
        Ok(())
    }
}

impl SetupCommitWriter for LazyWriter {
    fn commit(
        &self,
        context: &Path,
        context_json: &str,
        sandbox: Option<&Path>,
        result: &SetupEngineResult,
    ) -> Result<(), WeftonError> {
        let relative = Path::new("context.json");
        let document = serde_json::from_str::<serde_json::Value>(context_json)
            .map_err(|_| invalid("invalid setup context"))?;
        let boundary = (self.boundary)(&self.root)?;
        let observed = boundary.stat(relative)?;
        match self.publish(
            boundary,
            context,
            &document,
            sandbox,
            result,
            observed.clone(),
        ) {
            Ok(()) => Ok(()),
            Err(conflict)
                if conflict.code == ErrorCode::Conflict
                    && sandbox.is_some()
                    && observed.is_none() =>
            {
                let boundary = (self.boundary)(&self.root)?;
                let observed = boundary.stat(relative)?;
                self.publish(boundary, context, &document, sandbox, result, observed)
            }
            Err(error) => Err(error),
        }
    }
}

pub fn setup_handler(
    argv: &[String],
    context: &GlobalContext,
    ports: SetupHandlerPorts<'_>,
    stdout: &mut dyn Write,
) -> Result<i32, WeftonError> {
    setup_handler_with_stderr(
        argv,
        context,
        ports,
        stdout,
        &mut wefton_foundation::redact::RedactingWriter::new(std::io::stderr()),
    )
}

// Translate filesystem inputs before any of the setup-specific parsers see them.
// login-file is relative to login-volume, not a host filesystem path.
pub(crate) fn translate_setup_paths(argv: &[String]) -> Result<Vec<String>, WeftonError> {
    let flags = wefton_feature_ports::commands::flags::SETUP;
    let mut result = Vec::with_capacity(argv.len());
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        let (name, inline) = arg
            .strip_prefix("--")
            .map(|s| s.split_once('=').map_or((s, None), |(a, b)| (a, Some(b))))
            .unwrap_or(("", None));
        let path = name != "login-file"
            && name != "data-dir"
            && wefton_feature_ports::commands::flags::find(flags, name)
                .is_some_and(|flag| flag.value == Some("path"));
        if path {
            if let Some(value) = inline {
                result.push(format!(
                    "--{name}={}",
                    crate::context_defaults::translate_cli_path(value)?
                ));
            } else {
                result.push(arg.clone());
                if let Some(value) = iter.next() {
                    result.push(crate::context_defaults::translate_cli_path(value)?);
                }
            }
        } else {
            result.push(arg.clone());
        }
    }
    Ok(result)
}

fn setup_handler_with_stderr(
    argv: &[String],
    context: &GlobalContext,
    ports: SetupHandlerPorts<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<i32, WeftonError> {
    #[cfg(any(test, target_os = "linux"))]
    if let Some(status) = super::setup_api_key::handle(
        argv,
        &context.data_dir,
        stdout,
        context.data_source == "worker-cli",
    ) {
        return Ok(status);
    }
    let translated = translate_setup_paths(argv)?;
    let plan = match prepare_setup(&translated, context, None) {
        Ok(plan) => plan,
        Err(error) if !is_operation_request(argv) && error.code == ErrorCode::InvalidInput => {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            let _ = writeln!(stdout, "{}", refusal_line(&error.message, reason));
            return Ok(2);
        }
        Err(error) => return Err(error),
    };
    run_prepared(plan, context, ports, stdout, stderr)
}

pub(crate) struct SetupPlan {
    pub(crate) login: LoginFlags,
    pub(crate) args: SetupFrontArgs,
    positionals: Vec<String>,
    pub(crate) flow: Option<FlowInputs>,
}

pub(crate) struct FlowInputs {
    admission: super::host_probe::AdmissionArgs,
    pub(crate) paid: super::paid_models::SetupPaidAnswers,
    command: PathBuf,
}

impl FlowInputs {
    pub(crate) fn needs_runtime(&self) -> bool {
        self.admission.binary.is_some()
            && !matches!(&self.paid.answers, JsonValue::Object(map) if matches!(map.get("runtime"), Some(JsonValue::String(id)) if !id.is_empty() ))
    }
}

pub(crate) fn prepare_setup(
    argv: &[String],
    context: &GlobalContext,
    plain_host_actor: Option<fn() -> String>,
) -> Result<SetupPlan, WeftonError> {
    let (mut login, rest) = split_login_flags(argv)?;
    if login.actor.is_none() {
        login.actor.clone_from(&context.actor);
    }
    if is_operation_request(&rest) {
        let (args, positionals) = parse_operation_args(&rest)?;
        return Ok(SetupPlan {
            login,
            args,
            positionals,
            flow: None,
        });
    }
    if let Some(error) = login_flags_error(&login) {
        return Err(error);
    }
    let mut admission = super::host_probe::parse_admission(&rest)?;
    let (mut args, positionals) = parse_setup_args(&admission.rest)?;
    args.runtime = admission.runtime_filter.clone();
    if args
        .runtime
        .as_deref()
        .is_some_and(|id| id.starts_with("unverified."))
    {
        admission.runtime_filter = None;
    }
    args.front = SetupFront::Machine;
    let command =
        std::env::current_exe().map_err(|_| invalid("the installed command path is unreadable"))?;
    validate_setup_target(&context.data_dir, &command)?;
    let paid = super::paid_models::resolve_setup_paid(
        &args,
        &context.data_dir,
        login.actor.as_deref(),
        context,
    )?;
    // Plain setup can use the terminal's local account for its audit.
    // An answers file always requires its own principal for a new Yes.
    if login.actor.is_none()
        && args.answers_file.is_none()
        && wefton_cli::cli_context::outside_sandbox()
        && !wefton_cli::mcp_stdio::in_mcp_stdio()
    {
        login.actor = plain_host_actor.map(|local| local());
    }
    if args.review.as_deref().is_some_and(|review| {
        review != "on" && !wefton_setup_rules::engine::REVIEW_MODES.contains(&review)
    }) {
        return Err(invalid(
            "--review needs standard, t3-only or off / --review 需要 standard、t3-only 或 off",
        ));
    }
    if !wefton_setup_rules::engine::validate_answer_shape(&paid.answers).is_empty() {
        return Err(invalid("invalid setup answers / 設定答案無效"));
    }
    // A confirmed off on a saved record revokes, so no refusal there; a
    // fresh folder has nothing to revoke, so Pi stays refused.
    let revoke = args.confirm && answer_is_off(&paid.answers) && paid.saved.is_some();
    if !paid.preview() && !revoke {
        super::paid_models::refuse_pi_selection(args.runtime.as_deref(), &paid, &context.data_dir)?;
    }
    Ok(SetupPlan {
        login,
        args,
        positionals,
        flow: Some(FlowInputs {
            admission,
            paid,
            command,
        }),
    })
}

pub(crate) fn run_prepared(
    plan: SetupPlan,
    context: &GlobalContext,
    ports: SetupHandlerPorts<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<i32, WeftonError> {
    let SetupPlan {
        login,
        mut args,
        positionals,
        flow,
    } = plan;
    let terminal = super::readiness::terminal(args.json);
    let mut emit = |line: &str| {
        let _ = writeln!(stdout, "{line}");
    };
    let Some(FlowInputs {
        admission,
        paid,
        command,
    }) = flow
    else {
        let input = SetupEvaluationInput {
            answers: JsonValue::Object(Default::default()),
            defaults: defaults_here(&context.data_dir),
            signed_in_runtimes: Vec::new(),
            offered_runtimes: Vec::new(),
            // Operations ask nothing.
            meaning_machine: None,
        };
        let mut no_prompt = |_: &wefton_setup_rules::engine::SetupQuestion| {
            Err::<Option<String>, WeftonError>(invalid(
                "the operation front takes no prompts / 操作前端不接受提示",
            ))
        };
        let code = route_setup_front(
            &ports.fronts,
            &args,
            &positionals,
            &ports.package,
            &input,
            &mut no_prompt,
            &mut emit,
        )?;
        return Ok(setup_exit_status(code));
    };
    if paid.preview() {
        emit(&super::paid_models::preview_line());
        return Ok(0);
    }
    let explicit_binary = admission.binary.is_some();
    let prepared = (|| {
        let probe_actor = login.actor.as_deref();
        // An unfiltered binary can be compared with subscription rows for
        // multi-runtime answers, but is never an explicit Pi selection.
        let consent = if explicit_binary && args.runtime.is_none() {
            None
        } else {
            paid.consent
        };
        let phase = wefton_foundation::setup_timing::phase("setup_host_probe");
        let (mut host, _) = super::host_probe::run_prepared_probe(
            admission,
            ports.host_probe.as_ref(),
            ports.state,
            ports.clock,
            probe_actor,
            consent,
        )?;
        drop(phase);
        let had_answers_file = paid.answers_path.is_some();
        // The answer was read once above; downstream takes None here, as
        // before (the front refuses a flag-to-answer binding it never had).
        args.answers_file.take();
        let mut answers = paid.answers.clone();
        if let (Some(sandbox), JsonValue::Object(map)) = (args.sandbox.take(), &mut answers) {
            map.insert(
                "sandbox".to_string(),
                JsonValue::String(sandbox.to_string_lossy().into_owned()),
            );
        }
        if let (Some(runtime), JsonValue::Object(map)) = (args.runtime.clone(), &mut answers) {
            map.insert(
                "runtime".to_string(),
                JsonValue::String(
                    wefton_contracts::runtime_list::aliases::canonical_runtime_id(&runtime),
                ),
            );
        }
        // A confirmed off revokes through the normal commit: the wizard keys
        // come from the stored record, so the engine commits the off instead
        // of stopping on no runtime. Consent stays None: nothing paid moves.
        let revoke = args.confirm && answer_is_off(&answers) && paid.saved.is_some();
        if revoke
            && let JsonValue::Object(map) = &mut answers
            && let Some(saved) = paid.saved.as_ref()
        {
            for key in ["runtime", "loginRuntimes", "environmentReady"] {
                if !map.contains_key(key)
                    && let Some(value) = saved.get(key)
                {
                    map.insert(key.to_string(), from_serde(value.clone()));
                }
            }
        }
        let mut fills = Vec::new();
        let mut fetch_outcome = Vec::new();
        let mut chosen = Vec::new();
        if let JsonValue::Object(map) = &answers {
            let mut choose = |item: &JsonValue| {
                if let JsonValue::String(id) = item {
                    let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(id);
                    // Consent first: without the paid-model answer only
                    // free runtimes are fetched, never Pi.
                    if !chosen.contains(&id)
                        && super::paid_models::runtime_allowed(&id, consent)
                        && host.results.iter().any(|row| row.runtime == id)
                    {
                        chosen.push(id);
                    }
                }
            };
            if let Some(id) = map.get("runtime") {
                choose(id);
            }
            if let Some(JsonValue::Array(ids)) = map.get("loginRuntimes") {
                for id in ids {
                    choose(id);
                }
            }
        }
        if let Some(probe) = ports.host_probe.as_ref()
            && !explicit_binary
            && !host.candidate
        {
            let entries =
                wefton_plugins::registry::n01_registry_file::inventory(ports.state.filesystem())
                    .map_err(|error| super::setup_fetch_ports::registry_read_error(&error))?;
            let ready = super::setup_fetch_ports::admitted_entries(&entries);
            if let (Some(fetch), Some(snapshot)) = (ports.fetch.as_ref(), host.list.as_ref()) {
                for selected in &chosen {
                    if !super::paid_models::runtime_allowed(selected, consent)
                        || !first_use_fetch_wanted(&host.results, selected)
                        || ready.iter().any(|entry| {
                            entry.id == *selected
                                && !super::runtime_install::wefton_owned(
                                    &context.data_dir,
                                    selected,
                                    entry,
                                )
                        })
                    {
                        continue;
                    }
                    let Ok(list) = snapshot.current(ports.clock.now()) else {
                        let (en, zh) = super::setup_attempts::with_path_hint(
                            &context.data_dir,
                            selected,
                            "Setup needs a current verified release list.",
                            "設定需要有效的已驗證版本清單。",
                        );
                        let _ = writeln!(stderr, "{}", wefton_cli::ui_text::pick(&en, &zh));
                        continue;
                    };
                    let signed = (snapshot.source
                        != wefton_contracts::runtime_list::refresh::ListSource::Floor)
                        .then_some(list);
                    let phase = wefton_foundation::setup_timing::phase("setup_first_use_plan");
                    let plan = first_use_plan(
                        &fetch.table_text,
                        selected,
                        &context.data_dir,
                        signed,
                        ready.iter().copied().find(|entry| entry.id == *selected),
                    );
                    drop(phase);
                    let Some(plan) = plan else {
                        if newest_present_fetched(&context.data_dir, selected).is_none() {
                            let (en, zh) = super::setup_attempts::with_path_hint(
                                &context.data_dir,
                                selected,
                                "No approved download is available.",
                                "沒有可供下載的已核准版本。",
                            );
                            let _ = writeln!(stderr, "{}", wefton_cli::ui_text::pick(&en, &zh));
                        }
                        continue;
                    };
                    let (en, zh) = first_use_intent(selected, &plan);
                    let mut notice_error = None;
                    let phase = wefton_foundation::setup_timing::phase("setup_first_use_fetch");
                    let result = first_use_execute(
                        fetch,
                        selected,
                        &context.data_dir,
                        ports.clock,
                        &plan,
                        list,
                        || {
                            writeln!(stderr, "{}", wefton_cli::ui_text::pick(&en, &zh))
                                .and_then(|()| stderr.flush())
                                .inspect_err(|error| {
                                    notice_error = Some(WeftonError {
                                        code: ErrorCode::IoError,
                                        message: error.to_string(),
                                        details: Default::default(),
                                    })
                                })
                        },
                        consent,
                    );
                    drop(phase);
                    if let Some(error) = notice_error {
                        return Err(error);
                    }
                    match result {
                        Ok(outcome) => fetch_outcome.push(outcome),
                        Err(error) => {
                            let (en, zh) = first_use_failure(
                                &context.data_dir,
                                selected,
                                &plan.version,
                                &error,
                            );
                            let _ = writeln!(stderr, "{}", wefton_cli::ui_text::pick(&en, &zh));
                        }
                    }
                }
            }
            let admission = super::host_probe::AdmissionPorts {
                expected_version: None,
                isolated: probe.isolated.clone(),
                list: probe.list.clone(),
                registry: probe.registry.clone(),
                manifests: None,
                data_dir_identity: probe.data_dir_identity.clone(),
                timeout: probe.timeout,
                windows_rules: false,
            };
            let phase = wefton_foundation::setup_timing::phase("setup_fetched_admission");
            fills = admit_fetched_trees(
                &ready,
                &fetch_outcome,
                &mut host.results,
                &ports,
                &admission,
                probe_actor,
                &context.data_dir,
                consent,
            );
            drop(phase);
        }
        let _phase = wefton_foundation::setup_timing::phase("setup_front_tail");
        let explicit_review = args.review.is_some()
            || matches!(&answers, JsonValue::Object(map) if map.contains_key("review"));
        let explicit_allow_api_key =
            matches!(&answers, JsonValue::Object(map) if map.contains_key("allowApiKeyModels"));
        // Match the canonical probe rows even for short answers such as codex.
        let selected = if let JsonValue::Object(map) = &mut answers
            && let Some(JsonValue::String(runtime)) = map.get_mut("runtime")
        {
            *runtime = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
            Some(runtime.clone())
        } else {
            None
        };
        let now = ports.clock.now();
        let mut offered = offered_runtimes(ports.state, context.project.as_deref(), now)?;
        offered = offered
            .into_iter()
            .map(|id| wefton_contracts::runtime_list::aliases::canonical_runtime_id(&id))
            .collect();
        #[cfg(target_os = "linux")]
        offered.push("pi.pi".to_owned());
        offered.sort();
        offered.dedup();
        offered.retain(|runtime| {
            super::paid_models::runtime_allowed(runtime, consent)
                || (revoke && super::n01_status::runs_on_own_key(runtime))
        });
        let (mut signed_in, refusal, discovered_codex_path) = signed_in_runtimes(
            selected.as_deref(),
            &offered,
            &login,
            ports.verify_login,
            now,
            Some(&context.data_dir),
        );
        // The agy host probe verifies its own login status as well as admission.
        if offered.iter().any(|id| id == "google.agy")
            && host.results.iter().any(|r| {
                r.runtime == "google.agy" && r.ready && r.probed && r.admission == Some("signed")
            })
            && !signed_in.iter().any(|id| id == "google.agy")
        {
            signed_in.push("google.agy".to_owned());
        }
        // A selected, admitted Pi can finish setup before the person sets
        // up a route. Default selection still requires an existing route.
        #[cfg(target_os = "linux")]
        if offered.iter().any(|id| id == "pi.pi")
            && (selected.as_deref() == Some("pi.pi")
                || !crate::api_route_command::pi_route_rows(&context.data_dir).is_empty())
            && !signed_in.iter().any(|id| id == "pi.pi")
        {
            signed_in.push("pi.pi".to_owned());
        }
        // One-command setup: when no answers file was supplied and --defaults
        // is set, fill the wizard's internal keys from real machine state so
        // plain `wefton setup` finishes in one run.
        if !had_answers_file
            && args.defaults
            && let JsonValue::Object(map) = &mut answers
        {
            map.entry("environmentReady".to_string())
                .or_insert(JsonValue::Bool(true));
            let eligible_signed_in: Vec<String> = signed_in
                .iter()
                .filter(|id| offered.iter().any(|seen| seen == *id))
                .cloned()
                .collect();
            if !map.contains_key("loginRuntimes") {
                map.insert(
                    "loginRuntimes".to_string(),
                    JsonValue::Array(
                        eligible_signed_in
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                );
            }
            // A default never chooses Pi: consent is an explicit
            // answer, so the fill skips Pi unless it is already
            // allowed (a saved Yes or an explicit choice this run).
            if !map.contains_key("runtime")
                && let Some(first) = eligible_signed_in
                    .iter()
                    .find(|id| id.as_str() != "pi.pi" || consent.is_some())
            {
                map.insert("runtime".to_string(), JsonValue::String(first.clone()));
            }
        }
        let selected = match &answers {
            JsonValue::Object(map) => match map.get("runtime") {
                Some(JsonValue::String(runtime)) => Some(runtime.clone()),
                _ => None,
            },
            _ => None,
        };
        let codex_sign_in_file = discovered_codex_path.or_else(|| {
            if signed_in.iter().any(|id| id == "openai.codex") {
                login
                    .volume
                    .as_ref()
                    .zip(login.file.as_ref())
                    .map(|(volume, file)| volume.join(file))
            } else {
                None
            }
        });
        // What a community runtime can reach is said where it is chosen, not only where it
        // was added.
        if selected
            .as_deref()
            .is_some_and(|id| id.starts_with("unverified."))
        {
            use wefton_contracts::runtime_list::community as community_rules;
            let _ = writeln!(stderr, "{}", community_rules::COMMUNITY_CONSENT);
            let _ = writeln!(stderr, "{}", community_rules::COMMUNITY_CONSENT_ZH_TW);
        }
        if !terminal
            && let (Some(runtime), Some(error)) = (selected.as_deref(), refusal)
            && let Some(JsonValue::String(check)) = error.details.get("check")
        {
            let line = format!(
                "setup: sign-in for {runtime} refused: human_login_required (check={check})"
            );
            let _ = writeln!(stderr, "{}", wefton_cli::text_table::localize("", &line));
        }
        // Choices made before stay until another answer replaces them.
        let mut defaults = defaults_here(&context.data_dir);
        if let Some(saved) = paid.saved {
            if let Some(mode) = saved["reviewMode"].as_str() {
                defaults.review = Some(mode.to_owned());
            }
            if let Some(rt_opts) = saved["runtimeOptions"].as_object() {
                for (rt, opts) in rt_opts {
                    if let Some(opts_map) = opts.as_object() {
                        let target = defaults.runtime_options.entry(rt.clone()).or_default();
                        for (k, v) in opts_map {
                            match v.as_str() {
                                Some("on") => {
                                    target.insert(
                                        k.clone(),
                                        wefton_setup_rules::engine::OnOffChoice::On,
                                    );
                                }
                                Some("off") => {
                                    target.insert(
                                        k.clone(),
                                        wefton_setup_rules::engine::OnOffChoice::Off,
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        let input = SetupEvaluationInput {
            answers,
            defaults,
            signed_in_runtimes: signed_in,
            offered_runtimes: offered,
            // Look at the machine before the meaning question: the
            // model is never fetched to decide this.
            meaning_machine: Some(super::meaning_detect::detect(&context.data_dir)),
        };
        Ok::<_, WeftonError>((
            args,
            positionals,
            input,
            command,
            host,
            codex_sign_in_file,
            selected,
            explicit_review,
            explicit_allow_api_key,
            fills,
            fetch_outcome,
            chosen,
            revoke,
        ))
    })();
    let (
        args,
        positionals,
        input,
        command,
        mut host,
        codex_sign_in_file,
        selected,
        explicit_review,
        explicit_allow_api_key,
        fills,
        fetch_outcome,
        chosen,
        revoke,
    ) = match prepared {
        Ok(parts) => parts,
        Err(error) if error.code == ErrorCode::InvalidInput => {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            emit(&refusal_line(&error.message, reason));
            return Ok(setup_exit_status(
                wefton_setup::front::SetupExitCode::Invalid,
            ));
        }
        Err(error) => return Err(error),
    };
    // A current registration can keep using its fresh probe without a new path.
    surface_stored_probes(
        &mut host.results,
        ports.state,
        context.project.as_deref(),
        ports.clock.now(),
        &context.data_dir,
        explicit_binary,
    );
    if !explicit_binary && !host.candidate {
        host.results.retain(|row| {
            row.probed
                || chosen.contains(&row.runtime)
                || newest_present_fetched(&context.data_dir, &row.runtime).is_some()
        });
    }
    let cached_offline = host.list.as_ref().is_some_and(|list| {
        matches!(
            list.source,
            wefton_contracts::runtime_list::refresh::ListSource::Cached
                | wefton_contracts::runtime_list::refresh::ListSource::Embedded
        ) && list
            .notice
            .as_ref()
            .is_some_and(|(reason, _)| *reason == wefton_contracts::runtime_list::LIST_OFFLINE)
    });
    for (index, mut line) in host.stderr_lines().into_iter().enumerate() {
        if index == 0 && cached_offline {
            let command = wefton_foundation::next_command::command(&[
                "setup".into(),
                "--data-dir".into(),
                context.data_dir.to_string_lossy().into_owned(),
            ]);
            line = line.replace("wefton setup", &command);
        }
        if !terminal || (index == 0 && cached_offline) {
            let _ = writeln!(stderr, "{line}");
        }
    }
    if !terminal {
        // A fetched copy setup admitted says so on its (b) line below; a
        // fetched copy with no fill says so here instead, so "in use" is
        // only ever claimed for an admitted copy. Stderr, with the other
        // probe notes, so the machine lines on stdout stay parseable.
        for outcome in fetch_outcome
            .iter()
            .filter(|outcome| !outcome.already_present)
        {
            let runtime = &outcome.runtime_id;
            let version = &outcome.version;
            if fills.iter().any(|(id, _)| id == runtime) {
                continue;
            }
            let (en, zh) = first_use_unadmitted(runtime, version);
            let _ = writeln!(stderr, "{}", wefton_cli::ui_text::pick(&en, &zh));
        }
        for fill in &fills {
            let (en, zh) = fetched_fill_lines(fill);
            let _ = writeln!(stderr, "{}", wefton_cli::ui_text::pick(&en, &zh));
        }
    }
    #[cfg(target_os = "linux")]
    let wsl_leader = wsl_leader_json();
    #[cfg(not(target_os = "linux"))]
    let wsl_leader: Option<String> = None;
    // The admission host settles its own machine line before the route
    // runs; it carries the leader block too, so a fresh WSL checkout
    // (no runtime probed yet) still prints the paste-ready settings.
    let mut settle_emit = |line: &str| {
        emit(&splice_wsl_leader(line, &wsl_leader));
    };
    // A signed-in READY community runtime completes setup without any
    // vendor runtime probed (it has no probe rows; its admission lives in
    // the plugin registry). Only that unprobed veto is skipped; a
    // refused probe or a candidate still settles as without it.
    let community_signed_in = input
        .signed_in_runtimes
        .iter()
        .any(|id| id.starts_with("unverified."));
    // A revocation commits with no runnable vendor, so no probe can stop it.
    if !revoke
        && let Some(code) =
            host.settle_for_setup(selected.as_deref(), community_signed_in, &mut settle_emit)
    {
        return Ok(code);
    }
    let admission = host.admission_json();
    let include_probe_rows = host.results.iter().any(|row| {
        !row.probed
            && row
                .reason
                .as_deref()
                .is_some_and(|reason| reason != wefton_contracts::runtime_list::BINARY_NOT_SUPPLIED)
    });
    let probe_rows = include_probe_rows.then(|| host.result_json_lines().join(","));
    let confirm = args.confirm;
    // A finished setup with one signed-in vendor names the vendor
    // question and the command that answers it.
    let one_vendor = distinct_setup_vendors(&input.signed_in_runtimes) == 1;
    let mut pending_machine: Option<String> = None;
    let fronts = if args.confirm {
        ports
            .fronts
            .with_installed_command(command)
            .with_commit_writer(Arc::new(LazyWriter {
                root: context.data_dir.clone(),
                boundary: ports.boundary.clone(),
                sandbox: ports.sandbox.clone(),
                codex_sign_in_file,
                explicit_review,
                explicit_allow_api_key,
            }))
    } else {
        ports.fronts
    };
    let routed = {
        let mut emit_line = |line: &str| {
            if !is_machine_line(line) {
                emit(line);
                return;
            }
            let stem = &line[..line.len() - 1];
            let mut fields = probe_rows
                .as_ref()
                .map_or_else(String::new, |rows| format!(",\"hostProbe\":[{rows}]"));
            if one_vendor && line.contains("\"outcome\":\"committed\"") {
                use wefton_setup_rules::i18n::{SetupLanguage, one_vendor_review_notice};
                if let (Some(en), Some(zh)) = (
                    one_vendor_review_notice(SetupLanguage::En),
                    one_vendor_review_notice(SetupLanguage::ZhTw),
                ) {
                    fields.push_str(&format!(
                        ",\"oneVendorNoticeEn\":{},\"oneVendorNoticeZh\":{}",
                        json_quoted(&en),
                        json_quoted(&zh)
                    ));
                }
            }
            if let Some(rows) = &admission {
                let hint = if !rows.contains("\"ready\":true") || line.contains("\"exit\":0,") {
                    ""
                    // "Add --confirm" only when confirming is the sole
                    // remaining step; while answers are missing it points
                    // at the wrong next move (A4).
                } else if !confirm && line.contains("\"missing\":[\"confirm\"]") {
                    ",\"admissionPassed\":true,\"confirmHintCode\":\"add_confirm\",\"confirmMessageEn\":\"Admission passed; add --confirm to commit setup.\",\"confirmMessageZh\":\"準入通過，請加 --confirm 以提交設定。\""
                } else {
                    ",\"admissionPassed\":true,\"admissionMessageEn\":\"The runtime is admitted. The rest of setup is not finished; see missing.\",\"admissionMessageZh\":\"執行環境已通過核准。其餘設定尚未完成，請看 missing。\""
                };
                fields.push_str(&format!(",\"runtimeAdmission\":{rows}{hint}"));
            }
            let line = format!("{stem}{fields}}}");
            let spliced = splice_wsl_leader(&line, &wsl_leader);
            if confirm && cfg!(target_os = "linux") {
                if let Some(previous) = pending_machine.replace(spliced.into_owned()) {
                    emit(&previous);
                }
            } else {
                emit(&spliced);
            }
        };
        route_machine_front(
            &fronts,
            &args,
            &positionals,
            &ports.package,
            &input,
            &mut emit_line,
        )
    };
    let code = match routed {
        Ok(code) => code,
        Err(error) => {
            // What setup reported before it failed is never held back.
            if let Some(last) = pending_machine.take() {
                emit(&last);
            }
            return Err(error);
        }
    };
    let status = setup_exit_status(code);
    #[cfg(target_os = "linux")]
    let resume_unit_installed = if args.confirm
        && status == 0
        && !context.data_dir.as_os_str().is_empty()
        && context.data_dir.is_dir()
        && wefton_process::runner_unit::start_at_login_enabled(&context.data_dir)
    {
        match std::env::current_exe()
            .ok()
            .map(|exe| wefton_process::runner_unit::install_resume_unit(&exe, &context.data_dir))
        {
            Some(Ok(path)) => {
                if !terminal {
                    let _ = writeln!(
                        stderr,
                        "installed login resume unit: {} (disable with `wefton settings set runner.start_at_login false`) / 已安裝登入恢復單元：{}（可用 `wefton settings set runner.start_at_login false` 停用）",
                        path.display(),
                        path.display()
                    );
                    // The files above do nothing without a user manager to
                    // run them: say what that means.
                    if let Some(missing) = wefton_process::runner_unit::missing_user_manager() {
                        let _ = writeln!(
                            stderr,
                            "{}",
                            wefton_process::runner_unit::resume_unit_without_manager_line(&missing)
                        );
                    }
                }
                Some(path)
            }
            Some(Err(error)) => {
                let _ = writeln!(
                    stderr,
                    "warning: login resume setup did not finish: {} / 警告：登入恢復設定未完成：{}",
                    error.message, error.message
                );
                None
            }
            None => None,
        }
    } else {
        None
    };
    if let Some(last) = pending_machine.take() {
        #[cfg(target_os = "linux")]
        if let Some(path) = resume_unit_installed {
            let encoded = serde_json::to_string(&path.display().to_string()).unwrap_or_default();
            let stem = &last[..last.len() - 1];
            emit(&format!("{stem},\"runnerResumeUnit\":{encoded}}}"));
        } else {
            emit(&last);
        }
        #[cfg(not(target_os = "linux"))]
        emit(&last);
    }
    // The readiness screen below carries the missing key's next step; a
    // revocation says plainly that paid use is off and how to turn it on.
    #[cfg(target_os = "linux")]
    if args.confirm && status == 0 && answer_is_off(&input.answers) {
        if super::paid_models::untypeable(&context.data_dir) {
            use super::paid_models::{RENAME_DATA_DIR, RENAME_DATA_DIR_ZH};
            let _ = writeln!(
                stderr,
                "Paid use turned off for this folder. {RENAME_DATA_DIR} / 已關閉此資料夾的按量付費。{RENAME_DATA_DIR_ZH}"
            );
            return Ok(status);
        }
        let line = super::paid_models::setup_pi_line(&context.data_dir);
        let _ = writeln!(
            stderr,
            "paid use turned off for this folder; Pi turns stay refused until a person runs `{line}` and answers y. / 已關閉此資料夾的按量付費；在本人執行 `{line}` 並回答 y 之前，Pi 回合會被拒絕。",
        );
    }
    Ok(status)
}

fn is_machine_line(line: &str) -> bool {
    line.starts_with('{') && line.ends_with('}') && line.contains("\"front\":\"machine\"")
}

/// A machine line with the WSL leader block spliced in. Any other line,
/// and every line off WSL, comes back unchanged.
fn splice_wsl_leader<'a>(line: &'a str, leader: &Option<String>) -> Cow<'a, str> {
    match leader {
        Some(leader) if is_machine_line(line) => {
            let stem = &line[..line.len() - 1];
            Cow::Owned(format!("{stem},\"wslLeader\":{leader}}}"))
        }
        _ => Cow::Borrowed(line),
    }
}

/// Paste-ready Windows-side leader settings, in a real WSL2 distro
/// only: the distro name, the exact `wsl.exe` server command, and the
/// MCP config block to paste into the Windows agent. `None` anywhere
/// else, including containers under the WSL kernel (no distro signals:
/// the block names a distro, and there is none here).
#[cfg(target_os = "linux")]
pub(crate) fn wsl_leader_json() -> Option<String> {
    use wefton_isolation_backends::wsl::WslVersion;
    if wefton_isolation_backends::wsl::detect() != Some(WslVersion::V2)
        || !wefton_isolation_backends::wsl::distro_signals_present()
    {
        return None;
    }
    let distro = std::env::var("WSL_DISTRO_NAME").unwrap_or_else(|_| "<distro>".to_owned());
    Some(leader_json(&distro))
}

/// The leader block for a distro. Pure so tests pin the shape on any
/// machine. The block never carries the data dir, so identical setups
/// print identical bytes; a setup with a custom `--data-dir` appends it
/// to the printed command, as the hints say.
#[cfg(target_os = "linux")]
fn leader_json(distro: &str) -> String {
    let program = std::env::args_os()
        .next()
        .and_then(|arg| {
            let path = std::path::PathBuf::from(arg);
            if path.components().count() > 1 {
                if path.is_absolute() {
                    Some(path)
                } else {
                    std::env::current_dir().ok().map(|cwd| cwd.join(path))
                }
            } else {
                std::env::var_os("PATH").and_then(|paths| {
                    std::env::split_paths(&paths)
                        .map(|dir| dir.join(&path))
                        .find(|p| p.is_file())
                        .and_then(|p| {
                            if p.is_absolute() {
                                Some(p)
                            } else {
                                std::env::current_dir().ok().map(|cwd| cwd.join(p))
                            }
                        })
                })
            }
        })
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    leader_json_for(distro, &program)
}

#[cfg(target_os = "linux")]
fn leader_json_for(distro: &str, program: &str) -> String {
    let mcp_args = vec![
        "-d".to_owned(),
        distro.to_owned(),
        "--".to_owned(),
        program.to_owned(),
        "mcp".to_owned(),
    ];
    let mut command = vec!["wsl.exe".to_owned()];
    command.extend(mcp_args.clone());
    let quote = |value: &str| wefton_foundation::next_command::quote_powershell(value, true);
    let command_line = format!(
        "wsl.exe -d {} -- {} mcp",
        quote(distro),
        quote(&mcp_args[3])
    );
    serde_json::json!({
        "distro": distro,
        "command": command,
        "commandLine": command_line,
        "config": {"mcpServers": {"wefton": {"command": "wsl.exe", "args": mcp_args}}},
        "hintEn": "For the typed V1 leader tools, paste `config` into the MCP settings of the Windows-side agent, then call tools with Linux paths (/mnt/c/...); C:\\... spellings are translated when the drive is mounted. With a custom --data-dir, append `--data-dir <path>` to the command and args.",
        "hintZh": "若要使用負責人的 V1 具型別工具，請把 `config` 貼到 Windows 端 agent 的 MCP 設定，然後用 Linux 路徑（/mnt/c/...）呼叫工具；磁碟機有掛載時 C:\\...寫法會自動轉換。若 setup 用了自訂 --data-dir，請把它加到指令與 args 後面。",
    })
    .to_string()
}

#[cfg(test)]
#[path = "n01_setup_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "wire_setup_skills_tests.rs"]
mod wire_setup_skills_tests;

//! `wefton setup fetch`: download reviewed vendor CLIs into the data dir.
//!
//! Synchronous form: `setup fetch --runtime <id>[,<id>] [--json]
//! [--actor <actor>]`. Argument errors are detected before anything is
//! written for this subcommand. Per runtime the handler fetches the
//! reviewed artifact (verified, capped, atomically placed), then admits it
//! through the existing admission path, the same result as
//! `setup --runtime-binary <that executable>`.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wefton_artifacts::native_release::acquire::fetch::{
    FetchError, FetchOutcome, FetchReason, FetchRequest, TriedCandidate, WalkTarget,
    embedded_table_text, fetch_first_available, table_fetch_target, valid_runtime_id,
};
use wefton_contracts::runtime_list::document::ListDocument;
use wefton_contracts::runtime_list::refresh::{ListSource, PlannedFetch, plan_signed_install};
use wefton_contracts::runtime_list::resolve::{Target, compare_for};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::http::HttpPort;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::StatePorts;

use super::host_probe::{AdmissionPorts, run_admission_entry};
use super::readiness::{self, Need};
use super::runtime_fetch::RuntimeListInputs;
use super::runtime_isolated::IsolatedRuntimePort;
use super::runtime_settle::RuntimeOutcome;
use super::setup_attempts::{SetupAttempt, record_attempts};

/// Stable reason code for every `setup fetch` argument error.
pub const FETCH_USAGE_ERROR: &str = "fetch_usage_error";

/// The installed-binary fixture keeps signed vendor coordinates in the
/// planner and substitutes loopback only at the transfer boundary.
#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
pub(crate) struct SignedFetchFixture<'a>(pub &'a dyn HttpPort);

#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
fn signed_fetch_fixture_port() -> Option<u16> {
    std::env::var("WEFTON_TEST_SIGNED_FETCH_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port != 0)
}

#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
impl HttpPort for SignedFetchFixture<'_> {
    fn transfer_from_hosts(
        &self,
        request: &wefton_execution_ports::http::HttpTransferRequest,
        hosts: &[String],
        cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
        let port = signed_fetch_fixture_port();
        let source = reqwest::Url::parse(&request.source_ref).ok();
        let Some((port, source)) = port.zip(source).filter(|(_, source)| {
            source.scheme() == "https"
                && source
                    .host_str()
                    .is_some_and(|host| hosts.iter().any(|allowed| allowed == host))
        }) else {
            return self.0.transfer_from_hosts(request, hosts, cancellation);
        };
        let mut local = request.clone();
        local.source_ref = format!("http://127.0.0.1:{port}{}", source.path());
        if let Some(query) = source.query() {
            local.source_ref.push('?');
            local.source_ref.push_str(query);
        }
        local.declared_redirect_host = None;
        let mut result =
            self.0
                .transfer_from_hosts(&local, &[format!("127.0.0.1:{port}")], cancellation)?;
        result.source_ref = request.source_ref.clone();
        Ok(result)
    }

    fn transfer(
        &self,
        request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
        self.0.transfer(request)
    }
}

/// Apply the shared loopback fixture at the updater's transfer boundary.
#[cfg(target_os = "linux")]
pub(crate) fn fetch_wefton_release_asset(
    request: &wefton_execution_ports::http::HttpTransferRequest,
) -> Result<wefton_execution_ports::http::HttpTransferResult, WeftonError> {
    use wefton_artifacts::http_transfer::HttpAdapter;

    #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
    if signed_fetch_fixture_port().is_some() {
        return SignedFetchFixture(&HttpAdapter).transfer_from_hosts(
            request,
            &["github.com".into()],
            None,
        );
    }
    HttpAdapter.wefton_release_asset(request)
}

/// Parsed `setup fetch` arguments. Pure data; parsing never touches the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchPlan {
    pub runtime_ids: Vec<String>,
    pub json: bool,
    pub actor: Option<String>,
}

/// Everything the handler needs. The installed entries on both platforms build
/// this from production ports; tests build it with fixture ports and a
/// fixture table (data only: the code path is the production one).
pub struct SetupFetchInputs<'a> {
    /// Words starting at `fetch` (`argv[0] == "fetch"`); callers strip the
    /// global `--data-dir` pair before calling.
    pub argv: &'a [String],
    pub data_dir: &'a Path,
    /// Reviewed-table text; the installed entry passes the embedded table.
    pub table_text: &'a str,
    /// Fallback actor when `--actor` is absent (installed: `human:<user>`).
    pub actor: Option<&'a str>,
    /// Records the host sandbox backend for version probes when nothing is
    /// recorded yet (installed: the real recorder; tests inject a fake).
    /// Returns true when a record now exists; failures fall through to the
    /// unprobed port exactly as if no backend existed.
    pub ensure_sandbox: Arc<dyn Fn(&Path) -> bool + Send + Sync>,
    pub state: &'a dyn StatePorts,
    pub clock: &'a dyn ClockPort,
    pub http: &'a dyn HttpPort,
    pub isolated: Arc<dyn IsolatedRuntimePort>,
    pub list: RuntimeListInputs,
    pub registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    pub data_dir_identity: String,
    pub timeout: Duration,
    pub windows_rules: bool,
    pub out: &'a mut dyn Write,
}

fn refuse(message: &str) -> WeftonError {
    let mut error = wefton_error(
        ErrorCode::InvalidInput,
        message,
        &Default::default(),
        &wefton_foundation::redact::held_value_registry(),
    );
    error.details.insert(
        "reason".to_owned(),
        JsonValue::String(FETCH_USAGE_ERROR.to_owned()),
    );
    error
}

fn flag_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    rest: &mut std::slice::Iter<'a, String>,
) -> Result<&'a str, WeftonError> {
    match inline {
        Some(value) => Some(value),
        None => rest.next().map(String::as_str),
    }
    // The next option is not this one's value.
    .filter(|value| !value.is_empty() && !value.starts_with("--"))
    .ok_or_else(|| refuse(&format!("{flag} needs a value / {flag} 需要一個值")))
}

/// Parses `fetch` arguments without touching the disk, so callers validate
/// before creating the data dir.
pub fn parse_fetch_args(argv: &[String]) -> Result<FetchPlan, WeftonError> {
    parse_fetch_mode(argv).map(|(plan, _)| plan)
}

pub(crate) struct ValidatedFetch {
    plan: FetchPlan,
    pub(crate) check: bool,
    consent: Option<super::paid_models::PaidConsent>,
}

pub(crate) fn validate_fetch_request(
    argv: &[String],
    data_dir: &Path,
) -> Result<ValidatedFetch, WeftonError> {
    let (plan, check) = parse_fetch_mode(argv)?;
    let stored = super::paid_models::stored_consent(data_dir);
    // Inspection asks nothing and refuses nothing: it reads, never grants.
    let consent = if check {
        stored
    } else {
        check_pi_consent(&plan, data_dir, stored)?
    };
    Ok(ValidatedFetch {
        plan,
        check,
        consent,
    })
}

fn check_pi_consent(
    plan: &FetchPlan,
    data_dir: &Path,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<Option<super::paid_models::PaidConsent>, WeftonError> {
    use super::paid_models::runtime_allowed;
    if plan.runtime_ids.iter().any(|runtime| {
        let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
        !runtime_allowed(&id, consent)
    }) {
        match super::paid_models::ask_pi_terminal(plan.actor.as_deref(), false) {
            Some(true) => {
                super::paid_models::store_consent_answer(data_dir, true)?;
                return Ok(Some(super::paid_models::grant_terminal()));
            }
            Some(false) => return Err(super::paid_models::pi_refusal()),
            None => {}
        }
        return Err(super::paid_models::pi_consent_error(data_dir));
    }
    Ok(consent)
}

fn parse_fetch_mode(argv: &[String]) -> Result<(FetchPlan, bool), WeftonError> {
    if argv.first().map(String::as_str) != Some("fetch") {
        return Err(refuse("not a fetch request / 不是擷取請求"));
    }
    let mut runtime: Option<String> = None;
    let mut json = false;
    let mut check = false;
    let mut saw_download_flag = false;
    let mut saw_unknown = false;
    let mut actor: Option<String> = None;
    let mut rest = argv[1..].iter();
    while let Some(word) = rest.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (word.as_str(), None),
        };
        match flag {
            "--runtime" => {
                if runtime.is_some() {
                    return Err(refuse("--runtime takes one value / --runtime 只接受一個值"));
                }
                runtime = Some(flag_value(flag, inline, &mut rest)?.to_owned());
            }
            "--json" if inline.is_some() => {
                return Err(refuse("--json takes no value / --json 不接受值"));
            }
            "--json" => {
                if json {
                    return Err(refuse("--json takes one value / --json 只接受一個值"));
                }
                json = true;
            }
            "--check" if inline.is_some() => {
                return Err(refuse("--check takes no value / --check 不接受值"));
            }
            "--check" => {
                if check {
                    return Err(refuse("--check takes one value / --check 只接受一個值"));
                }
                check = true;
            }
            "--actor" => {
                if actor.is_some() {
                    return Err(refuse("--actor takes one value / --actor 只接受一個值"));
                }
                actor = Some(flag_value(flag, inline, &mut rest)?.to_owned());
            }
            "--download" | "--apply" | "--force" => {
                saw_download_flag = true;
            }
            _ if !word.starts_with('-') => {
                return Err(refuse(
                    "setup fetch takes no positional arguments / setup fetch 不接受位置參數",
                ));
            }
            _ => {
                saw_unknown = true;
            }
        }
    }
    if check && saw_download_flag {
        return Err(refuse(
            "--check cannot be used with download flags / --check 不能與下載旗標一起使用",
        ));
    }
    if saw_download_flag || saw_unknown {
        return Err(refuse("unknown setup fetch flag / 未知的 setup fetch 旗標"));
    }
    if check && actor.is_some() {
        return Err(refuse(
            "--check cannot be used with --actor / --check 不能與 --actor 一起使用",
        ));
    }
    let ids = match runtime {
        Some(runtime) => {
            let mut ids = Vec::new();
            for part in runtime.split(',') {
                let id = part.trim();
                if id.is_empty() {
                    return Err(refuse(
                        "--runtime needs non-empty ids / --runtime 需要非空的編號",
                    ));
                }
                // A path- or secret-shaped id is an argument error, refused
                // here before any output line or write can echo it. The message names
                // the rule, never the id.
                if !valid_runtime_id(id) {
                    return Err(refuse(
                        "--runtime ids use letters, digits and ._-+ only (at most 64 chars) / --runtime 編號只能用英數字與 ._-+（至多 64 個字元）",
                    ));
                }
                let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(id);
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        }
        None if check => Vec::new(),
        None => {
            return Err(refuse(
                "setup fetch needs --runtime <id>[,<id>] / setup fetch 需要 --runtime <id>[,<id>]",
            ));
        }
    };
    Ok((
        FetchPlan {
            runtime_ids: ids,
            json,
            actor,
        },
        check,
    ))
}

fn json_quoted(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

/// Table text the installed `setup fetch` entries fetch from: the embedded
/// reviewed table, except that debug builds honor WEFTON_TEST_FETCH_TABLE
/// (a path to a table file) so the installed-entry acceptance tests can
/// drive the real dispatch against a loopback fixture server with no
/// internet. Release builds never read it. The file is capped at
/// 1 MiB and any read failure refuses before any write; verification,
/// admission and every other behavior are unchanged, so the override swaps
/// table data only. Rule-3 justification: the brief requires installed-entry
/// tests with a fixture server and forbids the internet, which is
/// unsatisfiable through the embedded (internet-hosted) table otherwise;
/// this is narrower than the existing production WEFTON_RUNTIME_LIST_URL
/// override and is compiled out of release builds.
pub(crate) fn installed_fetch_table_text() -> Result<std::borrow::Cow<'static, str>, WeftonError> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("WEFTON_TEST_FETCH_TABLE")
        .filter(|value| !value.is_empty() && value != LOOPBACK_ONLY)
    {
        return read_table_override(std::path::Path::new(&path)).map(std::borrow::Cow::Owned);
    }
    Ok(std::borrow::Cow::Borrowed(
        wefton_artifacts::native_release::acquire::fetch::embedded_table_text(),
    ))
}

/// Every test command names this instead of a table of its own.
#[cfg(debug_assertions)]
const LOOPBACK_ONLY: &str = "loopback-only";

/// Dead loopback prefix every test download address uses under the
/// guard: this machine, a port where nothing listens.
#[cfg(debug_assertions)]
const LOOPBACK_DEAD: &str = "http://127.0.0.1:9/";

/// The loopback-only test guard: no test reaches a real download
/// address; one that downloads names its own table (and, for signed
/// rows, its own fetch server).
#[cfg(debug_assertions)]
pub(super) fn loopback_only() -> bool {
    std::env::var_os("WEFTON_TEST_FETCH_TABLE").is_some_and(|value| value == LOOPBACK_ONLY)
}

/// One download address, looped back under the test guard. Table text
/// and signed specs both pass through this rule before any transfer:
/// one place gives the addresses to the download, so a test that
/// forgets its own table or list fails instead of reaching a real
/// address.
pub(super) fn download_address(url: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(debug_assertions)]
    if loopback_only()
        && let Some(rest) = url.strip_prefix("https://")
    {
        return std::borrow::Cow::Owned(format!("{LOOPBACK_DEAD}{rest}"));
    }
    std::borrow::Cow::Borrowed(url)
}

/// One signed candidate's addresses, looped back under the test
/// guard: the url and the host it is allowed from, together, so no
/// real address survives in the spec the walk downloads. Both the
/// first-install walk and the update path pass their specs through
/// here: one place gives the addresses to the download.
pub(crate) fn download_spec(mut spec: PlannedFetch) -> PlannedFetch {
    let url = download_address(&spec.url).into_owned();
    if url != spec.url {
        spec.host = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("127.0.0.1")
            .to_owned();
        spec.url = url;
        spec.redirect_host = None;
    }
    spec
}

/// The table a download reads. Under [`LOOPBACK_ONLY`] (debug builds) every address is on this
/// machine, on a port where nothing listens, so a test that forgets its own table fails instead
/// of reaching a real address. Reports keep reading the reviewed table as it is.
pub(super) fn download_table(text: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(debug_assertions)]
    if loopback_only() {
        // Rewrite decoded URLs (including escaped slashes) and remove
        // the second destination a redirect could otherwise reach.
        let Ok(mut rows) = serde_json::from_str::<Vec<serde_json::Value>>(text) else {
            return std::borrow::Cow::Borrowed("[]");
        };
        for row in &mut rows {
            if let Some(fields) = row.as_object_mut() {
                fields.remove("redirect_host");
            }
            if let Some(artifacts) = row
                .get_mut("artifacts")
                .and_then(serde_json::Value::as_array_mut)
            {
                for artifact in artifacts {
                    if let Some(url) = artifact["url"].as_str() {
                        artifact["url"] = download_address(url).as_ref().into();
                    }
                }
            }
        }
        return std::borrow::Cow::Owned(serde_json::Value::Array(rows).to_string());
    }
    std::borrow::Cow::Borrowed(text)
}

/// Stable reason when the debug-only fetch-table override cannot be read.
#[cfg(debug_assertions)]
pub(crate) const FETCH_TABLE_UNREADABLE: &str = "fetch_table_unreadable";

#[cfg(debug_assertions)]
fn read_table_override(path: &std::path::Path) -> Result<String, WeftonError> {
    const LIMIT: u64 = 1 << 20;
    // Static bilingual diagnostic: the override path comes from the
    // environment and may carry a secret, so it is never echoed.
    let failed = || WeftonError {
        code: ErrorCode::IoError,
        message: "cannot read the fetch table override / 無法讀取擷取表格覆寫".to_owned(),
        details: [(
            "reason".to_owned(),
            JsonValue::String(FETCH_TABLE_UNREADABLE.to_owned()),
        )]
        .into(),
    };
    // A checked regular-file read with a bounded open and read: a fifo,
    // device, socket or substituted link is refused instead of blocking the
    // check (including the maintenance dry-run path, which shares this).
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(path, LIMIT)
        .map_err(|_| failed())?;
    String::from_utf8(bytes).map_err(|_| failed())
}

/// The setup-family refusal line for argument errors (same shape as the
/// `setup` machine front).
pub fn emit_fetch_refusal(out: &mut dyn Write, error: &WeftonError) -> Result<(), WeftonError> {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(value)) => value.clone(),
        _ => FETCH_USAGE_ERROR.to_owned(),
    };
    let line = format!(
        "{{\"front\":\"machine\",\"outcome\":\"invalid\",\"exit\":2,\"reason\":{},\"error\":{}}}",
        json_quoted(&reason),
        json_quoted(&error.message),
    );
    writeln!(
        out,
        "{}",
        crate::refusal_shape::extend(line, &reason, &error.message)
    )
    .map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })
}

fn detail(error: &WeftonError, key: &str) -> String {
    match error.details.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

fn emit_row(out: &mut dyn Write, row: &serde_json::Value) -> Result<(), WeftonError> {
    writeln!(out, "{row}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })
}

fn emit_line(out: &mut dyn Write, en: String, zh: String) -> Result<(), WeftonError> {
    writeln!(
        out,
        "{}",
        wefton_cli::ui_text::pick_lang(wefton_cli::ui_text::lang(), &en, &zh)
    )
    .map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })
}

/// Only a successful acquisition (including a reverified cache hit) can
/// supply this evidence. A receipt read from disk alone is insufficient.
pub(crate) fn fetch_evidence(outcome: &FetchOutcome) -> Option<super::host_admission::FetchedCopy> {
    Some(super::host_admission::FetchedCopy {
        runtime: outcome.runtime_id.clone(),
        version: outcome.version.clone(),
        kind: super::runtime_staged::policy_kind(&outcome.runtime_id)?,
        sri: outcome.sri.clone(),
        url: outcome.url.clone(),
    })
}

/// First use has already chosen a signed or built-in row. Check that row
/// against the host probe's effective list before announcing a transfer.
pub(crate) fn fetch_newest_provable(
    table_text: &str,
    signed: Option<&PlannedFetch>,
    request: &FetchRequest<'_>,
    http: &dyn HttpPort,
    list: &ListDocument,
    mut announce: impl FnMut() -> std::io::Result<()>,
    consent: Option<super::paid_models::PaidConsent>,
) -> Result<FetchOutcome, FetchError> {
    let id = request.runtime_id;
    // Without consent in hand, pi is never fetched, unpacked or placed.
    if !super::paid_models::runtime_allowed(id, consent) {
        return Err(FetchError::denied(
            id,
            super::paid_models::PI_CONSENT_MESSAGE.to_owned(),
        ));
    }
    let target = Target {
        runtime_id: id,
        os: request.os,
        arch: request.arch,
    };
    let table = download_table(table_text);
    let table = table_fetch_target(&table, id, target.os, target.arch);
    let signed = signed.cloned().map(download_spec);
    let row = match (&signed, &table) {
        (Some(spec), _) => WalkTarget::Signed(spec),
        (_, Some(row)) => WalkTarget::Table(row),
        _ => {
            return Err(FetchError::denied(
                id,
                "No reviewed download is available.".into(),
            ));
        }
    };
    if wefton_contracts::runtime_list::resolve::pre_download_refusal(list, &target, row.version())
        .is_some()
    {
        return Err(FetchError::denied(
            id,
            "The release is not approved for this platform.".into(),
        ));
    }
    #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
    let http = &SignedFetchFixture(http);
    fetch_first_available(&[row], request, http, |_| announce()).0
}

/// A fetch the network refused: the origin is down, the proxy blocks it, or
/// the deadline passed. Bytes that arrived but failed verification are not
/// this: they name their own reason.
pub(crate) fn fetch_unreachable(error: &FetchError) -> bool {
    matches!(
        error.reason,
        FetchReason::Offline | FetchReason::HostRefused | FetchReason::DeadlineExpired
    )
}

fn attempt_at(clock: &dyn ClockPort) -> u64 {
    clock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|ago| ago.as_secs())
        .unwrap_or(0)
}

pub(crate) fn fetch_exclusion(
    data_dir: &Path,
) -> Option<std::sync::Arc<dyn wefton_artifacts::native_lease::InstallExclusion>> {
    #[cfg(target_os = "linux")]
    {
        Some(super::install_exclusion::data_dir_exclusion(
            data_dir.to_path_buf(),
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = data_dir;
        None
    }
}

/// The true sentence for a fetch refused by a running install, or by a
/// file system without OFD locks: which program is in use and the fetch
/// to run again. Other errors convert as before.
fn fetch_refusal_sentence(error: &FetchError) -> Option<WeftonError> {
    let command = readiness::decide(Need::Missing(error.runtime_id.clone()), None).command;
    match error.reason {
        FetchReason::InstallBusy => {
            let install = error.extract_detail.clone().unwrap_or_default();
            Some(wefton_host_state::run_locks::install_busy_sentence(
                &error.runtime_id,
                &install,
                wefton_host_state::run_locks::BusySide::ExclusiveTaker,
                &command,
            ))
        }
        FetchReason::InstallLockUnsupported => Some(
            wefton_host_state::run_locks::lock_unsupported_sentence(&command),
        ),
        _ => None,
    }
}

fn failure_row(error: &FetchError) -> serde_json::Value {
    let converted =
        fetch_refusal_sentence(error).unwrap_or_else(|| error.clone().into_wefton_error());
    // The row carries the sanitized id the conversion kept (it holds
    // "invalid" for anything failing the safe-name rule), never the raw id.
    // A refusal without its own id falls back to the fetch's own id.
    let safe_id = detail(&converted, "runtime_id");
    let safe_id = if safe_id.is_empty() {
        if wefton_artifacts::native_release::acquire::fetch::valid_runtime_id(&error.runtime_id) {
            error.runtime_id.clone()
        } else {
            "invalid".to_owned()
        }
    } else {
        safe_id
    };
    let mut row = serde_json::json!({
        "runtime_id": safe_id,
        "ok": false,
        "reason": detail(&converted, "reason"),
        "message": converted.message,
        "message_zh_tw": detail(&converted, "message_zh_tw"),
        "manual_step": detail(&converted, "manual_step"),
        "manual_step_zh_tw": detail(&converted, "manual_step_zh_tw"),
    });
    if let Some(JsonValue::String(detail)) = converted.details.get("extract_detail")
        && let Some(object) = row.as_object_mut()
    {
        object.insert(
            "extract_detail".to_owned(),
            serde_json::Value::String(detail.clone()),
        );
    }
    row
}

/// Whether setup offers `id` at all: a row of the runtime list, a reviewed entry of the
/// registry or a trust policy for this platform, and no denial of the whole runtime.
fn offered(list: &super::runtime_fetch::LoadedList, ports: &AdmissionPorts, id: &str) -> bool {
    use wefton_contracts::runtime_list::merge::is_policy_only;
    let merged = &list.merged;
    let denied = merged.deny.iter().any(|deny| {
        deny.runtime_id == id && deny.version.is_none() && deny.executable_sha256.is_none()
    });
    id != super::host_probe::RETIRED_RUNTIME_ID
        && !denied
        && (merged.clis.iter().any(|block| {
            block.runtime_id == id
                && !is_policy_only(merged, block)
                && block.versions.iter().any(|version| {
                    version.platforms.iter().any(|platform| {
                        platform.os == ports.list.os && platform.arch == ports.list.arch
                    })
                })
        }) || ports.registry.iter().any(|entry| {
            // A registry row offers the runtime only on its own
            // platform and only with a real hash; an empty-hash
            // placeholder row offers nothing.
            entry.runtime_id == id
                && entry.os == ports.list.os
                && entry.arch == ports.list.arch
                && !entry.binary_hash.is_empty()
        }) || merged
            .policy_platform(id, ports.list.os, ports.list.arch)
            .is_some())
}

/// Whether the download table names `id`.
fn has_row(table_text: &str, id: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(table_text)
        .ok()
        .and_then(|rows| {
            rows.as_array()
                .map(|rows| rows.iter().any(|row| row["runtime_id"] == id))
        })
        .unwrap_or(false)
}

/// Fetches every requested runtime and admits each placed executable. Returns
/// 0 when every runtime fetched and admitted, 1 when any failed, 2 on a usage
/// error (with the refusal line already emitted).
pub fn run_setup_fetch(inputs: SetupFetchInputs<'_>) -> Result<i32, WeftonError> {
    let validated = match validate_fetch_request(inputs.argv, inputs.data_dir) {
        Ok(validated) => validated,
        Err(error) => {
            emit_fetch_refusal(inputs.out, &error)?;
            return Ok(2);
        }
    };
    run_setup_fetch_in(inputs, None, validated).map(|(status, _)| status)
}

pub(crate) fn run_setup_fetch_in(
    inputs: SetupFetchInputs<'_>,
    context: Option<&wefton_feature_ports::commands::GlobalContext>,
    validated: ValidatedFetch,
) -> Result<(i32, Vec<RuntimeOutcome>), WeftonError> {
    let SetupFetchInputs {
        argv: _,
        data_dir,
        table_text,
        actor,
        ensure_sandbox,
        state,
        clock,
        http,
        isolated,
        list,
        registry,
        data_dir_identity,
        timeout,
        windows_rules,
        out,
    } = inputs;
    let ValidatedFetch {
        plan,
        check,
        consent,
    } = validated;
    if check {
        return run_fetch_check(&plan, data_dir, table_text, state.filesystem(), &list, out)
            .map(|status| (status, Vec::new()));
    }
    // Downloads read the loopback table; the check above kept the
    // reviewed text. Every address below is on this machine when the
    // test default names no table of its own.
    let rewritten = download_table(table_text);
    let table_text: &str = &rewritten;
    // The data dir is born private; parents keep normal permissions. The
    // installed entries already ensured it before opening state; this covers
    // direct callers. A failure here is a global IO error, not a row.
    wefton_host_state::data_root::create_data_root(data_dir).map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "cannot prepare data dir {}: {}",
            data_dir.display(),
            error.message
        ),
        details: Default::default(),
    })?;
    // The version probe below needs a recorded sandbox backend; on a fresh
    // data dir nothing recorded one yet, and without it every admission
    // fails version_unreadable. The installed entries already recorded
    // before building their port; this covers direct callers the same way
    // the data root above is covered. A missing backend simply leaves the
    // unprobed port in place, exactly as before.
    let _ = (ensure_sandbox)(data_dir);
    let actor = plan.actor.as_deref().or(actor);
    let admission = AdmissionPorts {
        expected_version: None,
        isolated,
        list,
        registry,
        manifests: None,
        data_dir_identity,
        timeout,
        windows_rules,
    };
    // The newest valid signed list (fetched and stored), not the cached
    // one: a first install must see versions the vendor published or
    // removed since this build.
    let snapshot = super::runtime_fetch::refresh_list_at(&admission.list, state, clock.now());
    let inventory = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .map_err(|error| super::setup_fetch_ports::registry_read_error(&error))?;
    let ready = super::setup_fetch_ports::admitted_entries(&inventory);
    // The embedded fallback reads the same guarded table: under the
    // loopback-only guard a missing row fails instead of reaching a
    // real address.
    let embedded_fallback = download_table(embedded_table_text());
    // One outcome per requested id; the exit code settles by the one
    // shared rule (see runtime_settle): every requested id is named.
    let mut outcomes: Vec<RuntimeOutcome> = Vec::new();
    // A run can place several programs. Keep the first outstanding
    // step in request order and print it once, after the last receipt.
    let mut pending: Option<readiness::Readiness> = None;
    for id in &plan.runtime_ids {
        let mut finish = |out: &mut dyn Write, mut row: serde_json::Value, need: Need| {
            let answer = match context {
                Some(context) => readiness::assess(context, Some(need)),
                None => readiness::decide(need, actor),
            };
            if plan.json {
                row["next"] = answer.command.clone().into();
                if row["ok"] == false {
                    row["manual_step"] = answer.command.clone().into();
                    row["manual_step_zh_tw"] = if super::paid_models::untypeable(data_dir) {
                        super::paid_models::RENAME_DATA_DIR_ZH.into()
                    } else {
                        answer.command.into()
                    };
                }
                emit_row(out, &row)
            } else {
                if let (Some(en), Some(zh)) =
                    (row["message"].as_str(), row["message_zh_tw"].as_str())
                {
                    emit_line(out, en.into(), zh.into())?;
                }
                if pending
                    .as_ref()
                    .is_none_or(|step| matches!(step.state, Need::Ready | Need::Project))
                {
                    pending = Some(answer);
                }
                Ok(())
            }
        };
        let after_admission = || {
            #[cfg(target_os = "linux")]
            let signed = super::platform_check::runtime_login_present(data_dir, id)
                || (super::n01_status::runs_on_own_key(id)
                    && !crate::api_route_command::pi_route_rows(data_dir).is_empty());
            #[cfg(not(target_os = "linux"))]
            let signed = false;
            readiness::vendor_step(
                id,
                true,
                true,
                signed,
                data_dir.join("context.json").is_file(),
            )
        };
        let mut refuse_before = |out: &mut dyn Write, reason: &str, version: &str| {
            use wefton_contracts::runtime_list::{
                LIST_EXPIRED, LIST_REJECTED, VERSION_DOWNGRADE, VERSION_REVOKED,
            };
            let (en, zh) = match reason {
                LIST_EXPIRED | LIST_REJECTED => (
                    "needs a current verified release list. Connect to the network",
                    "需要有效的已驗證版本清單，請先連線",
                ),
                VERSION_DOWNGRADE => ("is below the minimum version", "低於最低版本要求"),
                VERSION_REVOKED => ("is a version the release list denies", "已遭版本清單拒絕"),
                _ => ("is not offered on this platform", "不支援此平台"),
            };
            let name = format!("{id} {version}");
            let name = name.trim();
            let reason = if reason == VERSION_REVOKED {
                FetchReason::Denied.code()
            } else {
                reason
            };
            let (en, zh) = super::setup_attempts::with_path_hint(
                data_dir,
                id,
                &format!("{name} {en}. Nothing was downloaded."),
                &format!("{name} {zh}，沒有下載任何檔案。"),
            );
            finish(
                out,
                serde_json::json!({"runtime_id":id,"ok":false,"reason":reason,
                "message":en, "message_zh_tw":zh}),
                Need::Refresh(id.clone()),
            )
        };
        if let Err(error) = snapshot.current(clock.now()) {
            outcomes.push(RuntimeOutcome::failed(id, Some(error.reason), None));
            refuse_before(out, error.reason, "")?;
            continue;
        }
        if has_row(table_text, id) && !offered(&snapshot, &admission, id) {
            outcomes.push(RuntimeOutcome::failed(
                id,
                Some("runtime_not_offered"),
                None,
            ));
            refuse_before(out, "runtime_not_offered", "")?;
            continue;
        }
        let target = Target {
            runtime_id: id,
            os: admission.list.os,
            arch: admission.list.arch,
        };
        // Candidates in this order: rows of the newest valid signed list
        // for this runtime and platform, newest version first, admitted,
        // not denied, with a download location (of several rows of one
        // version the head of the replaces chain); then the version of
        // the built-in table, unless the list denies it. The walk takes
        // the update path's checks (signature of the list, deny list,
        // compiled host policy, size, archive digest, executable digest);
        // a first install takes signed rows only and needs no second look
        // of the client, and a version known only from a look of the
        // client is never a first install. The candidates come from the
        // document the refresh above verified with the update path's keys;
        // a floor fallback or a rejected list contributes nothing.
        let signed_doc = (!matches!(snapshot.source, ListSource::Floor | ListSource::Rejected))
            .then_some(&snapshot.merged);
        let attempts = signed_doc
            .map(|document| {
                plan_signed_install(document, &target, &super::runtime_install::has_codec)
            })
            .unwrap_or_default();
        let newest_signed = attempts.first().map(|(version, _)| version.clone());
        let mut specs: Vec<PlannedFetch> = Vec::new();
        let mut skipped: Vec<(String, SkipCause)> = Vec::new();
        for (version, plan) in &attempts {
            match plan {
                Ok(plan) => match plan.fetch_spec() {
                    Some(spec) => specs.push(download_spec(spec)),
                    None => skipped.push((version.clone(), SkipCause::NoDownload)),
                },
                Err(_) => skipped.push((
                    version.clone(),
                    skip_cause(
                        signed_doc,
                        id,
                        version,
                        admission.list.os,
                        admission.list.arch,
                    ),
                )),
            }
        }
        let table_target =
            table_fetch_target(table_text, id, admission.list.os, admission.list.arch).or_else(
                || {
                    table_fetch_target(
                        &embedded_fallback,
                        id,
                        admission.list.os,
                        admission.list.arch,
                    )
                },
            );
        let mut targets: Vec<WalkTarget<'_>> = specs.iter().map(WalkTarget::Signed).collect();
        if let Some(table) = &table_target {
            let signed_replacement = signed_doc
                .and_then(|document| document.block(id))
                .and_then(|block| block.row(table.version(), target.os, target.arch))
                .is_some_and(|row| row.replaces.is_some());
            if !signed_replacement
                && !specs
                    .iter()
                    .any(|spec| compare_for(id, &spec.version, table.version()).is_eq())
            {
                targets.push(WalkTarget::Table(table));
            }
        }
        if let Some(installed) = ready.iter().find(|entry| entry.id == *id)
            && wefton_contracts::runtime_list::resolve::check_release(
                &snapshot.merged,
                &target,
                &installed.plugin_version,
                &installed.digest,
            )
            .is_ok()
        {
            let current = &installed.plugin_version;
            let newest = targets
                .iter()
                .map(WalkTarget::version)
                .chain(newest_signed.as_deref())
                .max_by(|a, b| compare_for(id, a, b));
            if let Some(older) = newest.filter(|version| compare_for(id, version, current).is_lt())
            {
                let message = format!(
                    "{id} {current} stays installed because the newest available release, {older}, is older."
                );
                let message_zh =
                    format!("{id} {current} 保持安裝，因為最新可用版本 {older} 較舊。");
                finish(
                    out,
                    serde_json::json!({
                        "runtime_id": id, "ok": true, "version": current,
                        "already_present": true, "bytes": 0, "admitted": true,
                        "executable": installed.path, "note": message, "note_zh_tw": message_zh,
                        "message":message,"message_zh_tw":message_zh,
                    }),
                    after_admission(),
                )?;
                outcomes.push(RuntimeOutcome::ready(id));
                continue;
            }
            targets.retain(|candidate| !compare_for(id, candidate.version(), current).is_lt());
        }
        // Admission's version rule, asked before any download: a
        // candidate admission would refuse for its version is never
        // downloaded. Signed candidates passed the same rule when
        // planned; every candidate is asked here, table rows included.
        let mut pre_refusal: Option<(wefton_contracts::runtime_list::resolve::Refusal, String)> =
            None;
        targets.retain(|candidate| {
            match wefton_contracts::runtime_list::resolve::pre_download_refusal(
                &snapshot.merged,
                &target,
                candidate.version(),
            ) {
                Some(refusal) => {
                    pre_refusal.get_or_insert_with(|| (refusal, candidate.version().to_owned()));
                    false
                }
                None => true,
            }
        });
        if targets.is_empty()
            && let Some((refusal, refused_version)) = pre_refusal.take()
        {
            outcomes.push(RuntimeOutcome::failed(id, Some(refusal.reason), None));
            refuse_before(out, refusal.reason, &refused_version)?;
            continue;
        }
        let request = FetchRequest {
            runtime_id: id,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            data_dir,
            deadline: Duration::from_millis(wefton_artifacts::native_release::phase_bound_ms(
                wefton_artifacts::native_release::AcquisitionPhase::Download,
            )),
            exclusion: fetch_exclusion(data_dir),
        };
        // The eligible version has no reviewed download and no older
        // fallback is in the walk: refuse before any transfer, and name
        // the local way in. When a fallback exists the walk below takes
        // it and notes the eligible version instead (the
        // stale-download refusal yields to the install table when a
        // fallback exists).
        if targets.is_empty()
            && let Some((target, en, zh)) =
                super::runtime_updates::local_only(&snapshot, &admission.list, table_text, id)
        {
            outcomes.push(RuntimeOutcome::failed(
                id,
                Some("reviewed_download_unavailable"),
                None,
            ));
            let (en, zh) = super::setup_attempts::with_path_hint(data_dir, id, &en, &zh);
            finish(
                out,
                serde_json::json!({
                    "runtime_id":id,"ok":false,"target":target,"reason":"reviewed_download_unavailable",
                    "message":en, "message_zh_tw":zh
                }),
                Need::Refresh(id.clone()),
            )?;
            continue;
        }
        let (raw, tried) = fetch_first_available(&targets, &request, http, |target| {
            let version = target.version();
            let limit = target.max_bytes();
            let source = target.url();
            let exact = specs
                .iter()
                .any(|spec| spec.url == source && spec.version == version);
            let (en, zh) = if exact {
                (format!("{limit} bytes"), format!("{limit} 位元組"))
            } else {
                (
                    format!("up to {limit} bytes"),
                    format!("至多 {limit} 位元組"),
                )
            };
            let mut stderr = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
            let destination: &mut dyn Write = if plan.json { &mut stderr } else { out };
            writeln!(
                destination,
                "{}",
                wefton_cli::ui_text::pick(
                    &format!(
                        "downloading {id} {version} ({en}) from {source}. Allow about 60 to 565 MB per vendor. Your own programs are left alone."
                    ),
                    &format!(
                        "正在下載 {id} {version}（{zh}），來自 {source}。每家廠商約需下載 60 至 565 MB，您原有的程式不會被更動。"
                    ),
                )
            )?;
            destination.flush()
        });
        let outcome = match raw {
            Ok(outcome) => {
                record_attempts(
                    data_dir,
                    id,
                    &[SetupAttempt {
                        at: attempt_at(clock),
                        kind: "fetch".to_owned(),
                        version: outcome.version.clone(),
                        address: outcome.url.clone(),
                        outcome: "ok".to_owned(),
                    }],
                );
                outcome
            }
            Err(error) => {
                outcomes.push(RuntimeOutcome::failed(id, Some("fetch_failed"), None));
                // Which candidate the run tried last: the walk's newest
                // first, else the passed table's, else the packed table's.
                let (version, url) = tried
                    .last()
                    .map(|tried| (tried.version.clone(), tried.url.clone()))
                    .or_else(|| {
                        table_target
                            .as_ref()
                            .map(|target| (target.version().to_owned(), target.url().to_owned()))
                    })
                    .unwrap_or(("<table>".to_owned(), "<version>".to_owned()));
                if fetch_unreachable(&error) {
                    record_attempts(
                        data_dir,
                        id,
                        &[SetupAttempt {
                            at: attempt_at(clock),
                            kind: "fetch".to_owned(),
                            version: version.clone(),
                            address: url.clone(),
                            outcome: "unreachable".to_owned(),
                        }],
                    );
                    if !plan.json && plan.runtime_ids.len() == 1 && !readiness::terminal(false) {
                        let mut fetched = readiness::decide(Need::Missing(id.clone()), actor);
                        if let Some(ctx) = context {
                            fetched = fetched.in_context(ctx);
                        }
                        let fetch = fetched.command;
                        let (en, zh) = super::setup_attempts::setup_failure_sentence(
                            data_dir, id, &version, &url, &fetch,
                        );
                        emit_line(out, en, zh)?;
                        continue;
                    }
                }
                let mut row = failure_row(&error);
                if !plan.json {
                    row["message"] =
                        format!("{id} {version}: {}", error.reason.message_en()).into();
                    row["message_zh_tw"] =
                        format!("{id} {version}：{}", error.reason.message_zh_tw()).into();
                }
                let (en, zh) = super::setup_attempts::with_path_hint(
                    data_dir,
                    id,
                    row["message"].as_str().unwrap_or_default(),
                    row["message_zh_tw"].as_str().unwrap_or_default(),
                );
                row["message"] = en.into();
                row["message_zh_tw"] = zh.into();
                let next = match error.reason {
                    FetchReason::NotInTable | FetchReason::Denied | FetchReason::VendorGone => {
                        Need::Refresh(id.clone())
                    }
                    _ => Need::Missing(id.clone()),
                };
                finish(out, row, next)?;
                continue;
            }
        };
        let note = install_note(
            id,
            newest_signed.as_deref(),
            &outcome.version,
            &skipped,
            &tried,
            admission.list.os,
            admission.list.arch,
        );
        if !plan.json {
            if outcome.already_present {
                emit_line(
                    out,
                    format!(
                        "already present: {} {} at {}",
                        id,
                        outcome.version,
                        outcome.executable.display()
                    ),
                    format!(
                        "已存在:{} {},位於 {}",
                        id,
                        outcome.version,
                        outcome.executable.display()
                    ),
                )?;
            } else {
                emit_line(
                    out,
                    format!(
                        "verified {} {} ({} bytes)",
                        id, outcome.version, outcome.bytes
                    ),
                    format!(
                        "已驗證 {} {} ({} 位元組)",
                        id, outcome.version, outcome.bytes
                    ),
                )?;
                emit_line(
                    out,
                    format!("placed {}", outcome.executable.display()),
                    format!("已放置 {}", outcome.executable.display()),
                )?;
            }
            // The note is emitted once, with the admission result
            // below; saying it here too would print each sentence twice.
        }
        // Admission, the same path as `setup --runtime-binary <executable>`.
        // A refusal keeps the verified placed tree (nothing partial is left)
        // and names the cause with the manual step.
        let executable = outcome.executable.to_string_lossy().into_owned();
        let argv = [
            "--runtime".to_owned(),
            id.clone(),
            "--runtime-binary".to_owned(),
            executable,
        ];
        // The fetch verified these bytes against the table SRI; admission
        // needs that provenance to admit a version the signed row names
        // without hashes. It travels as an argument, never via argv.
        // Remember the previous identity before publishing a replacement.
        // A stopped or failed discovery then leaves a detectable mismatch.
        if let Some(previous) = ready.iter().find(|entry| entry.id == *id)
            && previous.plugin_version != outcome.version
        {
            wefton_models::models_sync_exec::runtime_models_due(state.store(), previous)?;
        }
        let fetched = fetch_evidence(&outcome);
        let admitted = match run_admission_entry(
            &argv,
            &admission,
            state,
            clock,
            actor,
            fetched.as_ref(),
            consent,
        ) {
            Ok((report, _)) => report
                .results
                .iter()
                .find(|row| &row.runtime == id)
                .map(|row| {
                    (
                        row.probed,
                        row.reason.clone().unwrap_or_default(),
                        row.admission.unwrap_or("unknown"),
                    )
                }),
            Err(error) => {
                let reason = detail(&error, "reason");
                let reason = if reason.is_empty() {
                    "runtime_not_offered".to_owned()
                } else {
                    reason
                };
                Some((false, reason, "unknown"))
            }
        };
        let (probed, admission_reason, kind) =
            admitted.unwrap_or_else(|| (false, "runtime_not_offered".to_owned(), "unknown"));
        if !probed {
            outcomes.push(RuntimeOutcome::failed(id, Some(&admission_reason), None));
            let login = admission_reason == "human_login_required";
            let (en, zh, need) = if login {
                (
                    format!("{id} is checked. Sign in to finish setup."),
                    format!("{id} 已通過檢查，請登入以完成設定。"),
                    Need::Login(id.clone()),
                )
            } else {
                (
                    format!("{id} could not be approved for use."),
                    format!("{id} 未獲准使用。"),
                    Need::Refresh(id.clone()),
                )
            };
            finish(
                out,
                serde_json::json!({
                    "runtime_id":id,"ok":false,"reason":FetchReason::AdmissionRefused.code(),
                    "executable":outcome.executable,"version":outcome.version,"already_present":outcome.already_present,
                    "admission_reason": admission_reason,"admission_message":en,"admission_message_zh":zh,
                    "message":en,"message_zh_tw":zh,
                    "state":if login {"checked_not_signed_in"} else {"refused"},
                }),
                need,
            )?;
            continue;
        }
        let verified = kind != "user_confirmed";
        if plan.json {
            let mut row = serde_json::json!({
                "runtime_id": id,
                "ok": true,
                "version": outcome.version,
                "executable": outcome.executable.to_string_lossy(),
                "already_present": outcome.already_present,
                "bytes": outcome.bytes,
                "admitted": true,
                "admission": kind,
                "verified": verified,
                "label": if verified { "verified" } else { "unverified" },
            });
            if let Some((note, note_zh)) = &note {
                row["note"] = serde_json::Value::String(note.clone());
                row["note_zh_tw"] = serde_json::Value::String(note_zh.clone());
            }
            finish(out, row, after_admission())?;
        } else {
            let (en, zh) = if verified {
                (format!("accepted {id}"), format!("已接受 {id}"))
            } else {
                (
                    format!("accepted {id} (unverified)"),
                    format!("已接受 {id}（未驗證）"),
                )
            };
            emit_line(out, en, zh)?;
            if let Some((note, note_zh)) = note {
                emit_line(out, note, note_zh)?;
            }
            finish(out, serde_json::Value::Null, after_admission())?;
        }
        outcomes.push(RuntimeOutcome::ready(id));
    }
    if let Some(answer) = pending {
        emit_line(
            out,
            answer.after_step(&wefton_cli::cli_output::Language::En),
            answer.after_step(&wefton_cli::cli_output::Language::ZhTw),
        )?;
    }
    // One shared rule (see runtime_settle): every requested id is named,
    // so any failure is the verdict.
    let status = super::runtime_settle::fetch_exit_code(&plan.runtime_ids, &outcomes);
    Ok((status, outcomes))
}

/// Why a signed-list version was skipped as a first-install candidate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SkipCause {
    Denied,
    NoDownload,
    Refused,
}

fn skip_cause(
    verified: Option<&ListDocument>,
    id: &str,
    version: &str,
    os: &str,
    arch: &str,
) -> SkipCause {
    let Some(document) = verified else {
        return SkipCause::Refused;
    };
    let shas: Vec<&str> = document
        .block(id)
        .map(|block| {
            block
                .versions
                .iter()
                .filter(|row| row.version == version)
                .flat_map(|row| row.platforms.iter())
                .filter(|platform| platform.os == os && platform.arch == arch)
                .map(|platform| platform.executable.sha256.as_str())
                .collect()
        })
        .unwrap_or_default();
    if document.deny.iter().any(|entry| {
        entry.matches(id, version, "") || shas.iter().any(|sha| entry.matches(id, version, sha))
    }) {
        return SkipCause::Denied;
    }
    let downloadable = document
        .block(id)
        .map(|block| {
            block
                .versions
                .iter()
                .filter(|row| row.version == version)
                .flat_map(|row| row.platforms.iter())
                .filter(|platform| platform.os == os && platform.arch == arch)
                .any(|platform| {
                    platform
                        .download
                        .as_ref()
                        .is_some_and(|download| !download.url.is_empty() && download.size > 0)
                })
        })
        .unwrap_or(false);
    if !downloadable {
        return SkipCause::NoDownload;
    }
    SkipCause::Refused
}

/// One sentence saying why the installed version is not the newest
/// signed one (English / 繁體中文), or nothing when it is the newest.
fn install_note(
    runtime_id: &str,
    newest: Option<&str>,
    installed: &str,
    skipped: &[(String, SkipCause)],
    tried: &[TriedCandidate],
    os: &str,
    arch: &str,
) -> Option<(String, String)> {
    let newest = newest?;
    if !compare_for(runtime_id, installed, newest).is_lt() {
        return None;
    }
    if let Some((_, cause)) = skipped.iter().find(|(version, _)| version == newest) {
        return Some(match cause {
            SkipCause::Denied => (
                format!(
                    "{newest} is not on the allowed download list, so {installed} was installed."
                ),
                format!("{newest} 不在可用下載清單中，因此安裝了 {installed}。"),
            ),
            SkipCause::NoDownload => (
                format!(
                    "{newest} has no allowed download for {os}/{arch}, so {installed} was installed."
                ),
                format!("{newest} 沒有適用於 {os}/{arch} 的可用下載，因此安裝了 {installed}。"),
            ),
            SkipCause::Refused => (
                format!("{newest} failed its safety checks, so {installed} was installed."),
                format!("{newest} 未通過安全檢查，因此安裝了 {installed}。"),
            ),
        });
    }
    let reason = tried
        .iter()
        .find(|tried| tried.version == newest)
        .and_then(|tried| tried.error.as_ref())
        .map(|error| error.reason);
    match reason {
        Some(FetchReason::VendorGone) => Some((
            format!("the vendor no longer has {newest}, so {installed} was installed."),
            format!("廠商已不再提供 {newest}，因此安裝了 {installed}。"),
        )),
        Some(FetchReason::DigestMismatch) | Some(FetchReason::SizeExceeded) => Some((
            format!(
                "{newest} download did not match what was expected, so {installed} was installed."
            ),
            format!("{newest} 的下載內容與預期不符，因此安裝了 {installed}。"),
        )),
        _ => None,
    }
}

fn json_value_to_serde(value: &JsonValue) -> serde_json::Value {
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(b) => serde_json::Value::Bool(*b),
        JsonValue::Number(JsonNumber::Unsigned(n)) => serde_json::Value::Number((*n).into()),
        JsonValue::Number(JsonNumber::Signed(n)) => serde_json::Value::Number((*n).into()),
        JsonValue::Number(JsonNumber::Float(f)) => serde_json::Number::from_f64(*f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        JsonValue::String(s) => serde_json::Value::String(s.clone()),
        JsonValue::Array(items) => {
            serde_json::Value::Array(items.iter().map(json_value_to_serde).collect())
        }
        JsonValue::Object(fields) => serde_json::Value::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), json_value_to_serde(v)))
                .collect(),
        ),
    }
}

fn run_fetch_check(
    plan: &FetchPlan,
    data_dir: &Path,
    table_text: &str,
    filesystem: &dyn FilesystemPort,
    inputs: &RuntimeListInputs,
    out: &mut dyn Write,
) -> Result<i32, WeftonError> {
    let mut entries = wefton_plugins::registry::n01_registry_file::inventory(filesystem)
        .map_err(|error| super::setup_fetch_ports::registry_read_error(&error))?;
    let consent = super::paid_models::stored_consent(data_dir);
    entries.retain(|entry| super::paid_models::runtime_allowed(&entry.id, consent));
    let snapshot = super::runtime_fetch::update_snapshot(inputs, data_dir);
    let rows = super::runtime_updates::reports(
        data_dir,
        &plan.runtime_ids,
        table_text,
        &entries,
        inputs,
        &snapshot,
        None,
    )?;
    if plan.json {
        for row in &rows {
            emit_row(out, &json_value_to_serde(&row.json()))?;
        }
    } else if rows.is_empty() {
        emit_line(
            out,
            "no admitted runtimes found".to_owned(),
            "未找到已核准的執行環境".to_owned(),
        )?;
    } else {
        for report in rows {
            emit_line(out, report.row.message, report.row.message_zh_tw)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy(runtime: &str, install: &str) -> FetchError {
        FetchError {
            reason: FetchReason::InstallBusy,
            runtime_id: runtime.to_owned(),
            extract_detail: Some(install.to_owned()),
        }
    }

    #[test]
    fn install_note_says_plainly_why_an_older_version_was_installed() {
        let skipped = |cause| vec![("0.178.0".to_owned(), cause)];
        let note = install_note(
            "openai.codex",
            Some("0.178.0"),
            "0.163.0",
            &skipped(SkipCause::NoDownload),
            &[],
            "linux",
            "x86_64",
        )
        .unwrap();
        assert_eq!(
            note.0,
            "0.178.0 has no allowed download for linux/x86_64, so 0.163.0 was installed."
        );
        assert!(!note.0.contains("signed"), "{}", note.0);
        let note = install_note(
            "openai.codex",
            Some("0.178.0"),
            "0.163.0",
            &skipped(SkipCause::Denied),
            &[],
            "linux",
            "x86_64",
        )
        .unwrap();
        assert!(
            note.0.contains("not on the allowed download list"),
            "{}",
            note.0
        );
        let note = install_note(
            "openai.codex",
            Some("0.178.0"),
            "0.163.0",
            &skipped(SkipCause::Refused),
            &[],
            "linux",
            "x86_64",
        )
        .unwrap();
        assert!(note.0.contains("failed its safety checks"), "{}", note.0);
        // The newest installed, or nothing known: no note at all.
        assert!(
            install_note(
                "openai.codex",
                Some("0.163.0"),
                "0.163.0",
                &[],
                &[],
                "linux",
                "x86_64"
            )
            .is_none()
        );
        assert!(
            install_note("openai.codex", None, "0.163.0", &[], &[], "linux", "x86_64").is_none()
        );
    }

    /// A fetch refused by a running install: the JSON names the runtime,
    /// both languages, and the next step. Goes red when the lock call of
    /// the fetch entry is taken out (no busy error is ever made).
    #[test]
    fn busy_fetch_row_names_runtime_languages_and_next_step() {
        let row = failure_row(&busy("openai.codex", "host-abc"));
        let text = |name: &str| row.get(name).and_then(|value| value.as_str()).unwrap_or("");
        assert_eq!(text("runtime_id"), "openai.codex");
        assert!(text("message").contains("openai.codex"), "{row}");
        assert!(text("message_zh_tw").contains("host-abc"), "{row}");
        assert!(
            text("manual_step").contains("wefton setup fetch --runtime openai.codex"),
            "{row}"
        );
        assert!(
            text("manual_step_zh_tw").contains("wefton setup fetch --runtime openai.codex"),
            "{row}"
        );
    }

    /// A fetch on a file system without OFD locks: refused with the same
    /// true sentence and next step, never run unlocked.
    #[test]
    fn unsupported_fetch_row_names_next_step() {
        let error = FetchError {
            reason: FetchReason::InstallLockUnsupported,
            runtime_id: "openai.codex".to_owned(),
            extract_detail: None,
        };
        let row = failure_row(&error);
        let text = |name: &str| row.get(name).and_then(|value| value.as_str()).unwrap_or("");
        assert_eq!(text("runtime_id"), "openai.codex");
        assert!(
            text("manual_step").contains("wefton setup fetch --runtime openai.codex"),
            "{row}"
        );
        assert!(!text("message_zh_tw").is_empty(), "{row}");
    }
}

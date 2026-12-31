//! The engine behind `wefton setup fetch`: download one vendor CLI named in the
//! reviewed release table, verify it, and place it inside the data dir.
//!
//! One call (`fetch_runtime`) does everything: table lookup, a streamed
//! download that is capped and digest-pinned by the transfer port (the bytes
//! never leave a private attempt directory unless the pinned digest matched),
//! a second digest check, extraction inside the attempt directory, and one
//! atomic rename into `<data>/runtimes/fetched/<id>/<version>-<os>-<arch>`.
//! One deadline covers the whole call. Rollback removes the private attempt
//! and retains any copy needed for recovery. Admission stays with the caller.

#[path = "fetch_types.rs"]
mod types;
use super::archive;
pub use super::table::FetchTarget;
use super::table::{FetchKind, embedded_text, fetch_target};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::{fs, io};
pub use types::{FetchError, FetchOutcome, FetchReason, FetchRequest};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::runtime_list::refresh::PlannedFetch;
use wefton_execution_ports::http::{HttpPort, HttpTransferRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

const RECEIPT: &str = "fetch-receipt.json";
const RECEIPT_LIMIT: u64 = 65_536;
const MAX_STAGING_ENTRIES: usize = 256;
static NEXT: AtomicU64 = AtomicU64::new(0);

/// The reviewed table compiled into the product, for callers that pass the
/// table as data (the installed `setup fetch` entry passes this).
pub fn embedded_table_text() -> &'static str {
    embedded_text()
}

/// Fetch from the reviewed table compiled into the product.
pub fn fetch_runtime(
    request: &FetchRequest<'_>,
    http: &dyn HttpPort,
) -> Result<FetchOutcome, FetchError> {
    fetch_from_table(embedded_text(), request, http)
}

/// The fetch target's version and URL without fetching: for error messages
/// that name the address a failed fetch tried. None when the table names
/// no row for the runtime and platform.
/// The built-in table row as an owned walk candidate (`None` when the
/// table has no row for the runtime and platform).
pub fn table_fetch_target(
    table_text: &str,
    runtime_id: &str,
    os: &str,
    arch: &str,
) -> Option<FetchTarget> {
    fetch_target(table_text, runtime_id, os, arch)
}

pub fn target_address(
    table_text: &str,
    runtime_id: &str,
    os: &str,
    arch: &str,
) -> Option<(String, String)> {
    let target = fetch_target(table_text, runtime_id, os, arch)?;
    Some((target.version, target.url))
}

/// Fetch from the given reviewed-table text (the product passes its own table).
pub fn fetch_from_table(
    table_text: &str,
    request: &FetchRequest<'_>,
    http: &dyn HttpPort,
) -> Result<FetchOutcome, FetchError> {
    let started = Instant::now();
    let fail = |reason| FetchError::new(reason, request.runtime_id);
    if !safe_name(request.runtime_id, 64)
        || !safe_name(request.os, 16)
        || !safe_name(request.arch, 16)
    {
        return Err(fail(FetchReason::NotInTable));
    }
    check_budget(started, request)?;
    let target = fetch_target(table_text, request.runtime_id, request.os, request.arch)
        .filter(|t| safe_name(&t.version, 64))
        .ok_or_else(|| fail(FetchReason::NotInTable))?;
    fetch_from_target(&target, request, http, started, false, &mut |_| Ok(()))
}

/// Fetch one runtime from a verified signed-list plan instead of the
/// reviewed table: maintenance updates install only what the signed list
/// authorizes. The engine below is shared with setup fetch, so staging,
/// verification, placement and rollback behave identically.
pub fn fetch_planned(
    spec: &wefton_contracts::runtime_list::refresh::PlannedFetch,
    request: &FetchRequest<'_>,
    http: &dyn HttpPort,
) -> Result<FetchOutcome, FetchError> {
    fetch_signed(spec, request, http, Instant::now(), &mut |_| Ok(()))
}

fn fetch_signed(
    spec: &PlannedFetch,
    request: &FetchRequest<'_>,
    http: &dyn HttpPort,
    started: Instant,
    announce: &mut dyn FnMut(&FetchTarget) -> io::Result<()>,
) -> Result<FetchOutcome, FetchError> {
    use wefton_contracts::runtime_list::refresh::DownloadKind;
    let fail = |reason| FetchError::new(reason, request.runtime_id);
    if !safe_name(request.runtime_id, 64)
        || !safe_name(request.os, 16)
        || !safe_name(request.arch, 16)
        || !safe_name(&spec.version, 64)
        || spec.max_bytes == 0
    {
        return Err(fail(FetchReason::NotInTable));
    }
    check_budget(started, request)?;
    let target = FetchTarget {
        version: spec.version.clone(),
        url: spec.url.clone(),
        host: spec.host.clone(),
        sri: spec.sri.clone(),
        max_bytes: spec.max_bytes,
        entry: spec.entry.clone(),
        kind: match spec.kind {
            DownloadKind::NpmTarball => FetchKind::NpmTarball,
            DownloadKind::HttpsArchive => FetchKind::HttpsArchive,
            DownloadKind::HttpsBinary => FetchKind::HttpsBinary,
        },
        redirect_host: spec.redirect_host.clone(),
    };
    fetch_from_target(&target, request, http, started, true, announce)
}

/// One fetch attempt of a first-install walk: a signed-list row plan or
/// the built-in table row, newest version first.
pub enum WalkTarget<'a> {
    /// A signed-list row plan (size and archive digest verified).
    Signed(&'a PlannedFetch),
    /// The built-in table row.
    Table(&'a FetchTarget),
}

impl WalkTarget<'_> {
    pub fn version(&self) -> &str {
        match self {
            WalkTarget::Signed(plan) => &plan.version,
            WalkTarget::Table(target) => &target.version,
        }
    }

    pub fn url(&self) -> &str {
        match self {
            WalkTarget::Signed(plan) => &plan.url,
            WalkTarget::Table(target) => &target.url,
        }
    }
    /// The download size cap of this candidate, for the one line that
    /// names the download before it starts.
    pub fn size(&self) -> u64 {
        match self {
            WalkTarget::Signed(plan) => plan.max_bytes,
            WalkTarget::Table(target) => target.max_bytes,
        }
    }

    fn signed(&self) -> bool {
        matches!(self, WalkTarget::Signed(_))
    }
}

/// A candidate the walk tried, in order. A failed candidate carries its
/// stopping error so the caller can say why the newest version was not
/// installed.
pub struct TriedCandidate {
    pub version: String,
    pub url: String,
    pub signed: bool,
    pub error: Option<FetchError>,
}

/// Tries at most four candidates in order: a gone address (404, 410) or
/// wrong bytes moves to the next candidate; no network at all stops the
/// walk. Returns the outcome with every tried candidate, or the stopping
/// error with the candidates tried so far.
pub fn fetch_first_available(
    targets: &[WalkTarget<'_>],
    request: &FetchRequest,
    http: &dyn HttpPort,
    mut announce: impl FnMut(&FetchTarget) -> io::Result<()>,
) -> (Result<FetchOutcome, FetchError>, Vec<TriedCandidate>) {
    let started = Instant::now();
    let mut tried = Vec::new();
    let mut stopping: Option<FetchError> = None;
    for target in targets.iter().take(4) {
        let attempt = || TriedCandidate {
            version: target.version().to_owned(),
            url: target.url().to_owned(),
            signed: target.signed(),
            error: None,
        };
        let outcome = match target {
            WalkTarget::Signed(plan) => fetch_signed(plan, request, http, started, &mut announce),
            WalkTarget::Table(target) => {
                fetch_from_target(target, request, http, started, false, &mut announce)
            }
        };
        match outcome {
            Ok(outcome) => {
                tried.push(attempt());
                return (Ok(outcome), tried);
            }
            Err(error)
                if matches!(
                    error.reason,
                    FetchReason::VendorGone
                        | FetchReason::DigestMismatch
                        | FetchReason::SizeExceeded
                ) =>
            {
                let mut failed = attempt();
                failed.error = Some(error);
                stopping = failed.error.clone();
                tried.push(failed);
            }
            Err(error) => {
                let mut failed = attempt();
                failed.error = Some(error);
                let stopping = failed.error.clone().expect("just set");
                tried.push(failed);
                return (Err(stopping), tried);
            }
        }
    }
    let error = stopping.unwrap_or_else(|| {
        FetchError::new(FetchReason::NotInTable, request.runtime_id).detail(
            "no candidate to try: the list names no download and the table names no row".into(),
        )
    });
    (Err(error), tried)
}

fn fetch_from_target(
    target: &FetchTarget,
    request: &FetchRequest<'_>,
    http: &dyn HttpPort,
    started: Instant,
    signed: bool,
    announce: &mut dyn FnMut(&FetchTarget) -> io::Result<()>,
) -> Result<FetchOutcome, FetchError> {
    let fail = |reason| FetchError::new(reason, request.runtime_id);
    let runtimes = request.data_dir.join("runtimes");
    let legacy_dir = runtimes
        .join("fetched")
        .join(request.runtime_id)
        .join(format!(
            "{}-{}-{}",
            target.version, request.os, request.arch
        ));
    let staging = runtimes.join("fetch-staging");
    check_budget(started, request)?;
    recover(&legacy_dir, request.runtime_id)?;
    sweep_stale_attempts(&staging, &legacy_dir, request, started)?;
    check_budget(started, request)?;
    if signed && let Some(done) = present(&legacy_dir, request, target, started) {
        return Ok(done);
    }
    let install_dir = if signed {
        let suffix =
            archive_prefix(&target.sri).ok_or_else(|| fail(FetchReason::DigestMismatch))?;
        legacy_dir.with_file_name(format!(
            "{}~{suffix}",
            legacy_dir.file_name().unwrap().to_string_lossy()
        ))
    } else {
        legacy_dir
    };
    let hit = present(&install_dir, request, target, started);
    check_budget(started, request)?;
    if let Some(done) = hit {
        return Ok(done);
    }
    let mut created = Created::default();
    let attempt = match created.attempt(request.data_dir, &staging) {
        Ok(attempt) => attempt,
        Err(_) => return Err(created.rollback(request.runtime_id, fail(FetchReason::LocalIo))),
    };
    let result = run(
        request,
        target,
        &install_dir,
        &attempt,
        started,
        http,
        signed,
        announce,
    );
    if let Err(error) = std::fs::remove_dir_all(&attempt)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        let installed = result.is_ok();
        let prior = match &result {
            Ok(_) => None,
            Err(failed) => Some(failed.reason),
        };
        return Err(cleanup_failed(
            request.runtime_id,
            &attempt,
            &error,
            installed,
            prior,
        ));
    }
    match result {
        Ok(outcome) => {
            created.prune().map_err(|(path, error)| {
                cleanup_failed(request.runtime_id, &path, &error, true, None)
            })?;
            check_budget(started, request)?;
            Ok(outcome)
        }
        Err(error) => Err(created.rollback(request.runtime_id, error)),
    }
}

fn archive_prefix(sri: &str) -> Option<String> {
    use base64::Engine as _;
    let encoded = sri.strip_prefix("sha512-")?;
    if encoded.len() != 88 {
        return None;
    }
    let digest = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    (digest.len() == 64).then(|| wefton_contracts::runtime_list::hex(&digest[..6]))
}

fn safe_name(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && !text.starts_with('.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

/// Whether a runtime id may appear in fetch output or paths: the same rule
/// the engine enforces before any table lookup. The `setup fetch` handler
/// rejects anything else before its first output line, so a path- or
/// secret-shaped id is never echoed.
pub fn valid_runtime_id(id: &str) -> bool {
    safe_name(id, 64)
}

fn sanitize_path(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .take(200)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn os_code(error: &std::io::Error) -> String {
    error
        .raw_os_error()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "未知".to_owned())
}

fn cleanup_failed(
    runtime_id: &str,
    path: &Path,
    error: &std::io::Error,
    installed: bool,
    prior: Option<FetchReason>,
) -> FetchError {
    let shown = sanitize_path(path);
    let code = os_code(error);
    let detail = if installed {
        format!(
            "installed, cleanup failed at {shown}: {error} / 已安裝，但清除失敗於 {shown}（系統錯誤 {code}）"
        )
    } else if let Some(prior) = prior {
        let prior = prior.code();
        format!(
            "cleanup failed after {prior} at {shown}: {error} / 清除失敗於 {shown}（先前：{prior}，系統錯誤 {code}）"
        )
    } else {
        format!("cleanup failed at {shown}: {error} / 清除失敗於 {shown}（系統錯誤 {code}）")
    };
    FetchError::new(FetchReason::CleanupFailed, runtime_id).detail(detail)
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return true;
    }
    if pid > 10_000_000 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

fn attempt_pid(name: &str) -> Option<u32> {
    let (pid, counter) = name.split_once('-')?;
    if pid.is_empty()
        || counter.is_empty()
        || !pid.bytes().all(|b| b.is_ascii_digit())
        || !counter.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    pid.parse::<u32>().ok()
}

fn sweep_stale_attempts(
    staging: &Path,
    install: &Path,
    request: &FetchRequest<'_>,
    started: Instant,
) -> Result<(), FetchError> {
    let runtime_id = request.runtime_id;
    let fail =
        |detail: String| FetchError::new(FetchReason::CleanupFailed, runtime_id).detail(detail);
    match std::fs::symlink_metadata(staging) {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            let shown = sanitize_path(staging);
            let code = os_code(&error);
            return Err(fail(format!(
                "cannot sweep staging at {shown}: {error} / 無法清除暫存區於 {shown}（系統錯誤 {code}）"
            )));
        }
    }
    let entries = match std::fs::read_dir(staging) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            let shown = sanitize_path(staging);
            let code = os_code(&error);
            return Err(fail(format!(
                "cannot list staging at {shown}: {error} / 無法列出暫存區於 {shown}（系統錯誤 {code}）"
            )));
        }
    };
    for (index, entry) in entries.enumerate() {
        check_budget(started, request)?;
        if index >= MAX_STAGING_ENTRIES {
            let shown = sanitize_path(staging);
            return Err(fail(format!(
                "staging entry limit exceeded at {shown} / 已超過暫存項目上限於 {shown}"
            )));
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                let shown = sanitize_path(staging);
                let code = os_code(&error);
                return Err(fail(format!(
                    "cannot list staging at {shown}: {error} / 無法列出暫存區於 {shown}（系統錯誤 {code}）"
                )));
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = attempt_pid(&name) else {
            continue;
        };
        let path = entry.path();
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                let shown = sanitize_path(&path);
                let code = os_code(&error);
                return Err(fail(format!(
                    "cannot inspect stale attempt at {shown}: {error} / 無法檢查過時嘗試於 {shown}（系統錯誤 {code}）"
                )));
            }
        }
        if pid_alive(pid) {
            continue;
        }
        let backup = path.join("replaced");
        if exists(&backup).map_err(|_| recovery_error(runtime_id))?
            && !recover_legacy(&backup, install, request)?
        {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                let shown = sanitize_path(&path);
                let code = os_code(&error);
                return Err(fail(format!(
                    "cannot remove stale attempt at {shown}: {error} / 無法刪除過時嘗試於 {shown}（系統錯誤 {code}）"
                )));
            }
        }
    }
    Ok(())
}

fn expired(started: Instant, deadline: Duration) -> bool {
    started.elapsed() >= deadline
}

/// The archive layer's named cause, when it gave one.
fn archive_detail(error: &WeftonError) -> Option<String> {
    match error.details.get("archive_detail") {
        Some(JsonValue::String(detail)) => Some(detail.clone()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    request: &FetchRequest<'_>,
    target: &FetchTarget,
    install_dir: &Path,
    attempt: &Path,
    started: Instant,
    http: &dyn HttpPort,
    signed: bool,
    announce: &mut dyn FnMut(&FetchTarget) -> io::Result<()>,
) -> Result<FetchOutcome, FetchError> {
    let fail = |reason| FetchError::new(reason, request.runtime_id);
    let attempt = std::fs::canonicalize(attempt)
        .map_err(|_| fail(FetchReason::LocalIo).detail("cannot resolve attempt dir".into()))?;
    if expired(started, request.deadline) {
        return Err(fail(FetchReason::DeadlineExpired));
    }
    let remaining = request.deadline.saturating_sub(started.elapsed());
    let transfer = HttpTransferRequest {
        source_ref: target.url.clone(),
        staging_destination: attempt.clone(),
        max_bytes: target.max_bytes,
        expected_sha512_sri: Some(target.sri.clone()),
        declared_redirect_host: target.redirect_host.clone(),
        deadline: PlatformDeadline {
            operation_id: "setup-fetch".into(),
            phase: "download".into(),
            remaining_ms: u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    // Only an actual transfer is announced. On a failed write the
    // caller rolls back the empty attempt exactly as for a failed GET.
    announce(target).map_err(|error| fail(FetchReason::LocalIo).detail(error.to_string()))?;
    let receipt = http
        .transfer_from_hosts(&transfer, std::slice::from_ref(&target.host), None)
        .map_err(|error| fail(map_transfer(&error)))?;
    if receipt.source_ref != target.url || receipt.staged_path.parent() != Some(attempt.as_path()) {
        return Err(fail(FetchReason::HostRefused));
    }
    // Defence in depth: the pinned digest and the cap again, on the file itself.
    let bytes = archive::verify_file(
        &receipt.staged_path,
        &target.sri,
        target.max_bytes,
        Some(receipt.bytes_written),
    )
    .map_err(|_| fail(FetchReason::DigestMismatch))?;
    if signed && receipt.bytes_written != target.max_bytes {
        return Err(fail(FetchReason::SizeExceeded));
    }
    if expired(started, request.deadline) {
        return Err(fail(FetchReason::DeadlineExpired));
    }
    let payload = attempt.join("payload");
    archive::private_dir(false)
        .create(&payload)
        .map_err(|_| fail(FetchReason::ExtractFailed).detail("cannot create payload dir".into()))?;
    let staged = match target.kind {
        FetchKind::NpmTarball => archive::extract(&payload, &bytes, &target.entry),
        FetchKind::HttpsArchive => archive::extract_archive(&payload, &bytes, &target.entry),
        FetchKind::HttpsBinary => archive::place_binary(&payload, &target.entry, &bytes),
        FetchKind::Zip => archive::extract_zip(&payload, &bytes, &target.entry),
    }
    .map_err(|error| match archive_detail(&error) {
        Some(detail) => fail(FetchReason::ExtractFailed).detail(detail),
        None => fail(FetchReason::ExtractFailed),
    })?;
    drop(bytes);
    if expired(started, request.deadline) {
        return Err(fail(FetchReason::DeadlineExpired));
    }
    let relative = staged
        .executable
        .strip_prefix(&payload)
        .map_err(|_| {
            fail(FetchReason::ExtractFailed).detail("executable path escapes payload".into())
        })?
        .to_owned();
    let relative_text = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let digest = payload_digest(&payload, started, request.deadline, false);
    check_budget(started, request)?;
    let digest = digest.ok_or_else(|| fail(FetchReason::LocalIo))?;
    let receipt_text = serde_json::json!({
        "runtime_id": request.runtime_id,
        "version": target.version,
        "sri": target.sri,
        "executable": relative_text,
        "payload_sha256": digest,
        "os":request.os,"arch":request.arch,
    })
    .to_string();
    use std::io::Write as _;
    if receipt_text.len() as u64 > RECEIPT_LIMIT {
        return Err(fail(FetchReason::ExtractFailed));
    }
    archive::private_file()
        .create_new(true)
        .open(payload.join(RECEIPT))
        .and_then(|mut receipt| receipt.write_all(receipt_text.as_bytes()))
        .map_err(|_| {
            fail(FetchReason::ExtractFailed).detail("cannot write fetch receipt".into())
        })?;
    #[cfg(test)]
    let started = if faults::FAULT.get() == 2 {
        started - request.deadline
    } else {
        started
    };
    check_budget(started, request)?;
    if let Err(error) = place(&payload, install_dir, request, started, signed) {
        if signed && let Some(done) = present(install_dir, request, target, started) {
            return Ok(done);
        }
        return Err(error);
    }
    Ok(FetchOutcome {
        runtime_id: request.runtime_id.to_owned(),
        version: target.version.clone(),
        install_dir: install_dir.to_owned(),
        executable: install_dir.join(&relative),
        already_present: false,
        bytes: receipt.bytes_written,
        size_bytes: target.max_bytes,
        url: target.url.clone(),
        sri: target.sri.clone(),
    })
}

fn map_transfer(error: &WeftonError) -> FetchReason {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.as_str(),
        _ => "",
    };
    match reason {
        "http_local_io" => FetchReason::LocalIo,
        "http_max_bytes_exceeded" => FetchReason::SizeExceeded,
        "http_digest_mismatch" => FetchReason::DigestMismatch,
        "http_host_not_admitted"
        | "http_source_scheme_not_admitted"
        | "http_redirect_refused"
        | "http_source_invalid" => FetchReason::HostRefused,
        "http_deadline_expired" => FetchReason::DeadlineExpired,
        // Gone (404, 410) means the vendor no longer has these bytes; a
        // fetch walk tries the next candidate instead of stopping.
        "http_release_gone" => FetchReason::VendorGone,
        // Every other transport failure (reset, TLS, truncated body, a
        // source gone quiet) is the source failing, never the budget
        // running out, so it must not report fetch_deadline_expired.
        _ => FetchReason::Offline,
    }
}

fn check_budget(started: Instant, request: &FetchRequest<'_>) -> Result<(), FetchError> {
    if expired(started, request.deadline) {
        return Err(FetchError::new(
            FetchReason::DeadlineExpired,
            request.runtime_id,
        ));
    }
    Ok(())
}

// Record only successful, exclusive creations. Do not walk a shared ancestor
// on rollback, even when it was missing at the start of the call.
#[derive(Default)]
struct Created(Vec<PathBuf>);
impl Created {
    fn ensure(&mut self, path: &Path, private: bool) -> io::Result<()> {
        if path.as_os_str().is_empty() || path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            self.ensure(parent, private)?;
        }
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            if private {
                builder.mode(0o700);
            }
            builder
        };
        #[cfg(not(unix))]
        let _ = private;
        match builder.create(path) {
            Ok(()) => self.0.push(path.to_owned()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
    fn attempt(&mut self, data: &Path, staging: &Path) -> io::Result<PathBuf> {
        // Ancestors outside the data root retain ordinary mkdir permissions.
        if let Some(parent) = data.parent() {
            self.ensure(parent, false)?;
        }
        self.ensure(data, true)?;
        self.ensure(staging, true)?;
        for _ in 0..=MAX_STAGING_ENTRIES {
            let path = staging.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
    fn prune(self) -> Result<(), (PathBuf, io::Error)> {
        for path in self.0.into_iter().rev() {
            match fs::remove_dir(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => break,
                Err(e) => return Err((path, e)),
            }
        }
        Ok(())
    }
    fn rollback(self, id: &str, error: FetchError) -> FetchError {
        match self.prune() {
            Ok(()) => error,
            Err((path, e)) => cleanup_failed(id, &path, &e, false, Some(error.reason)),
        }
    }
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
fn recovery_error(id: &str) -> FetchError {
    FetchError::new(FetchReason::RecoveryFailed, id)
}
fn backup_path(install: &Path) -> PathBuf {
    install.with_file_name(format!(
        ".replaced-{}",
        install.file_name().unwrap().to_string_lossy()
    ))
}
// A stable inode per runtime serializes just recovery and publication across
// processes. The OS drops the lock on exit, including an interrupted swap.
fn publication_lock(install: &Path) -> io::Result<fs::File> {
    let lock = archive::private_file()
        .create(true)
        .truncate(false)
        .open(install.with_file_name(".publish.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    Ok(lock)
}

fn recover(install: &Path, id: &str) -> Result<(), FetchError> {
    let backup = backup_path(install);
    if !install.parent().is_some_and(Path::is_dir)
        || !exists(&backup).map_err(|_| recovery_error(id))?
    {
        return Ok(());
    }
    let _lock = publication_lock(install).map_err(|_| recovery_error(id))?;
    if exists(&backup).map_err(|_| recovery_error(id))?
        && !exists(install).map_err(|_| recovery_error(id))?
    {
        fs::rename(&backup, install).map_err(|_| recovery_error(id))?;
    }
    Ok(())
}

fn recover_legacy(
    backup: &Path,
    install: &Path,
    request: &FetchRequest<'_>,
) -> Result<bool, FetchError> {
    let error = || recovery_error(request.runtime_id);
    // The attempt directory is shared by every runtime. Only sweep this
    // backup after positively identifying and restoring its destination.
    let Some(value) = receipt(backup) else {
        return Ok(false);
    };
    if value["runtime_id"] != request.runtime_id
        || value["version"]
            .as_str()
            .is_none_or(|v| !install.ends_with(format!("{v}-{}-{}", request.os, request.arch)))
        || exists(install).map_err(|_| error())?
    {
        return Ok(false);
    }
    // An older receipt without platform fields is ambiguous. Keep the
    // backup and report that recovery is required before replacement.
    if value["os"].is_null() || value["arch"].is_null() {
        return Err(error());
    }
    if value["os"] != request.os || value["arch"] != request.arch {
        return Ok(false);
    }
    let _lock = publication_lock(install).map_err(|_| error())?;
    if exists(install).map_err(|_| error())? {
        return Ok(false);
    }
    fs::rename(backup, install).map_err(|_| error())?;
    Ok(true)
}

fn place(
    payload: &Path,
    install: &Path,
    request: &FetchRequest<'_>,
    started: Instant,
    no_replace: bool,
) -> Result<(), FetchError> {
    let id = request.runtime_id;
    let fail = || FetchError::new(FetchReason::ExtractFailed, id);
    let mut created = Created::default();
    if created
        .ensure(install.parent().ok_or_else(fail)?, true)
        .is_err()
    {
        return Err(created.rollback(id, fail()));
    }
    let _lock = publication_lock(install).map_err(|_| created.rollback(id, fail()))?;
    if no_replace {
        check_budget(started, request)?;
        #[cfg(target_os = "linux")]
        return rustix::fs::renameat_with(
            rustix::fs::CWD,
            payload,
            rustix::fs::CWD,
            install,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|_| fail());
        #[cfg(not(target_os = "linux"))]
        {
            if exists(install).map_err(|_| fail())? {
                return Err(fail());
            }
            return fs::rename(payload, install).map_err(|_| fail());
        }
    }
    let backup = backup_path(install);
    if exists(&backup).map_err(|_| recovery_error(id))? {
        return Err(recovery_error(id));
    }
    let moved = exists(install).map_err(|_| fail())?;
    check_budget(started, request)?;
    // Legacy table installs share one leaf. Never displace a running copy.
    let _in_use = if moved && install.is_dir() {
        let lock = archive::private_file()
            .create(true)
            .truncate(false)
            .open(install.join(".in-use"))
            .map_err(|_| fail().detail("cannot open install use lock".into()))?;
        lock.try_lock()
            .map_err(|_| fail().detail("cannot lock installed copy".into()))?;
        Some(lock)
    } else {
        None
    };
    // Replacing a place that exists: hold its install exclusive first, so
    // no turn, sign-in, probe or usage query runs from files about to go.
    let _replaced = if moved {
        replace_guard(install, request)?
    } else {
        Vec::new()
    };
    if moved {
        fs::rename(install, &backup)
            .map_err(|_| fail().detail("cannot move installed copy to backup".into()))?;
    }
    #[cfg(test)]
    if faults::FAULT.get() == 1 {
        fs::create_dir(install).unwrap();
        fs::write(install.join("winner"), b"winner").unwrap();
    }
    if let Err(error) = check_budget(started, request).and_then(|()| {
        fs::rename(payload, install).map_err(|_| fail().detail("cannot publish staged copy".into()))
    }) {
        if moved && (exists(install).unwrap_or(true) || fs::rename(&backup, install).is_err()) {
            return Err(recovery_error(id));
        }
        return Err(error);
    }
    if moved {
        let removed = if fs::symlink_metadata(&backup).is_ok_and(|m| m.is_dir()) {
            fs::remove_dir_all(&backup)
        } else {
            fs::remove_file(&backup)
        };
        removed.map_err(|e| cleanup_failed(id, &backup, &e, true, None))?;
    }
    Ok(())
}

fn open_regular(path: &Path) -> Option<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = options.open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// Hold the replaced install exclusive: the receipt names the executable
/// just replaced, so its hash names the install. Without a receipt every
/// executable file under the old place is hashed and held instead, so a
/// helper the program executes from its own folder is covered too.
fn replace_guard(
    install: &Path,
    request: &FetchRequest<'_>,
) -> Result<Vec<Box<dyn crate::native_lease::ExclusiveHold>>, FetchError> {
    let id = request.runtime_id;
    let Some(exclusion) = request.exclusion.as_ref() else {
        return Ok(Vec::new());
    };
    let busy = |install: &str| FetchError::new(FetchReason::InstallBusy, id).detail(install.into());
    let mut installs: Vec<String> = Vec::new();
    if let Some(executable) =
        receipt(install).and_then(|value| value.get("executable")?.as_str().map(str::to_owned))
        && let Some(hash) = hash_installed_file(install, &executable)
        && let Some(install) = wefton_contracts::platform_policy_records::install_for_digest(&hash)
    {
        installs.push(install);
    } else {
        installs.extend(installed_executables(install));
    }
    let mut holds = Vec::new();
    for install in &installs {
        match exclusion.hold_exclusive_waiting(
            id,
            install,
            crate::native_lease::EXCLUSIVE_LOCK_WAIT,
        ) {
            Ok(held) => holds.push(held),
            Err(crate::native_lease::HoldError::Busy) => return Err(busy(install)),
            Err(crate::native_lease::HoldError::Unsupported) => {
                return Err(FetchError::new(FetchReason::InstallLockUnsupported, id));
            }
            Err(crate::native_lease::HoldError::Unavailable) => {
                return Err(FetchError::new(FetchReason::LocalIo, id));
            }
        }
    }
    Ok(holds)
}

/// Hash one installed file by its receipt relpath, bounded like a receipt.
fn hash_installed_file(install: &Path, relpath: &str) -> Option<String> {
    if relpath.is_empty() || relpath.len() > 1024 || relpath.contains("..") {
        return None;
    }
    let mut path = install.to_path_buf();
    for part in relpath.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        path.push(part);
    }
    installed_digest(&path)
}

// Match the signed download limit. The current Muse binary exceeds 512 MiB.
fn installed_digest(path: &Path) -> Option<String> {
    const LIMIT: u64 = 1024 * 1024 * 1024;
    let file = open_regular(path)?;
    let length = file.metadata().ok()?.len();
    if length > LIMIT {
        return None;
    }
    let mut digest = Sha256::new();
    let mut input = file.take(length + 1);
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = input.read(&mut buffer).ok()?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    if input.limit() != 1 {
        return None;
    }
    Some(
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// Every executable file's install under a place without a receipt.
/// At most 256 files, 8 levels, links never followed.
fn installed_executables(install: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending: Vec<(PathBuf, u32)> = vec![(install.to_path_buf(), 0)];
    let mut seen: usize = 0;
    while let Some((folder, depth)) = pending.pop() {
        if depth > 8 || found.len() >= 256 {
            continue;
        }
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > 4096 {
                return found;
            }
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                pending.push((entry.path(), depth + 1));
                continue;
            }
            #[cfg(unix)]
            let runnable = {
                use std::os::unix::fs::PermissionsExt;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let runnable = metadata.is_file();
            if !runnable {
                continue;
            }
            if let Some(install) = installed_digest(&entry.path())
                .as_deref()
                .and_then(wefton_contracts::platform_policy_records::install_for_digest)
            {
                found.push(install);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

fn receipt(dir: &Path) -> Option<serde_json::Value> {
    let mut text = String::new();
    open_regular(&dir.join(RECEIPT))?
        .take(RECEIPT_LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > RECEIPT_LIMIT {
        return None;
    }
    serde_json::from_str(&text).ok()
}

// Length-delimit names and file digests in sorted order. Keep the receipt
// constant-size even for archives with many helpers.
fn payload_digest(
    root: &Path,
    started: Instant,
    budget: Duration,
    installed: bool,
) -> Option<String> {
    let mut hash = Sha256::new();
    let mut todo = vec![root.to_owned()];
    let mut buffer = [0; 32 * 1024];
    while let Some(dir) = todo.pop() {
        if !fs::symlink_metadata(&dir).ok()?.is_dir() {
            return None;
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&dir).ok()? {
            if expired(started, budget) {
                return None;
            }
            names.push(entry.ok()?.path());
        }
        names.sort();
        for path in names {
            let rel = path.strip_prefix(root).ok()?.to_str()?;
            if rel.eq_ignore_ascii_case(RECEIPT) {
                if installed && rel == RECEIPT {
                    continue;
                }
                return None;
            }
            let meta = fs::symlink_metadata(&path).ok()?;
            // The lock file a running session leaves at the top of an
            // installed version is not part of the download. Counting it
            // would replace the copy under that session. One function
            // decides for every installed-tree walk.
            if installed && wefton_foundation::install_lock::excluded(rel, &meta) {
                continue;
            }
            if meta.is_dir() {
                todo.push(path);
                continue;
            }
            let mut file = open_regular(&path)?;
            hash.update((rel.len() as u64).to_le_bytes());
            hash.update(rel.as_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                hash.update((file.metadata().ok()?.permissions().mode() & 0o111).to_le_bytes());
            }
            let mut content = Sha256::new();
            loop {
                if expired(started, budget) {
                    return None;
                }
                let n = file.read(&mut buffer).ok()?;
                if n == 0 {
                    break;
                }
                content.update(&buffer[..n]);
            }
            hash.update(content.finalize());
        }
    }
    use base64::Engine as _;
    Some(base64::engine::general_purpose::STANDARD.encode(hash.finalize()))
}

fn present(
    install: &Path,
    request: &FetchRequest<'_>,
    target: &FetchTarget,
    started: Instant,
) -> Option<FetchOutcome> {
    let value = receipt(install)?;
    let expected = match target.kind {
        FetchKind::NpmTarball => format!("extracted/{}", target.entry),
        FetchKind::Zip => format!("zip-extracted/{}", target.entry),
        _ => target.entry.clone(),
    };
    if value["runtime_id"] != request.runtime_id
        || value["version"] != target.version
        || value["sri"] != target.sri
        || value["executable"] != expected
        || value["os"] != request.os
        || value["arch"] != request.arch
        || value["payload_sha256"].as_str()?
            != payload_digest(install, started, request.deadline, true)?
    {
        return None;
    }
    Some(FetchOutcome {
        runtime_id: request.runtime_id.to_owned(),
        version: target.version.clone(),
        install_dir: install.to_owned(),
        executable: install.join(expected),
        already_present: true,
        bytes: 0,
        size_bytes: target.max_bytes,
        url: target.url.clone(),
        sri: target.sri.clone(),
    })
}

#[cfg(test)]
#[path = "../../tests/unit/fetch_faults.rs"]
mod faults;

#[cfg(test)]
mod signed_publication_tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn candidate_attempt_directory_is_private() {
        use std::os::unix::fs::PermissionsExt;
        if std::env::var_os("WEFTON_TEST_PRIVATE_ATTEMPT_CHILD").is_none() {
            let status = std::process::Command::new("sh")
                .args(["-c", "umask 022; exec \"$@\"", "sh"])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "native_release::acquire::fetch::signed_publication_tests::candidate_attempt_directory_is_private"])
                .env("WEFTON_TEST_PRIVATE_ATTEMPT_CHILD", "1")
                .status().unwrap();
            assert!(status.success());
            return;
        }
        let root =
            std::env::temp_dir().join(format!("wefton-private-attempt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut created = Created::default();
        fs::create_dir(&root).unwrap();
        let parent = root.join("parent");
        let data = parent.join("data");
        let staging = data.join("runtimes/fetch-staging");
        let attempt = created.attempt(&data, &staging).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o755);
        assert_eq!(mode(&parent), 0o755);
        for path in [data.clone(), data.join("runtimes"), staging, attempt] {
            assert_eq!(mode(&path), 0o700, "{path:?}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn planned_fetch_places_verified_bytes_and_is_idempotent() {
        use base64::Engine as _;
        use std::sync::atomic::AtomicUsize;
        use wefton_contracts::runtime_list::refresh::{DownloadKind, PlannedFetch};
        use wefton_execution_ports::http::HttpTransferResult;
        struct Serve {
            bytes: Vec<u8>,
            calls: AtomicUsize,
        }
        impl HttpPort for Serve {
            fn transfer_from_hosts(
                &self,
                request: &HttpTransferRequest,
                hosts: &[String],
                _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
            ) -> Result<HttpTransferResult, WeftonError> {
                use sha2::Digest;
                assert_eq!(hosts, ["x.ai".to_owned()]);
                assert_eq!(request.source_ref, "https://x.ai/cli/grok-2.0.25");
                assert_eq!(request.declared_redirect_host, None);
                self.calls.fetch_add(1, Ordering::SeqCst);
                let staged = request.staging_destination.join("staged.bin");
                std::fs::write(&staged, &self.bytes).unwrap();
                Ok(HttpTransferResult {
                    source_ref: request.source_ref.clone(),
                    staged_path: staged,
                    bytes_written: self.bytes.len() as u64,
                    sha256: wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(&self.bytes)),
                })
            }
            fn transfer(&self, _: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
                panic!("planned fetch uses host-scoped transfer")
            }
        }
        let bytes = b"fake-grok-binary".to_vec();
        let sri = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&bytes))
        );
        let root = std::env::temp_dir().join(format!("wefton-planned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let spec = PlannedFetch {
            version: "2.0.25".into(),
            url: "https://x.ai/cli/grok-2.0.25".into(),
            host: "x.ai".into(),
            sri,
            max_bytes: bytes.len() as u64,
            entry: "grok".into(),
            kind: DownloadKind::HttpsBinary,
            redirect_host: None,
        };
        let request = FetchRequest {
            runtime_id: "xai.grok",
            os: "linux",
            arch: "x86_64",
            data_dir: &root,
            deadline: Duration::from_secs(30),
            exclusion: None,
        };
        let http = Serve {
            bytes,
            calls: AtomicUsize::new(0),
        };
        let first = fetch_planned(&spec, &request, &http).unwrap();
        assert_eq!(first.version, "2.0.25");
        assert!(!first.already_present);
        assert_eq!(
            std::fs::read(&first.executable).unwrap(),
            b"fake-grok-binary"
        );
        let second = fetch_planned(&spec, &request, &http).unwrap();
        assert!(second.already_present);
        assert_eq!(second.bytes, 0);
        assert_eq!(http.calls.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    use std::sync::atomic::AtomicUsize;
    use wefton_execution_ports::http::HttpTransferResult;

    enum Route {
        Bytes(Vec<u8>),
        Gone,
        Offline,
    }

    struct RouteServe {
        routes: std::collections::HashMap<String, Route>,
        calls: AtomicUsize,
    }

    impl RouteServe {
        fn fail(reason: &str) -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: reason.to_owned(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_owned(),
                    JsonValue::String(reason.to_owned()),
                )]),
            }
        }
    }

    impl HttpPort for RouteServe {
        fn transfer_from_hosts(
            &self,
            request: &HttpTransferRequest,
            _hosts: &[String],
            _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
        ) -> Result<HttpTransferResult, WeftonError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.routes.get(&request.source_ref) {
                Some(Route::Bytes(bytes)) => {
                    use sha2::Digest;
                    let staged = request.staging_destination.join("staged.bin");
                    std::fs::write(&staged, bytes).unwrap();
                    Ok(HttpTransferResult {
                        source_ref: request.source_ref.clone(),
                        staged_path: staged,
                        bytes_written: bytes.len() as u64,
                        sha256: wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(bytes)),
                    })
                }
                Some(Route::Gone) => Err(Self::fail("http_release_gone")),
                Some(Route::Offline) | None => Err(Self::fail("http_transport_failed")),
            }
        }

        fn transfer(&self, _: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
            panic!("walk tests use host-scoped transfer")
        }
    }

    fn walk_spec(version: &str, url: &str, bytes: &[u8]) -> PlannedFetch {
        use base64::Engine as _;
        use wefton_contracts::runtime_list::refresh::{DownloadKind, PlannedFetch};
        PlannedFetch {
            version: version.to_owned(),
            url: url.to_owned(),
            host: "example.invalid".to_owned(),
            sri: format!(
                "sha512-{}",
                base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(bytes))
            ),
            max_bytes: bytes.len() as u64,
            entry: "tool".to_owned(),
            kind: DownloadKind::HttpsBinary,
            redirect_host: None,
        }
    }

    fn walk_request(data_dir: &std::path::Path) -> FetchRequest<'_> {
        FetchRequest {
            runtime_id: "example.tool",
            os: "linux",
            arch: "x86_64",
            data_dir,
            deadline: Duration::from_secs(30),
            exclusion: None,
        }
    }

    fn walk_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("wefton-walk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn walk_installs_the_second_candidate_when_the_newest_is_gone() {
        let root = walk_root("gone");
        let good = b"tool-1.1.0".to_vec();
        let specs = [
            walk_spec("1.2.0", "https://example.invalid/1.2.0", &good),
            walk_spec("1.1.0", "https://example.invalid/1.1.0", &good),
        ];
        let http = RouteServe {
            routes: std::collections::HashMap::from([
                ("https://example.invalid/1.2.0".to_owned(), Route::Gone),
                (
                    "https://example.invalid/1.1.0".to_owned(),
                    Route::Bytes(good.clone()),
                ),
            ]),
            calls: AtomicUsize::new(0),
        };
        let targets = [WalkTarget::Signed(&specs[0]), WalkTarget::Signed(&specs[1])];
        let (outcome, tried) =
            fetch_first_available(&targets, &walk_request(&root), &http, |_| Ok(()));
        let outcome = outcome.unwrap();
        assert_eq!(outcome.version, "1.1.0");
        assert_eq!(std::fs::read(&outcome.executable).unwrap(), b"tool-1.1.0");
        assert_eq!(tried.len(), 2);
        assert_eq!(tried[0].version, "1.2.0");
        assert!(tried[0].signed);
        assert_eq!(
            tried[0].error.as_ref().map(|error| error.reason),
            Some(FetchReason::VendorGone)
        );
        assert_eq!(tried[1].version, "1.1.0");
        assert!(tried[1].error.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn walk_installs_the_second_candidate_on_wrong_bytes() {
        let root = walk_root("bytes");
        let right = b"tool-1.1.0".to_vec();
        let specs = [
            walk_spec("1.2.0", "https://example.invalid/1.2.0", &right),
            walk_spec("1.1.0", "https://example.invalid/1.1.0", &right),
        ];
        let http = RouteServe {
            routes: std::collections::HashMap::from([
                (
                    "https://example.invalid/1.2.0".to_owned(),
                    // Wrong bytes under the signed digest.
                    Route::Bytes(b"tampered".to_vec()),
                ),
                (
                    "https://example.invalid/1.1.0".to_owned(),
                    Route::Bytes(right.clone()),
                ),
            ]),
            calls: AtomicUsize::new(0),
        };
        let targets = [WalkTarget::Signed(&specs[0]), WalkTarget::Signed(&specs[1])];
        let (outcome, tried) =
            fetch_first_available(&targets, &walk_request(&root), &http, |_| Ok(()));
        assert_eq!(outcome.unwrap().version, "1.1.0");
        assert_eq!(tried.len(), 2);
        assert_eq!(
            tried[0].error.as_ref().map(|error| error.reason),
            Some(FetchReason::DigestMismatch)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn walk_stops_when_the_network_is_down() {
        let root = walk_root("offline");
        let bytes = b"tool-1.1.0".to_vec();
        let specs = [
            walk_spec("1.2.0", "https://example.invalid/1.2.0", &bytes),
            walk_spec("1.1.0", "https://example.invalid/1.1.0", &bytes),
        ];
        let http = RouteServe {
            routes: std::collections::HashMap::from([(
                "https://example.invalid/1.2.0".to_owned(),
                Route::Offline,
            )]),
            calls: AtomicUsize::new(0),
        };
        let targets = [WalkTarget::Signed(&specs[0]), WalkTarget::Signed(&specs[1])];
        let (outcome, tried) =
            fetch_first_available(&targets, &walk_request(&root), &http, |_| Ok(()));
        let error = outcome.unwrap_err();
        assert_eq!(error.reason, FetchReason::Offline);
        // The second candidate is never asked: without a network the
        // walk stops instead of failing it too.
        assert_eq!(tried.len(), 1);
        assert_eq!(http.calls.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn walk_stops_before_transfer_when_notice_fails() {
        let root = walk_root("notice");
        let spec = walk_spec("1.0.0", "https://example.invalid/tool", b"tool");
        let http = RouteServe {
            routes: Default::default(),
            calls: AtomicUsize::new(0),
        };
        let (result, _) = fetch_first_available(
            &[WalkTarget::Signed(&spec)],
            &walk_request(&root),
            &http,
            |_| Err(io::Error::from(io::ErrorKind::WriteZero)),
        );
        assert_eq!(result.unwrap_err().reason, FetchReason::LocalIo);
        assert_eq!(http.calls.load(Ordering::SeqCst), 0);
        assert!(!root.exists());
    }

    #[test]
    fn walk_tries_at_most_four_candidates() {
        let root = walk_root("cap");
        let bytes = b"tool".to_vec();
        let specs = [
            walk_spec("1.5.0", "https://example.invalid/1.5.0", &bytes),
            walk_spec("1.4.0", "https://example.invalid/1.4.0", &bytes),
            walk_spec("1.3.0", "https://example.invalid/1.3.0", &bytes),
            walk_spec("1.2.0", "https://example.invalid/1.2.0", &bytes),
            walk_spec("1.1.0", "https://example.invalid/1.1.0", &bytes),
        ];
        let http = RouteServe {
            routes: specs
                .iter()
                .map(|spec| (spec.url.clone(), Route::Gone))
                .collect(),
            calls: AtomicUsize::new(0),
        };
        let targets: Vec<WalkTarget<'_>> = specs.iter().map(WalkTarget::Signed).collect();
        let mut notices = 0;
        let (outcome, tried) =
            fetch_first_available(&targets, &walk_request(&root), &http, |target| {
                assert_eq!(http.calls.load(Ordering::SeqCst), notices);
                let spec = &specs[notices];
                assert_eq!(target.url(), spec.url);
                assert_eq!(target.version(), spec.version);
                assert_eq!(target.max_bytes(), spec.max_bytes);
                notices += 1;
                Ok(())
            });
        assert_eq!(notices, 4);
        let error = outcome.unwrap_err();
        assert_eq!(error.reason, FetchReason::VendorGone);
        assert_eq!(tried.len(), 4);
        assert_eq!(http.calls.load(Ordering::SeqCst), 4);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lock_file_of_a_running_session_is_not_part_of_the_download() {
        let root = std::env::temp_dir().join(format!("wefton-in-use-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("cli"), b"cli").unwrap();
        let digest = || payload_digest(&root, Instant::now(), Duration::from_secs(5), true);
        let clean = digest().unwrap();
        fs::write(root.join(".in-use"), b"").unwrap();
        assert_eq!(digest().unwrap(), clean);
        // Only the top-level lock file is left out.
        fs::write(root.join("sub/.in-use"), b"").unwrap();
        assert_ne!(digest().unwrap(), clean);
        fs::remove_file(root.join("sub/.in-use")).unwrap();
        // A lock file with content is release content: it changes the tree.
        fs::write(root.join(".in-use"), b"held").unwrap();
        assert_ne!(digest().unwrap(), clean);
        fs::write(root.join(".in-use"), b"").unwrap();
        assert_eq!(digest().unwrap(), clean);
        // A folder with that name hides nothing: its files are counted.
        fs::remove_file(root.join(".in-use")).unwrap();
        fs::create_dir(root.join(".in-use")).unwrap();
        fs::write(root.join(".in-use/evil"), b"evil").unwrap();
        assert_ne!(digest().unwrap(), clean);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lock_file_link_is_never_left_out_of_the_download() {
        let root = std::env::temp_dir().join(format!("wefton-in-use-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("cli"), b"cli").unwrap();
        std::os::unix::fs::symlink("cli", root.join(".in-use")).unwrap();
        assert!(
            payload_digest(&root, Instant::now(), Duration::from_secs(5), true).is_none(),
            "a lock link refuses the digest"
        );
        fs::remove_dir_all(root).unwrap();
    }

    // Windows replacement failure remains under investigation.
    #[cfg(target_os = "linux")]
    #[test]
    fn failed_publication_names_the_step_and_restores_old_copy() {
        let root =
            std::env::temp_dir().join(format!("wefton-place-diagnostic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old/cli"), b"old").unwrap();
        let request = FetchRequest {
            runtime_id: "xai.grok",
            os: "linux",
            arch: "x86_64",
            data_dir: &root,
            deadline: Duration::from_secs(5),
            exclusion: None,
        };
        let error = place(
            &root.join("missing"),
            &root.join("old"),
            &request,
            Instant::now(),
            false,
        )
        .unwrap_err();
        assert_eq!(
            error.extract_detail.as_deref(),
            Some("cannot publish staged copy")
        );
        assert_eq!(fs::read(root.join("old/cli")).unwrap(), b"old");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn signed_publication_never_replaces_an_existing_tree() {
        let root = std::env::temp_dir().join(format!("wefton-signed-place-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old/cli"), b"old").unwrap();
        fs::create_dir_all(root.join("new")).unwrap();
        fs::write(root.join("new/cli"), b"new").unwrap();
        let request = FetchRequest {
            runtime_id: "xai.grok",
            os: "linux",
            arch: "x86_64",
            data_dir: &root,
            deadline: Duration::from_secs(5),
            exclusion: None,
        };
        assert!(
            place(
                &root.join("new"),
                &root.join("old"),
                &request,
                Instant::now(),
                true
            )
            .is_err()
        );
        assert_eq!(fs::read(root.join("old/cli")).unwrap(), b"old");
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
#[path = "../../tests/unit/verify_cross.rs"]
mod verify_cross;

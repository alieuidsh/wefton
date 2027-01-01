use super::transfer_io::redirect_refused;
#[cfg(test)]
use super::transfer_io::{LOCK_GATE, validate_redirect};
use super::transfer_io::{Permit, RunOutcome, acquire_lock, poll, run_transfer};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::turn_contract::CancellationState;
use wefton_execution_ports::http::{HttpTransferRequest, HttpTransferResult};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(reason.to_owned()),
        )]),
    }
}

fn transport() -> WeftonError {
    error(
        ErrorCode::IoError,
        "http transport failed",
        "http_transport_failed",
    )
}

/// An address a redirect must never land on: loopback, private (v4 RFC 1918,
/// v6 unique local), multicast, or unspecified.
fn is_unsafe_redirect_ip(ip: &std::net::IpAddr) -> bool {
    match *ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_multicast() || v4.is_unspecified()
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unspecified()
                || v6.segments()[0] & 0xfe00 == 0xfc00
        }
    }
}

/// Name lookup for a redirect host (the system resolver in the product).
type Lookup = fn(&str) -> io::Result<Vec<SocketAddr>>;

fn system_lookup(host: &str) -> io::Result<Vec<SocketAddr>> {
    std::net::ToSocketAddrs::to_socket_addrs(&(host, 443)).map(Iterator::collect)
}

/// Redirect lookups in flight. Four may outlive their callers at once; each
/// worker owns its permit until the OS resolver actually returns.
static REDIRECT_LOOKUPS: AtomicU64 = AtomicU64::new(0);

/// Resolves a redirect host once, bounded by the fetch deadline and the
/// cancellation: the lookup runs on its own thread and is abandoned, never
/// waited on, when either fires. Every address must be safe, and at least one
/// must exist.
fn resolve_redirect_host(
    host: &str,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    lookup: Lookup,
) -> Result<Vec<SocketAddr>, WeftonError> {
    let (sender, receiver) = mpsc::sync_channel(1);
    poll(end, cancellation)?;
    let permit = Permit::reserve(&REDIRECT_LOOKUPS, 4)?;
    let name = host.to_owned();
    std::thread::Builder::new()
        .name("wefton-http-dns".to_owned())
        .spawn(move || {
            let _permit = permit;
            let _ = sender.send(lookup(&name));
        })
        .map_err(|_| transport())?;
    loop {
        poll(end, cancellation)?;
        let slice = end.map_or(Duration::from_millis(250), |end| {
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250))
        });
        match receiver.recv_timeout(slice) {
            Ok(Ok(addresses)) => {
                if addresses.is_empty()
                    || addresses
                        .iter()
                        .any(|address| is_unsafe_redirect_ip(&address.ip()))
                {
                    return Err(redirect_refused());
                }
                return Ok(addresses);
            }
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => return Err(redirect_refused()),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The client for a validated redirect hop. An https hop resolves its
/// host once ([`resolve_redirect_host`]) and connects only to the addresses
/// that were checked (no second lookup). The http hop is the loopback-literal
/// fixture hop and needs no lookup: `None` keeps the first client.
fn redirect_client(
    next: &str,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    lookup: Lookup,
) -> Result<Option<reqwest::blocking::Client>, WeftonError> {
    let target = reqwest::Url::parse(next).map_err(|_| redirect_refused())?;
    if target.scheme() != "https" {
        return Ok(None);
    }
    #[cfg(debug_assertions)]
    if std::env::var_os("WEFTON_TEST_FETCH_TABLE").is_some_and(|value| value == "loopback-only") {
        wefton_foundation::eprintln_clean!("test-network-refused: non-loopback HTTP redirect");
        return Err(redirect_refused());
    }
    let host = target.host_str().ok_or_else(redirect_refused)?;
    let addresses = resolve_redirect_host(host, end, cancellation, lookup)?;
    client_builder()
        .resolve_to_addrs(host, &addresses)
        .build()
        .map(Some)
        .map_err(|_| transport())
}

pub(super) fn build_client() -> Result<reqwest::blocking::Client, WeftonError> {
    client_builder().build().map_err(|_| transport())
}

fn client_builder() -> reqwest::blocking::ClientBuilder {
    super::ensure_crypto_provider();
    reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(super::product_user_agent())
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .retry(reqwest::retry::never())
}

fn transfer_budget(deadline: &PlatformDeadline, now: impl FnOnce() -> SystemTime) -> Duration {
    let remaining = Duration::from_millis(deadline.remaining_ms);
    if matches!(
        deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) && let Some(absolute) = deadline.absolute_not_after_utc
    {
        return remaining.min(absolute.duration_since(now()).unwrap_or(Duration::ZERO));
    }
    remaining
}

fn integrity_mismatch() -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_owned(),
        JsonValue::String("http_digest_mismatch".to_owned()),
    )]);
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String("下載的資料與鎖定的摘要不符。".to_owned()),
    );
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "downloaded bytes do not match the pinned digest".to_owned(),
        details,
    }
}

fn digest_invalid() -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_owned(),
        JsonValue::String("http_digest_invalid".to_owned()),
    )]);
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String("鎖定的摘要格式無效。".to_owned()),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "pinned digest is invalid".to_owned(),
        details,
    }
}

/// The hex of a `sha256:<hex>` pin, the form publishers give.
fn sha256_pin(pin: &str) -> Option<&str> {
    pin.strip_prefix("sha256:").filter(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn valid_pinned_sri(sri: &str) -> bool {
    use base64::Engine as _;
    let Some(encoded) = sri.strip_prefix("sha512-") else {
        return sha256_pin(sri).is_some();
    };
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .is_ok_and(|bytes| bytes.len() == 64)
}

fn pinned_matches(state: &super::transfer_io::CopyState, pin: &str) -> bool {
    match sha256_pin(pin) {
        Some(hex) => state.sha256_hex() == hex,
        None => state.sha512_sri() == pin,
    }
}

fn part_key(sri: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut key = String::with_capacity(16);
    for byte in Sha256::digest(sri.as_bytes()) {
        let _ = write!(key, "{byte:02x}");
        if key.len() >= 16 {
            break;
        }
    }
    key.truncate(16);
    key
}

pub(super) fn acquire(
    request: &HttpTransferRequest,
    hosts: Option<&[String]>,
    cancellation: Option<&dyn CancellationState>,
) -> Result<HttpTransferResult, WeftonError> {
    acquire_with(request, hosts, cancellation, system_lookup)
}

fn acquire_with(
    request: &HttpTransferRequest,
    hosts: Option<&[String]>,
    cancellation: Option<&dyn CancellationState>,
    lookup: Lookup,
) -> Result<HttpTransferResult, WeftonError> {
    let start = Instant::now();
    let budget = transfer_budget(&request.deadline, SystemTime::now);
    let end = start.checked_add(budget);
    super::transfer_policy::admit_source(&request.source_ref, hosts)?;
    poll(end, cancellation)?;
    let stage = stage_path(request)?;
    acquire_into_stage(request, cancellation, lookup, &stage, budget, end)
}

fn stage_path(request: &HttpTransferRequest) -> Result<PathBuf, WeftonError> {
    if !request.staging_destination.is_absolute() {
        return Err(transport());
    }
    let stage = fs::canonicalize(&request.staging_destination).map_err(|_| transport())?;
    if !stage.is_dir() {
        return Err(transport());
    }
    Ok(stage)
}

pub(super) fn wefton_release_asset(
    request: &HttpTransferRequest,
) -> Result<HttpTransferResult, WeftonError> {
    let budget = transfer_budget(&request.deadline, SystemTime::now);
    let end = Instant::now().checked_add(budget);
    super::transfer_policy::admit_wefton_release_source(&request.source_ref)?;
    if request.declared_redirect_host.is_some() || request.expected_sha512_sri.is_some() {
        return Err(redirect_refused());
    }
    poll(end, None)?;
    let stage = stage_path(request)?;
    acquire_fresh(
        &build_client()?,
        request,
        &stage,
        budget,
        end,
        None,
        system_lookup,
        true,
    )
}

fn acquire_into_stage(
    request: &HttpTransferRequest,
    cancellation: Option<&dyn CancellationState>,
    lookup: Lookup,
    stage: &Path,
    budget: Duration,
    end: Option<Instant>,
) -> Result<HttpTransferResult, WeftonError> {
    let client = build_client()?;
    match &request.expected_sha512_sri {
        None => acquire_fresh(
            &client,
            request,
            stage,
            budget,
            end,
            cancellation,
            lookup,
            false,
        ),
        Some(sri) => acquire_pinned(
            &client,
            request,
            stage,
            budget,
            end,
            cancellation,
            sri,
            lookup,
        ),
    }
}

fn unique_stage_path(stage: &Path) -> Option<PathBuf> {
    for _ in 0..64 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = stage.join(format!(".wefton-http-{}-{id}", std::process::id()));
        if !path.exists() {
            return Some(path);
        }
    }
    None
}

fn create_fresh_file(
    stage: &Path,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
) -> Result<(PathBuf, fs::File), WeftonError> {
    for _ in 0..64 {
        poll(end, cancellation)?;
        let path = unique_stage_path(stage).ok_or_else(transport)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(transport()),
        }
    }
    Err(transport())
}

#[allow(clippy::too_many_arguments)]
fn acquire_fresh(
    client: &reqwest::blocking::Client,
    request: &HttpTransferRequest,
    stage: &Path,
    budget: Duration,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    lookup: Lookup,
    wefton_release: bool,
) -> Result<HttpTransferResult, WeftonError> {
    let (mut path, mut file) = create_fresh_file(stage, end, cancellation)?;
    let mut state = super::transfer_io::CopyState::fresh();
    let mut current = request.to_owned();
    let mut hop_client = None;
    // latest/download may first redirect to a tag on github.com, then to its asset CDN.
    let hops = if wefton_release { 2 } else { 1 };
    for hop in 0..=hops {
        let outcome = run_transfer(
            hop_client.as_ref().unwrap_or(client),
            &current,
            budget,
            end,
            cancellation,
            &mut file,
            &mut state,
            None,
            wefton_release && hop < hops,
        );
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(&path);
                return Err(error);
            }
        };
        match outcome {
            RunOutcome::Done => {
                if request
                    .expected_sha512_sri
                    .as_ref()
                    .is_some_and(|sri| state.sha512_sri() != *sri)
                {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(integrity_mismatch());
                }
                drop(file);
                return Ok(HttpTransferResult {
                    source_ref: request.source_ref.clone(),
                    staged_path: path,
                    bytes_written: state.count,
                    sha256: state.sha256_hex(),
                });
            }
            RunOutcome::Restart => {
                drop(file);
                let _ = fs::remove_file(&path);
                return Err(transport());
            }
            RunOutcome::Redirect(next) => {
                drop(file);
                let _ = fs::remove_file(&path);
                if hop == hops {
                    return Err(redirect_refused());
                }
                hop_client = redirect_client(&next, end, cancellation, lookup)?;
                (path, file) = create_fresh_file(stage, end, cancellation)?;
                state = super::transfer_io::CopyState::fresh();
                current.source_ref = next;
                current.declared_redirect_host = None;
            }
        }
    }
    Err(redirect_refused())
}

#[allow(clippy::too_many_arguments)]
fn acquire_pinned(
    client: &reqwest::blocking::Client,
    request: &HttpTransferRequest,
    stage: &Path,
    budget: Duration,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    sri: &str,
    lookup: Lookup,
) -> Result<HttpTransferResult, WeftonError> {
    if !valid_pinned_sri(sri) {
        return Err(digest_invalid());
    }
    let key = part_key(sri);
    let _lock = acquire_lock(stage, &key)?;
    acquire_pinned_locked(
        client,
        request,
        stage,
        budget,
        end,
        cancellation,
        sri,
        &key,
        lookup,
    )
}

#[allow(clippy::too_many_arguments)]
fn acquire_pinned_locked(
    client: &reqwest::blocking::Client,
    request: &HttpTransferRequest,
    stage: &Path,
    budget: Duration,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    sri: &str,
    key: &str,
    lookup: Lookup,
) -> Result<HttpTransferResult, WeftonError> {
    let part = stage.join(format!(".wefton-http-{key}.part"));
    let mut state = super::transfer_io::CopyState::fresh();
    #[cfg(unix)]
    if part.is_file() {
        use std::os::unix::fs::PermissionsExt;
        let wide = std::fs::metadata(&part).is_ok_and(|m| m.permissions().mode() & 0o077 != 0);
        if wide && std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o600)).is_err()
        {
            let _ = std::fs::remove_file(&part);
        }
        if std::fs::metadata(&part).is_ok_and(|m| m.permissions().mode() & 0o077 != 0) {
            return Err(transport());
        }
    }
    if part.is_file() {
        // Re-hash the retained prefix of an interrupted attempt; it is
        // never yielded until the final pinned digest matches.
        let mut existing = fs::File::open(&part).map_err(|_| transport())?;
        let mut buffer = [0u8; 8192];
        loop {
            poll(end, cancellation)?;
            let n = existing.read(&mut buffer).map_err(|_| transport())?;
            if n == 0 {
                break;
            }
            if state.count + n as u64 > request.max_bytes {
                let _ = fs::remove_file(&part);
                return Err(error(
                    ErrorCode::LimitExceeded,
                    "http maximum bytes exceeded",
                    "http_max_bytes_exceeded",
                ));
            }
            state.absorb(&buffer[..n]);
        }
    }
    if state.count > 0 && pinned_matches(&state, sri) {
        return finish_pinned(request, stage, &part, &state);
    }
    let resume_from = state.count;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create(true)
        .append(resume_from > 0)
        .truncate(resume_from == 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&part).map_err(|_| transport())?;
    let range_from = (resume_from > 0).then_some(resume_from);
    let mut outcome = run_transfer(
        client,
        request,
        budget,
        end,
        cancellation,
        &mut file,
        &mut state,
        range_from,
        false,
    );
    if matches!(outcome, Ok(RunOutcome::Restart)) {
        // Server ignored Range (or sent a mismatched one): restart cleanly
        // inside the same monotonic deadline budget. Reopen with truncate
        // rather than rewinding the append handle (Windows append handles
        // cannot be truncated/rewound reliably).
        drop(file);
        let mut restart = OpenOptions::new();
        restart.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            restart.mode(0o600);
        }
        file = restart.open(&part).map_err(|_| transport())?;
        state = super::transfer_io::CopyState::fresh();
        outcome = run_transfer(
            client,
            request,
            budget,
            end,
            cancellation,
            &mut file,
            &mut state,
            None,
            false,
        );
    }
    let redirect = match &outcome {
        Ok(RunOutcome::Redirect(next)) => Some(next.clone()),
        _ => None,
    };
    if let Some(next) = redirect {
        // One validated hop, inside the same monotonic deadline budget. The
        // retained prefix is asked for again with a Range header: the bytes
        // are only yielded when the whole file has the pinned digest. A
        // second redirect is refused inside run_transfer. A refused or
        // timed-out hop lookup ends here like any failed attempt.
        match redirect_client(&next, end, cancellation, lookup) {
            Err(error) => outcome = Err(error),
            Ok(hop_client) => {
                let mut retry = request.to_owned();
                retry.source_ref = next;
                retry.declared_redirect_host = None;
                let hop = hop_client.as_ref().unwrap_or(client);
                let kept = (state.count > 0).then_some(state.count);
                outcome = run_transfer(
                    hop,
                    &retry,
                    budget,
                    end,
                    cancellation,
                    &mut file,
                    &mut state,
                    kept,
                    false,
                );
                if matches!(outcome, Ok(RunOutcome::Restart)) {
                    drop(file);
                    file = OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(&part)
                        .map_err(|_| transport())?;
                    state = super::transfer_io::CopyState::fresh();
                    outcome = run_transfer(
                        hop,
                        &retry,
                        budget,
                        end,
                        cancellation,
                        &mut file,
                        &mut state,
                        None,
                        false,
                    );
                }
            }
        }
    }
    match outcome {
        Ok(RunOutcome::Done) => {
            drop(file);
            if !pinned_matches(&state, sri) {
                let _ = fs::remove_file(&part);
                return Err(integrity_mismatch());
            }
            finish_pinned(request, stage, &part, &state)
        }
        Ok(RunOutcome::Restart) => Err(transport()),
        Ok(RunOutcome::Redirect(_)) => Err(redirect_refused()),
        Err(error) => {
            // A part with no retained bytes has no resume value; leave
            // nothing behind. A non-empty part stays for the next attempt.
            if fs::metadata(&part).is_ok_and(|meta| meta.len() == 0) {
                let _ = fs::remove_file(&part);
            }
            Err(error)
        }
    }
}

fn finish_pinned(
    request: &HttpTransferRequest,
    stage: &Path,
    part: &Path,
    state: &super::transfer_io::CopyState,
) -> Result<HttpTransferResult, WeftonError> {
    let sha256 = state.sha256_hex();
    let bytes_written = state.count;
    for _ in 0..64 {
        let Some(final_path) = unique_stage_path(stage) else {
            return Err(transport());
        };
        match fs::rename(part, &final_path) {
            Ok(()) => {
                return Ok(HttpTransferResult {
                    source_ref: request.source_ref.clone(),
                    staged_path: final_path,
                    bytes_written,
                    sha256,
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(transport()),
        }
    }
    Err(transport())
}

#[cfg(test)]
#[path = "../../tests/unit/transfer_tests.rs"]
mod tests;

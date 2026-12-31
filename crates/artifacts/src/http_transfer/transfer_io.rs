use sha2::{Digest, Sha256, Sha512};
use std::fs::{self, OpenOptions};
use std::io;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError},
};
use std::time::Duration;
use std::time::Instant;
use wefton_contracts::turn_contract::CancellationState;
use wefton_execution_ports::http::HttpTransferRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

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

fn gone(status: u16) -> WeftonError {
    let mut failure = error(ErrorCode::IoError, "http release gone", "http_release_gone");
    failure.details.insert(
        "http_status".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            u64::from(status),
        )),
    );
    failure
}
fn local_io() -> WeftonError {
    error(
        ErrorCode::IoError,
        "http staging write failed",
        "http_local_io",
    )
}
fn transport() -> WeftonError {
    error(
        ErrorCode::IoError,
        "http transport failed",
        "http_transport_failed",
    )
}
pub(super) fn poll(
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
) -> Result<(), WeftonError> {
    if cancellation.is_some_and(|c| c.is_cancelled()) {
        return Err(error(
            ErrorCode::IoError,
            "http transfer cancelled",
            "http_cancelled",
        ));
    }
    if end.is_some_and(|end| Instant::now() >= end) {
        return Err(error(
            ErrorCode::IoError,
            "http deadline expired",
            "http_deadline_expired",
        ));
    }
    Ok(())
}

pub(super) struct CopyState {
    pub count: u64,
    pub sha256: Sha256,
    pub sha512: Sha512,
}

impl CopyState {
    pub(super) fn fresh() -> Self {
        Self {
            count: 0,
            sha256: Sha256::new(),
            sha512: Sha512::new(),
        }
    }
    #[allow(dead_code)]
    pub(super) fn absorb(&mut self, bytes: &[u8]) {
        self.sha256.update(bytes);
        self.sha512.update(bytes);
        self.count += bytes.len() as u64;
    }
    pub(super) fn sha256_hex(&self) -> String {
        let mut digest = String::with_capacity(64);
        for byte in self.sha256.clone().finalize() {
            use std::fmt::Write as _;
            let _ = write!(digest, "{byte:02x}");
        }
        digest
    }
    #[allow(dead_code)]
    pub(super) fn sha512_sri(&self) -> String {
        use base64::Engine as _;
        format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(self.sha512.clone().finalize())
        )
    }
}

pub(super) fn copy_stream<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    max_bytes: u64,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    state: &mut CopyState,
) -> Result<(), WeftonError> {
    let mut hash = std::mem::replace(&mut state.sha256, Sha256::new());
    let mut hash512 = std::mem::replace(&mut state.sha512, Sha512::new());
    let mut count = state.count;
    let mut buffer = [0u8; 8192];
    loop {
        poll(end, cancellation)?;
        let read = reader.read(&mut buffer);
        poll(end, cancellation)?;
        // Only a real timeout is a deadline expiry. Any other read failure
        // (reset, TLS, truncated body) is a transport failure no matter how
        // long the transfer had already been running.
        let n = match read {
            Ok(n) => n,
            Err(ref err)
                if err.kind() == std::io::ErrorKind::TimedOut
                    || err
                        .get_ref()
                        .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
                        .is_some_and(reqwest::Error::is_timeout) =>
            {
                return Err(error(
                    ErrorCode::IoError,
                    "http deadline expired",
                    "http_deadline_expired",
                ));
            }
            Err(_) => return Err(transport()),
        };
        if n == 0 {
            break;
        }
        let next = count.checked_add(n as u64).ok_or_else(|| {
            error(
                ErrorCode::LimitExceeded,
                "http maximum bytes exceeded",
                "http_max_bytes_exceeded",
            )
        })?;
        if next > max_bytes {
            return Err(error(
                ErrorCode::LimitExceeded,
                "http maximum bytes exceeded",
                "http_max_bytes_exceeded",
            ));
        }
        poll(end, cancellation)?;
        writer.write_all(&buffer[..n]).map_err(|_| local_io())?;
        hash.update(&buffer[..n]);
        hash512.update(&buffer[..n]);
        count = next;
    }
    poll(end, cancellation)?;
    writer.flush().map_err(|_| local_io())?;
    state.count = count;
    state.sha256 = hash;
    state.sha512 = hash512;
    Ok(())
}

pub(super) fn redirect_refused() -> WeftonError {
    // A refused target is reported before any connection to it.
    error(
        ErrorCode::Forbidden,
        "http redirect refused",
        "http_redirect_refused",
    )
}

fn is_loopback_literal(host: Option<&str>) -> bool {
    host.and_then(|text| text.parse::<std::net::IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback())
}

/// Validates one redirect hop against the row's declared host. `source` is
/// the reviewed URL that was requested (already admitted), `location` the
/// server's `Location` value, `declared` the row's single declared redirect
/// host. Returns the absolute target URL. Refuses anything but exactly that
/// host over https (never an IP literal, never a downgrade), plus the
/// loopback-fixture hop (http loopback to http loopback) so tests prove the
/// one-hop path without the internet. The https host's addresses are checked
/// by `redirect_client`, inside the fetch deadline, and the hop connects
/// only to the addresses that were checked.
pub(super) fn validate_redirect(
    source: &str,
    location: &str,
    declared: &str,
) -> Result<String, ()> {
    let target = reqwest::Url::parse(location).map_err(|_| ())?;
    if !target.username().is_empty() || target.password().is_some() {
        return Err(());
    }
    let host = target.host_str().ok_or(())?;
    // A leading dot declares a name's subdomains (a publisher's CDN picks
    // one by region).
    let admitted = if declared.starts_with('.') {
        host.to_ascii_lowercase()
            .ends_with(&declared.to_ascii_lowercase())
    } else {
        host.eq_ignore_ascii_case(declared)
    };
    if !admitted {
        return Err(());
    }
    let source = reqwest::Url::parse(source).map_err(|_| ())?;
    match (source.scheme(), target.scheme()) {
        ("https", "https") | ("http", "https") => {}
        ("http", "http")
            if is_loopback_literal(source.host_str()) && is_loopback_literal(Some(host)) => {}
        _ => return Err(()),
    }
    if target.scheme() == "https" && host.parse::<std::net::IpAddr>().is_ok() {
        return Err(());
    }
    Ok(target.to_string())
}

pub(super) fn transfer_busy() -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_owned(),
        JsonValue::String("http_transfer_busy".to_owned()),
    )]);
    details.insert(
        "message_zh_tw".to_owned(),
        JsonValue::String("相同摘要的下載已在進行中。".to_owned()),
    );
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "the same pinned download is already in progress".to_owned(),
        details,
    }
}

#[cfg(test)]
type LockGate = (mpsc::Sender<()>, mpsc::Receiver<()>);
#[cfg(test)]
thread_local! {pub(super) static LOCK_GATE:std::cell::Cell<Option<LockGate>>=const {std::cell::Cell::new(None)};}
#[cfg(test)]
fn pause_reclaimer() {
    if let Some((ready, resume)) = LOCK_GATE.take() {
        ready.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(3)).unwrap();
    }
}
fn content_range_start(header: &str) -> Option<u64> {
    // Forms: "bytes 10-32/33" or "bytes */33".
    let range = header.strip_prefix("bytes ")?.trim();
    let (start, _) = range.split_once('-')?;
    start.trim().parse::<u64>().ok()
}

fn lock_pid_alive(lock_dir: &Path) -> bool {
    let text = fs::read_to_string(lock_dir.join("pid")).unwrap_or_default();
    let Ok(pid) = text.trim().parse::<i32>() else {
        return false;
    };
    if pid <= 0 || pid > 10_000_000 {
        return false;
    }
    if pid as u32 == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        // No liveness probe without a platform crate: a lock whose mtime is
        // older than one hour cannot belong to a bounded transfer.
        let fresh = fs::metadata(lock_dir)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|d| d < Duration::from_secs(3600)));
        let _ = pid;
        fresh
    }
}

// Hold an OS lock across legacy cleanup, the entire transfer and final
// cleanup. A process exit releases it even before the first PID write.
struct Guard {
    #[cfg(unix)]
    path: PathBuf,
    _handle: fs::File,
}

impl Guard {
    fn acquire(path: PathBuf) -> Result<Self, WeftonError> {
        let mut open = OpenOptions::new();
        open.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Exclusive sharing and FILE_FLAG_DELETE_ON_CLOSE. The name
            // cannot be removed and reused while the holder is alive.
            open.share_mode(0).custom_flags(0x0400_0000);
        }
        let file = open.open(&path).map_err(|error| {
            #[cfg(windows)]
            if matches!(error.raw_os_error(), Some(32 | 5)) {
                return transfer_busy();
            }
            let _ = error;
            transport()
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            file.try_lock().map_err(|_| transfer_busy())?;
            // An opener delayed between open and lock may have the previous
            // owner's already unlinked inode.
            if file.metadata().map_err(|_| transport())?.nlink() != 1 {
                return Err(transfer_busy());
            }
        }
        Ok(Self {
            #[cfg(unix)]
            path,
            _handle: file,
        })
    }
}
#[cfg(unix)]
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(super) struct PartLock {
    dir: PathBuf,
    _guard: Guard,
}
impl Drop for PartLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.dir);
    }
}
pub(super) fn acquire_lock(stage: &Path, key: &str) -> Result<PartLock, WeftonError> {
    let dir = stage.join(format!(".wefton-http-{key}.lockdir"));
    #[cfg(test)]
    pause_reclaimer();
    let guard = Guard::acquire(stage.join(format!(".wefton-http-{key}.guard")))?;
    if dir.is_dir() {
        // Old versions wrote pid. Never follow a link or remove an unknown
        // file while reclaiming an incomplete legacy lock.
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) || lock_pid_alive(&dir) {
            return Err(transfer_busy());
        }
        match fs::remove_file(dir.join("pid")) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(transport()),
        }
        fs::remove_dir(&dir).map_err(|_| transfer_busy())?;
    }
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&dir)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(&dir);
    created.map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            transfer_busy()
        } else {
            transport()
        }
    })?;
    Ok(PartLock { dir, _guard: guard })
}

pub(super) enum RunOutcome {
    Done,
    Restart,
    /// A validated single hop: the caller re-requests this absolute URL once,
    /// with the declaration stripped so a second redirect is refused.
    Redirect(String),
}

// Blocking reqwest does not provide a remote shutdown handle. A worker
// still in send/read after cancellation retains its slot until that call
// ends (at the latest on its transport timeout). Never queue more workers.
static NETWORK: AtomicU64 = AtomicU64::new(0);

pub(super) struct Permit(&'static AtomicU64);
impl Permit {
    pub(super) fn reserve(counter: &'static AtomicU64, limit: u64) -> Result<Self, WeftonError> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < limit).then_some(n + 1)
            })
            .map(|_| Self(counter))
            .map_err(|_| transfer_busy())
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

fn slice(end: Option<Instant>) -> Duration {
    let interval = Duration::from_millis(50);
    end.map_or(interval, |end| {
        end.saturating_duration_since(Instant::now()).min(interval)
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_transfer(
    client: &reqwest::blocking::Client,
    request: &HttpTransferRequest,
    budget: Duration,
    end: Option<Instant>,
    cancellation: Option<&dyn CancellationState>,
    file: &mut fs::File,
    state: &mut CopyState,
    range_from: Option<u64>,
    wefton_release_redirect: bool,
) -> Result<RunOutcome, WeftonError> {
    let mut request_builder = client.get(&request.source_ref);
    if range_from.is_some_and(|n| n > 0) {
        request_builder =
            request_builder.header("Range", format!("bytes={}-", range_from.unwrap()));
    }
    poll(end, cancellation)?;
    let remaining = end.map_or(budget, |end| end.saturating_duration_since(Instant::now()));
    if remaining.is_zero() {
        return Err(error(
            ErrorCode::IoError,
            "http deadline expired",
            "http_deadline_expired",
        ));
    }
    let builder = request_builder.timeout(remaining);
    let response = if cancellation.is_some() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let permit = Permit::reserve(&NETWORK, 16)?;
        std::thread::Builder::new()
            .spawn(move || {
                let _permit = permit;
                let _ = sender.send(builder.send());
            })
            .map_err(|_| transport())?;
        loop {
            poll(end, cancellation)?;
            match receiver.recv_timeout(slice(end)) {
                Ok(response) => break response,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(transport()),
            }
        }
    } else {
        builder.send()
    };
    poll(end, cancellation)?;
    let response = response.map_err(|err| {
        if err.is_timeout() {
            error(
                ErrorCode::IoError,
                "http deadline expired",
                "http_deadline_expired",
            )
        } else {
            transport()
        }
    })?;
    let status = response.status();
    if status.is_redirection() {
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(redirect_refused)?;
        let next = if wefton_release_redirect {
            super::transfer_policy::wefton_release_redirect(&request.source_ref, location)?
        } else {
            let declared = request
                .declared_redirect_host
                .as_deref()
                .ok_or_else(redirect_refused)?;
            validate_redirect(&request.source_ref, location, declared)
                .map_err(|_| redirect_refused())?
        };
        return Ok(RunOutcome::Redirect(next));
    }
    if range_from.is_some_and(|n| n > 0) {
        if status.as_u16() == 206 {
            let start = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(content_range_start);
            if start != range_from {
                return Ok(RunOutcome::Restart);
            }
        } else if matches!(status.as_u16(), 200 | 416) {
            return Ok(RunOutcome::Restart);
        } else if !status.is_success() {
            // A 404 or 410 means the vendor no longer has these bytes, not
            // that the network is down; the caller tells them apart so a
            // fetch walk can try the next candidate instead of stopping.
            return Err(if matches!(status.as_u16(), 404 | 410) {
                gone(status.as_u16())
            } else {
                error(
                    ErrorCode::IoError,
                    "http release unavailable",
                    "release_unavailable",
                )
            });
        }
    } else if !status.is_success() || status.as_u16() == 206 {
        // Fresh requests tell gone apart the same way resumes do: a 404 or
        // 410 means the vendor no longer has these bytes, not that the
        // network is down.
        return Err(if matches!(status.as_u16(), 404 | 410) {
            gone(status.as_u16())
        } else {
            error(
                ErrorCode::IoError,
                "http release unavailable",
                "release_unavailable",
            )
        });
    }
    poll(end, cancellation)?;
    // Only the caller owns the output and lock. A stalled blocking read
    // cannot keep either alive after cancellation or write any more bytes.
    let permit = Permit::reserve(&NETWORK, 16)?;
    {
        let (sender, receiver) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        std::thread::Builder::new()
            .spawn(move || {
                let _permit = permit;
                let mut response = response;
                let mut buffer = [0u8; 8192];
                while !reader_stop.load(Ordering::Relaxed) {
                    let chunk = response.read(&mut buffer).map(|n| buffer[..n].to_vec());
                    let finished = chunk.as_ref().map_or(true, Vec::is_empty);
                    if sender.send(chunk).is_err() || finished {
                        break;
                    }
                }
            })
            .map_err(|_| transport())?;
        let mut reader = ChannelReader {
            receiver,
            end,
            cancellation,
        };
        let result = copy_stream(
            &mut reader,
            file,
            request.max_bytes,
            end,
            cancellation,
            state,
        )
        .and_then(|()| {
            poll(end, cancellation)?;
            Ok(())
        });
        stop.store(true, Ordering::Relaxed);
        drop(reader);
        result?;
    }
    Ok(RunOutcome::Done)
}

struct ChannelReader<'a> {
    receiver: Receiver<io::Result<Vec<u8>>>,
    end: Option<Instant>,
    cancellation: Option<&'a dyn CancellationState>,
}

impl Read for ChannelReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        // A quiet 250 ms slice is not a failure: a large body legitimately
        // arrives with multi-second gaps. Keep waiting for the next chunk
        // until it arrives, the reader dies, or the one deadline runs out.
        loop {
            if self.cancellation.is_some_and(|c| c.is_cancelled()) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "http transfer cancelled",
                ));
            }
            if self.end.is_some_and(|end| Instant::now() >= end) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "http deadline expired",
                ));
            }
            let timeout = slice(self.end);
            match self.receiver.recv_timeout(timeout) {
                Ok(Ok(bytes)) if bytes.len() <= output.len() => {
                    output[..bytes.len()].copy_from_slice(&bytes);
                    return Ok(bytes.len());
                }
                Ok(Ok(_)) => return Err(io::Error::other("chunk exceeds buffer")),
                Ok(Err(err)) => return Err(err),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("reader disconnected"));
                }
            }
        }
    }
}

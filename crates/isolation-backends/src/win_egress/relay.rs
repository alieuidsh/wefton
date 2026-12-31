use std::collections::BTreeMap;
use std::collections::HashSet;
use std::io::Read;
#[cfg(test)]
use std::io::Write;
#[cfg(test)]
use std::net::TcpListener;
#[cfg(test)]
use std::net::TcpStream;
#[cfg(test)]
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;

#[cfg(windows)]
#[path = "relay_native.rs"]
mod native;

pub const INTERNAL_FLAG: &str = "--wefton-win-relay";

pub const READINESS_MAGIC: [u8; 4] = *b"WFR1";
pub const READINESS_LEN: usize = 8;
pub const MAX_FORWARDERS: usize = 16;
pub const PUMP_CHUNK_BYTES: usize = 8 * 1024;
pub const READINESS_TIMEOUT: Duration = Duration::from_secs(10);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
pub const HELPER_ENV_NAMES: [&str; 10] = [
    "SystemRoot",
    "windir",
    "ComSpec",
    "PATHEXT",
    "PATH",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "TEMP",
    "TMP",
];

const PROXY_NAMES_CI: [&str; 4] = ["HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY", "ALL_PROXY"];
const FORBIDDEN_EXACT_CI: [&str; 2] = ["META_API_KEY", "CODEX_HOME"];

fn relay_fail(stage: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("relay_start_failed".to_string()),
            ),
            ("stage".to_string(), JsonValue::String(stage.to_string())),
        ]),
    }
}

#[cfg(test)]
fn stage_of(error: &WeftonError) -> &str {
    match error.details.get("stage") {
        Some(JsonValue::String(stage)) => stage.as_str(),
        _ => "<no-stage>",
    }
}

fn is_valid_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

pub const G5A_UNAVAILABLE_STAGE: &str = "g5a_endpoint_unavailable";

static LIVE_PIPE_IDS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[cfg(test)]
fn claim_pipe_id(pipe_id: &str) -> Result<(), WeftonError> {
    let mut live = LIVE_PIPE_IDS.lock().map_err(|_| {
        relay_fail(
            "pipe_registry_poisoned",
            "relay pipe registry is unavailable",
        )
    })?;
    if !live.insert(pipe_id.to_string()) {
        return Err(relay_fail(
            "pipe_id_in_use",
            "relay pipe id is already live; first instance wins",
        ));
    }
    Ok(())
}

fn release_pipe_id(pipe_id: &str) {
    if let Ok(mut live) = LIVE_PIPE_IDS.lock() {
        live.remove(pipe_id);
    }
}

pub fn validate_sid(sid: &[u8]) -> Result<(), WeftonError> {
    let valid = sid.len() >= 8
        && sid.len() <= 68
        && sid[0] == 1
        && usize::from(sid[1]) <= 15
        && sid.len() == 8 + 4 * usize::from(sid[1]);
    if valid {
        Ok(())
    } else {
        Err(relay_fail(
            "invalid_sid",
            "relay SID bytes are not a well-formed SID",
        ))
    }
}

fn validate_token(value: &str, what: &str, extra: fn(u8) -> bool) -> Result<(), WeftonError> {
    if value.is_empty() || value.len() > 128 {
        return Err(relay_fail(
            "invalid_token",
            &format!("relay {what} must be 1..=128 characters"),
        ));
    }
    if !value.bytes().all(|b| is_valid_token_char(b) || extra(b)) {
        return Err(relay_fail(
            "invalid_token",
            &format!("relay {what} uses characters outside its allowed set"),
        ));
    }
    Ok(())
}

pub fn validate_pipe_id(pipe_id: &str) -> Result<(), WeftonError> {
    validate_token(pipe_id, "pipe id", |_| false)
}

pub fn validate_space_id(space: &str) -> Result<(), WeftonError> {
    validate_token(space, "space identity", |b| b == b'.')
}

pub fn validate_helper_executable(path: &std::path::Path) -> Result<(), WeftonError> {
    if !path.is_absolute() {
        return Err(relay_fail(
            "helper_not_absolute",
            "relay helper executable must be an absolute path",
        ));
    }
    if !path.is_file() {
        return Err(relay_fail(
            "helper_not_found",
            "relay helper executable is not an existing file",
        ));
    }
    Ok(())
}

fn upper_name(name: &str) -> String {
    name.to_uppercase()
}

pub fn validate_helper_env(env: &ChildEnvironment) -> Result<(), WeftonError> {
    let mut seen: HashSet<String> = HashSet::new();
    for name in env.keys() {
        let upper = upper_name(name);
        if !seen.insert(upper.clone()) {
            return Err(relay_fail(
                "duplicate_env_name",
                "relay helper env has a case-variant duplicate name",
            ));
        }
        if PROXY_NAMES_CI.contains(&upper.as_str()) {
            return Err(relay_fail(
                "proxy_in_helper_env",
                "relay helper env must not carry proxy variables",
            ));
        }
        if FORBIDDEN_EXACT_CI.contains(&upper.as_str()) {
            return Err(relay_fail(
                "forbidden_in_helper_env",
                "relay helper env must not carry secret or home variables",
            ));
        }
        if upper.starts_with("WEFTON_") {
            return Err(relay_fail(
                "worker_state_in_helper_env",
                "relay helper env must not carry worker state",
            ));
        }
    }
    let expected: HashSet<String> = HELPER_ENV_NAMES.iter().map(|n| upper_name(n)).collect();
    if seen != expected {
        return Err(relay_fail(
            "helper_env_names",
            "relay helper env must carry exactly the ten I2 names",
        ));
    }
    Ok(())
}

pub fn build_helper_env(
    system_root: &str,
    system_path: &str,
    profile_dir: &str,
) -> ChildEnvironment {
    BTreeMap::from([
        ("SystemRoot".to_string(), system_root.to_string()),
        ("windir".to_string(), system_root.to_string()),
        (
            "ComSpec".to_string(),
            format!(r"{system_root}\System32\cmd.exe"),
        ),
        ("PATHEXT".to_string(), ".COM;.EXE;.BAT;.CMD".to_string()),
        ("PATH".to_string(), system_path.to_string()),
        ("USERPROFILE".to_string(), profile_dir.to_string()),
        ("LOCALAPPDATA".to_string(), format!(r"{profile_dir}\Local")),
        ("APPDATA".to_string(), format!(r"{profile_dir}\Roaming")),
        ("TEMP".to_string(), format!(r"{profile_dir}\Temp")),
        ("TMP".to_string(), format!(r"{profile_dir}\Temp")),
    ])
}

pub fn loopback_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub fn proxy_env_for_space(port: u16) -> ChildEnvironment {
    let url = loopback_url(port);
    BTreeMap::from([
        ("HTTPS_PROXY".to_string(), url.clone()),
        ("HTTP_PROXY".to_string(), url),
        ("NO_PROXY".to_string(), String::new()),
    ])
}

pub fn merge_proxy_env_case_insensitive(base: &ChildEnvironment, port: u16) -> ChildEnvironment {
    let mut merged = ChildEnvironment::new();
    for (name, value) in base {
        if PROXY_NAMES_CI.contains(&upper_name(name).as_str()) {
            continue;
        }
        merged.insert(name.clone(), value.clone());
    }
    merged.extend(proxy_env_for_space(port));
    merged
}

pub fn encode_readiness(port: u16) -> [u8; 8] {
    let mut out = [0u8; READINESS_LEN];
    out[0..4].copy_from_slice(&READINESS_MAGIC);
    out[4..6].copy_from_slice(&port.to_le_bytes());
    out
}

pub fn decode_readiness(exact: &[u8]) -> Result<u16, WeftonError> {
    if exact.len() != READINESS_LEN {
        return Err(relay_fail(
            "readiness_wrong_length",
            "readiness record must be exactly eight bytes",
        ));
    }
    if exact[0..4] != READINESS_MAGIC {
        return Err(relay_fail(
            "readiness_bad_magic",
            "readiness record has the wrong magic",
        ));
    }
    let port = u16::from_le_bytes([exact[4], exact[5]]);
    if port == 0 {
        return Err(relay_fail(
            "readiness_zero_port",
            "readiness record carries a zero port",
        ));
    }
    if exact[6] != 0 || exact[7] != 0 {
        return Err(relay_fail(
            "readiness_trailing_nonzero",
            "readiness record trailing bytes must be zero",
        ));
    }
    Ok(port)
}

pub fn read_readiness<R>(reader: R, deadline: Instant) -> Result<u16, WeftonError>
where
    R: Read + Send + 'static,
{
    if Instant::now() >= deadline {
        return Err(relay_fail(
            "readiness_timeout",
            "readiness record did not arrive before the deadline",
        ));
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("win-relay-readiness".to_string())
        .spawn(move || {
            let mut reader = reader;
            let mut buf = [0u8; READINESS_LEN];
            let outcome: Result<[u8; READINESS_LEN], std::io::Error> = (|| {
                reader.read_exact(&mut buf)?;
                let mut extra = [0u8; 1];
                match reader.read(&mut extra)? {
                    0 => Ok(buf),
                    _ => Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "trailing readiness bytes",
                    )),
                }
            })();
            let _ = tx.send(outcome);
        })
        .map_err(|_| relay_fail("readiness_spawn_failed", "readiness reader did not start"))?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let outcome = rx.recv_timeout(remaining).map_err(|_| {
        relay_fail(
            "readiness_timeout",
            "readiness record did not arrive before the deadline",
        )
    })?;
    let record = outcome.map_err(|error| match error.kind() {
        std::io::ErrorKind::UnexpectedEof => {
            relay_fail("readiness_truncated", "readiness record ended early")
        }
        std::io::ErrorKind::InvalidData => relay_fail(
            "readiness_trailing_bytes",
            "readiness record has trailing bytes",
        ),
        _ => relay_fail("readiness_io", "readiness pipe read failed"),
    })?;
    decode_readiness(&record)
}

#[cfg(test)]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ServeStats {
    pub accepted: u64,
    pub rejected_full: u64,
    pub rejected_remote: u64,
    pub peak_active: u64,
}

#[cfg(test)]
pub fn is_same_space_peer(addr: &std::net::SocketAddr) -> bool {
    addr.ip().is_loopback()
}

#[cfg(test)]
pub fn bind_loopback() -> std::io::Result<TcpListener> {
    TcpListener::bind("127.0.0.1:0")
}

#[cfg(test)]
fn pump_connection(mut stream: TcpStream, active: &Arc<AtomicUsize>) {
    let _ = stream.set_read_timeout(Some(IDLE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IDLE_TIMEOUT));
    let mut chunk = [0u8; PUMP_CHUNK_BYTES];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&chunk[..n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
pub fn run_relay_service(
    listener: TcpListener,
    shutdown: &mpsc::Receiver<()>,
    served_port: &Arc<AtomicU64>,
) -> ServeStats {
    listener
        .set_nonblocking(true)
        .expect("relay listener must support nonblocking accept");
    if let Ok(addr) = listener.local_addr()
        && addr.ip().is_loopback()
    {
        served_port.store(u64::from(addr.port()), std::sync::atomic::Ordering::SeqCst);
    }
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut stats = ServeStats::default();
    let mut pumps: Vec<(std::thread::JoinHandle<()>, TcpStream)> = Vec::new();
    loop {
        pumps.retain(|(handle, _socket)| !handle.is_finished());
        if shutdown.try_recv().is_ok() {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                if !is_same_space_peer(&peer) {
                    stats.rejected_remote += 1;
                    drop(stream);
                    continue;
                }
                if stream.set_nonblocking(false).is_err() {
                    drop(stream);
                    continue;
                }
                let count = active.load(std::sync::atomic::Ordering::SeqCst);
                if count >= MAX_FORWARDERS {
                    stats.rejected_full += 1;
                    drop(stream);
                    continue;
                }
                match stream.try_clone() {
                    Ok(clone) => {
                        let count = active.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        peak.fetch_max(count, std::sync::atomic::Ordering::SeqCst);
                        stats.accepted += 1;
                        let active = Arc::clone(&active);
                        let handle = std::thread::spawn(move || pump_connection(stream, &active));
                        pumps.push((handle, clone));
                    }
                    Err(_) => {
                        stats.rejected_full += 1;
                        drop(stream);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    for (_handle, socket) in &pumps {
        let _ = socket.shutdown(std::net::Shutdown::Both);
    }
    for (handle, _socket) in pumps {
        let _ = handle.join();
    }
    stats.peak_active = peak.load(std::sync::atomic::Ordering::SeqCst) as u64;
    stats
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperArgs {
    pub pipe_id: String,
    pub space: String,
}

pub fn parse_helper_args(argv: &[String]) -> Result<HelperArgs, WeftonError> {
    if argv.first().map(String::as_str) != Some(INTERNAL_FLAG) {
        return Err(relay_fail(
            "helper_flag",
            "relay helper requires the internal relay flag",
        ));
    }
    if argv.len() != 5 || argv[1] != "--pipe-id" || argv[3] != "--space" {
        return Err(relay_fail(
            "helper_argv",
            "relay helper argv must be --pipe-id <id> --space <identity>",
        ));
    }
    validate_pipe_id(&argv[2])?;
    validate_space_id(&argv[4])?;
    Ok(HelperArgs {
        pipe_id: argv[2].clone(),
        space: argv[4].clone(),
    })
}

fn current_process_env() -> ChildEnvironment {
    std::env::vars().collect()
}

pub fn run_helper_and_exit(argv: &[String]) -> ! {
    std::process::exit(run_helper(argv));
}

fn run_helper(argv: &[String]) -> i32 {
    run_helper_inner(argv)
}

#[cfg(test)]
fn watch_reader_until_eof<R>(reader: R, shutdown_tx: mpsc::Sender<()>)
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut chunk = [0u8; PUMP_CHUNK_BYTES];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = shutdown_tx.send(());
    });
}

fn run_helper_inner(argv: &[String]) -> i32 {
    let args = match argv
        .get(..5)
        .ok_or(())
        .and_then(|args| parse_helper_args(args).map_err(|_| ()))
    {
        Ok(args) => args,
        Err(_) => {
            wefton_foundation::eprintln_clean!("error: relay_start_failed stage=helper_argv");
            return 1;
        }
    };
    if validate_helper_env(&current_process_env()).is_err() {
        wefton_foundation::eprintln_clean!("error: relay_start_failed stage=helper_env");
        return 1;
    }
    #[cfg(windows)]
    if let Some(options) = native::HelperOptions::parse(&args.pipe_id, &argv[5..]) {
        if native::serve(options).is_ok() {
            return 0;
        }
        wefton_foundation::eprintln_clean!(
            "error: relay_start_failed stage=relay_io: Windows relay did not become ready / Windows 轉送未就緒"
        );
        return 1;
    }
    wefton_foundation::eprintln_clean!(
        "error: relay_start_failed stage={} pipe_id={} space={}: G5A host endpoint is not available on this branch",
        G5A_UNAVAILABLE_STAGE,
        args.pipe_id,
        args.space
    );
    1
}

pub struct RelayStartRequest<'a> {
    pub job: &'a wefton_process::win_process::JobObject,
    pub sid: &'a [u8],
    pub helper_exe: &'a std::path::Path,
    pub pipe_id: &'a str,
    pub space: &'a str,
    pub env: &'a ChildEnvironment,
    pub deadline: Instant,
    #[cfg(windows)]
    pub authority: Option<RelayAuthority<'a>>,
}

#[cfg(windows)]
pub struct RelayAuthority<'a> {
    pub(crate) endpoint: super::EgressSpec,
    pub(crate) helper_image: &'a std::fs::File,
    pub(crate) cwd: &'a std::path::Path,
    pub(crate) turn_end: Instant,
}

pub struct WindowsRelay {
    port: u16,
    pipe_id: String,
    space: String,
    #[cfg(windows)]
    life: Option<native::RelayLife>,
}

impl std::fmt::Debug for WindowsRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsRelay")
            .field("port", &self.port)
            .field("pipe_id", &self.pipe_id)
            .field("space", &self.space)
            .finish_non_exhaustive()
    }
}

impl Drop for WindowsRelay {
    fn drop(&mut self) {
        release_pipe_id(&self.pipe_id);
    }
}

impl WindowsRelay {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn pipe_id(&self) -> &str {
        &self.pipe_id
    }

    pub fn space(&self) -> &str {
        &self.space
    }

    pub fn start(request: &RelayStartRequest<'_>) -> Result<Self, WeftonError> {
        validate_sid(request.sid)?;
        validate_pipe_id(request.pipe_id)?;
        validate_space_id(request.space)?;
        validate_helper_executable(request.helper_exe)?;
        validate_helper_env(request.env)?;
        if Instant::now() >= request.deadline {
            return Err(relay_fail(
                "readiness_timeout",
                "relay deadline already expired",
            ));
        }
        let _ = request.job;
        #[cfg(windows)]
        if let Some(authority) = request.authority.as_ref() {
            return native::start(request, authority);
        }
        Err(relay_fail(
            G5A_UNAVAILABLE_STAGE,
            "G5A host endpoint is not available on this branch; relay start refused",
        ))
    }

    #[cfg(windows)]
    pub fn close(&mut self, deadline: Instant) -> Result<(), WeftonError> {
        self.life
            .as_mut()
            .map_or(Ok(()), |life| life.close(deadline))
    }

    #[cfg(windows)]
    pub fn ready(&self) -> bool {
        self.life.as_ref().is_some_and(native::RelayLife::ready)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const GOOD_SID: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0];

    fn reason_of(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.as_str(),
            _ => "<no-reason>",
        }
    }

    fn fixture_env() -> ChildEnvironment {
        build_helper_env(
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Profile\Packages\tag\AC",
        )
    }

    fn fixture_request<'a>(
        job: &'a wefton_process::win_process::JobObject,
        helper_exe: &'a std::path::Path,
        pipe_id: &'a str,
        space: &'a str,
        env: &'a ChildEnvironment,
    ) -> RelayStartRequest<'a> {
        RelayStartRequest {
            job,
            sid: &GOOD_SID,
            helper_exe,
            pipe_id,
            space,
            env,
            deadline: Instant::now() + Duration::from_secs(30),
            #[cfg(windows)]
            authority: None,
        }
    }

    fn start_service() -> (
        u16,
        mpsc::Sender<()>,
        std::thread::JoinHandle<ServeStats>,
        Arc<AtomicU64>,
    ) {
        let listener = bind_loopback().expect("fixture binds 127.0.0.1:0");
        let port = listener.local_addr().expect("fixture port").port();
        assert_ne!(port, 0, "fixture port must be nonzero");
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let served = Arc::new(AtomicU64::new(0));
        let served_clone = Arc::clone(&served);
        let handle =
            std::thread::spawn(move || run_relay_service(listener, &shutdown_rx, &served_clone));
        (port, shutdown_tx, handle, served)
    }

    fn connect(port: u16) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("fixture connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("fixture read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .expect("fixture write timeout");
        stream
    }

    fn echo_roundtrip(stream: &mut TcpStream, payload: &[u8], stage: &str) {
        let mut reader = stream.try_clone().expect("clone reader");
        let mut writer = stream.try_clone().expect("clone writer");
        let expected = payload.to_vec();
        let stage = stage.to_string();
        let writer_stage = stage.clone();
        let writer_thread = std::thread::spawn(move || {
            let mut sent = 0;
            while sent < expected.len() {
                let end = (sent + PUMP_CHUNK_BYTES).min(expected.len());
                writer
                    .write_all(&expected[sent..end])
                    .unwrap_or_else(|_| panic!("fixture writes at {writer_stage}"));
                sent = end;
            }
        });
        let mut received = vec![0u8; payload.len()];
        reader
            .read_exact(&mut received)
            .unwrap_or_else(|_| panic!("fixture reads echo at {stage}"));
        writer_thread.join().expect("writer joins");
        assert_eq!(received, payload, "echo bytes must match both directions");
    }

    #[test]
    fn loopback_precondition() {
        let listener = bind_loopback().expect("fixture binds 127.0.0.1:0");
        let port = listener.local_addr().expect("fixture port").port();
        let accepted = std::thread::spawn(move || {
            let (mut stream, peer) = listener.accept().expect("fixture accepts");
            assert!(is_same_space_peer(&peer), "accepted peer is loopback");
            let mut chunk = [0u8; 64];
            let mut received = Vec::new();
            while received.len() < 17 {
                match stream.read(&mut chunk).expect("fixture reads") {
                    0 => break,
                    n => received.extend_from_slice(&chunk[..n]),
                }
            }
            stream
                .write_all(&received)
                .expect("fixture echoes without the service");
        });
        let mut client = connect(port);
        client
            .write_all(b"ping-precondition")
            .expect("fixture writes");
        let mut echoed = [0u8; 17];
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        client
            .read_exact(&mut echoed)
            .expect("loopback carries bytes both ways");
        assert_eq!(&echoed, b"ping-precondition");
        accepted.join().expect("acceptor joins");
    }

    #[test]
    fn real_peer() {
        let (port, shutdown_tx, handle, _) = start_service();
        assert_eq!(
            decode_readiness(&encode_readiness(port)).expect("roundtrip"),
            port
        );
        let mut peer = connect(port);
        echo_roundtrip(&mut peer, b"hello-relay-bytes", "real-peer-small");
        let big: Vec<u8> = (0..1_048_576).map(|i| (i % 251) as u8).collect();
        echo_roundtrip(&mut peer, &big, "real-peer-1mib");
        drop(peer);
        shutdown_tx.send(()).expect("shutdown is signalled");
        let stats = handle.join().expect("service joins");
        assert!(stats.accepted >= 1, "service must accept the peer");
        assert_eq!(stats.rejected_remote, 0, "no remote peer is possible");
        assert!(
            stats.peak_active <= MAX_FORWARDERS as u64,
            "at most 16 concurrent forwarders"
        );
    }

    #[test]
    fn direct_denial() {
        let base = fixture_env();
        assert!(validate_helper_env(&base).is_ok());
        for (name, value) in [
            ("META_API_KEY", "sk-secret"),
            ("CODEX_HOME", r"C:\home"),
            ("HTTPS_PROXY", "http://127.0.0.1:9"),
            ("http_proxy", "http://127.0.0.1:9"),
            ("NO_PROXY", "example.com"),
            ("ALL_PROXY", "http://127.0.0.1:9"),
            ("all_proxy", "http://127.0.0.1:9"),
            ("WEFTON_TEST_SECRET", "sk-secret"),
        ] {
            let mut poisoned = base.clone();
            poisoned.insert(name.to_string(), value.to_string());
            assert!(
                validate_helper_env(&poisoned).is_err(),
                "helper env must refuse {name}"
            );
        }
        let mut missing = base.clone();
        missing.remove("TEMP");
        assert!(validate_helper_env(&missing).is_err());
        let mut extra = base.clone();
        extra.insert("EXTRA_TOOL".to_string(), "x".to_string());
        assert!(validate_helper_env(&extra).is_err());
        let mut dup_case = base.clone();
        dup_case.insert("path".to_string(), "lowercase duplicate".to_string());
        assert!(validate_helper_env(&dup_case).is_err());
        assert!(validate_sid(&GOOD_SID).is_ok());
        for bad in [
            vec![],
            vec![9u8, 9, 9],
            vec![2u8, 0, 0, 0, 0, 0, 0, 5],
            vec![1u8, 16, 0, 0, 0, 0, 0, 5],
        ] {
            assert!(validate_sid(&bad).is_err());
        }
        assert!(validate_pipe_id("g5b-opaque-1_9").is_ok());
        let long_pipe_id = "x".repeat(129);
        for bad in [
            String::new(),
            "has space".to_string(),
            "has/slash".to_string(),
            "has.dot".to_string(),
            long_pipe_id,
        ] {
            assert!(validate_pipe_id(&bad).is_err(), "pipe id refused: {bad:?}");
        }
        assert!(validate_space_id("space.1_A-9").is_ok());
        assert!(validate_space_id("").is_err());
        assert!(validate_helper_executable(std::path::Path::new("relative.exe")).is_err());
        assert!(
            validate_helper_executable(std::path::Path::new("/definitely/not/here.exe")).is_err()
        );
        assert!(!is_same_space_peer(&"8.8.8.8:80".parse().expect("addr")));
        assert!(!is_same_space_peer(&"10.0.0.2:443".parse().expect("addr")));
        assert!(is_same_space_peer(&"127.0.0.1:1".parse().expect("addr")));
        let merged = merge_proxy_env_case_insensitive(&base, 1234);
        assert_eq!(
            merged.get("HTTPS_PROXY").map(String::as_str),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(
            merged.get("HTTP_PROXY").map(String::as_str),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(merged.get("NO_PROXY").map(String::as_str), Some(""));
        assert!(
            !merged.keys().any(|k| k.to_uppercase() == "ALL_PROXY"),
            "no inherited ALL_PROXY"
        );
        assert!(
            !merged
                .keys()
                .any(|k| k != "HTTPS_PROXY" && k.to_uppercase() == "HTTPS_PROXY"),
            "no lowercase proxy duplicates"
        );
        let mut with_proxy = base.clone();
        with_proxy.insert("https_proxy".to_string(), "http://old:9".to_string());
        with_proxy.insert("ALL_PROXY".to_string(), "http://old:9".to_string());
        let merged = merge_proxy_env_case_insensitive(&with_proxy, 4321);
        assert_eq!(
            merged.get("HTTPS_PROXY").map(String::as_str),
            Some("http://127.0.0.1:4321")
        );
        assert!(
            !merged.keys().any(|k| k.to_uppercase() == "ALL_PROXY"),
            "inherited ALL_PROXY is dropped"
        );
    }

    #[test]
    fn ready_validation() {
        for port in [1u16, 80, 443, 8080, 65535] {
            let record = encode_readiness(port);
            assert_eq!(&record[0..4], &READINESS_MAGIC);
            assert_eq!(&record[6..8], &[0, 0]);
            assert_eq!(decode_readiness(&record).expect("valid record"), port);
        }
        assert_eq!(
            reason_of(&decode_readiness(&[0u8; 7]).expect_err("short")),
            "relay_start_failed"
        );
        assert_eq!(
            reason_of(&decode_readiness(&[0u8; 9]).expect_err("long")),
            "relay_start_failed"
        );
        let mut bad_magic = encode_readiness(99);
        bad_magic[0] = b'X';
        assert!(decode_readiness(&bad_magic).is_err());
        let mut zero_port = encode_readiness(1);
        zero_port[4] = 0;
        zero_port[5] = 0;
        assert!(decode_readiness(&zero_port).is_err());
        let mut trailing = encode_readiness(7);
        trailing[7] = 1;
        assert!(decode_readiness(&trailing).is_err());
        let good = encode_readiness(4242);
        let port = read_readiness(
            Cursor::new(good.to_vec()),
            Instant::now() + Duration::from_secs(60),
        )
        .expect("exact record then EOF");
        assert_eq!(port, 4242);
        let mut repeated = good.to_vec();
        repeated.extend_from_slice(&good);
        assert!(
            reason_of(
                &read_readiness(
                    Cursor::new(repeated),
                    Instant::now() + Duration::from_secs(60)
                )
                .expect_err("repeated record refused")
            ) == "relay_start_failed"
        );
        assert!(
            read_readiness(
                Cursor::new(good[..5].to_vec()),
                Instant::now() + Duration::from_secs(60)
            )
            .is_err(),
            "truncated record refused"
        );
        assert!(
            read_readiness(
                Cursor::new(Vec::new()),
                Instant::now() + Duration::from_secs(60)
            )
            .is_err(),
            "empty record refused"
        );
        assert!(
            read_readiness(
                Cursor::new(good.to_vec()),
                Instant::now() - Duration::from_secs(1)
            )
            .is_err(),
            "expired deadline refused"
        );
        let gate = TcpListener::bind("127.0.0.1:0").expect("gate binds");
        let gate_port = gate.local_addr().expect("gate port").port();
        let held = TcpStream::connect(("127.0.0.1", gate_port)).expect("gate connects");
        let (_server, _) = gate.accept().expect("gate accepts");
        let timeout = read_readiness(held, Instant::now() + Duration::from_millis(150));
        assert_eq!(
            reason_of(&timeout.expect_err("silent pipe times out")),
            "relay_start_failed"
        );
        assert!(parse_helper_args(&["--wefton-win-relay".to_string()]).is_err());
        assert!(
            parse_helper_args(&[
                "--wefton-win-relay".to_string(),
                "--pipe-id".to_string(),
                "ok-id".to_string(),
                "--space".to_string(),
                "space.1".to_string(),
                "extra".to_string(),
            ])
            .is_err(),
            "no CLI starts on helper failure: extras refused"
        );
        let parsed = parse_helper_args(&[
            "--wefton-win-relay".to_string(),
            "--pipe-id".to_string(),
            "ok-id".to_string(),
            "--space".to_string(),
            "space.1".to_string(),
        ])
        .expect("exact helper argv parses");
        assert_eq!(parsed.pipe_id, "ok-id");
        assert_eq!(parsed.space, "space.1");
    }

    #[test]
    fn caps_and_broken_pipe() {
        let (port, shutdown_tx, handle, _) = start_service();
        let mut holders = Vec::new();
        for _ in 0..MAX_FORWARDERS {
            holders.push(connect(port));
        }
        for (index, holder) in holders.iter_mut().enumerate() {
            let stage = format!("caps-holder-{index}");
            echo_roundtrip(holder, b"slot-warm", &stage);
        }
        let mut seventeenth = connect(port);
        seventeenth
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut one = [0u8; 1];
        match seventeenth.read(&mut one) {
            Ok(0) => {}
            Ok(_) => panic!("17th socket must carry no forwarder bytes"),
            Err(error) => panic!("17th socket must close promptly: {error}"),
        }
        drop(seventeenth);
        holders.pop();
        std::thread::sleep(Duration::from_millis(300));
        let mut replacement = connect(port);
        echo_roundtrip(&mut replacement, b"slot-freed", "caps-slot-freed");
        drop(replacement);
        let mut noisy = connect(port);
        let bulk: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();
        let _ = noisy.write_all(&bulk[..40_000]);
        drop(noisy);
        std::thread::sleep(Duration::from_millis(300));
        let mut survivor = connect(port);
        echo_roundtrip(&mut survivor, b"still-serving", "caps-still-serving");
        drop(holders);
        drop(survivor);
        shutdown_tx.send(()).expect("shutdown is signalled");
        let stats = handle.join().expect("service joins");
        assert!(
            stats.peak_active <= MAX_FORWARDERS as u64,
            "never more than 16 forwarders"
        );
        assert!(
            stats.rejected_full >= 1,
            "17th concurrent socket is refused"
        );
    }

    #[test]
    fn parent_exit() {
        let (port, shutdown_tx, handle, _) = start_service();
        let mut holder = connect(port);
        echo_roundtrip(&mut holder, b"before-owner-death", "parent-exit-echo");
        let stdin_gate = TcpListener::bind("127.0.0.1:0").expect("stdin gate binds");
        let stdin_port = stdin_gate.local_addr().expect("stdin port").port();
        let mut stdin_writer =
            TcpStream::connect(("127.0.0.1", stdin_port)).expect("stdin connects");
        let (stdin_reader, _) = stdin_gate.accept().expect("stdin accepts");
        watch_reader_until_eof(stdin_reader, shutdown_tx);
        stdin_writer
            .write_all(&[7u8; 100_000])
            .expect("owner writes before death");
        drop(stdin_writer);
        handle.join().expect("service joins after owner death");
        holder
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut one = [0u8; 1];
        assert_eq!(
            holder.read(&mut one).expect("holder sees close"),
            0,
            "owner death stops the pipe"
        );
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            panic!("listener is gone after owner death");
        }
    }

    #[test]
    fn job_close() {
        assert!(claim_pipe_id("g5b-drop-teardown").is_ok());
        #[cfg(target_os = "windows")]
        let job = wefton_process::win_process::create_job().expect("job creates");
        #[cfg(not(target_os = "windows"))]
        let job = wefton_process::win_process::JobObject {};
        {
            let relay = WindowsRelay {
                port: 4321,
                pipe_id: "g5b-drop-teardown".to_string(),
                space: "space.1".to_string(),
                #[cfg(windows)]
                life: None,
            };
            assert_eq!(relay.port(), 4321);
            drop(relay);
        }
        assert!(
            claim_pipe_id("g5b-drop-teardown").is_ok(),
            "drop must release the pipe-id claim"
        );
        release_pipe_id("g5b-drop-teardown");
        #[cfg(target_os = "windows")]
        {
            match wefton_process::win_process::verify_job(&job).expect("job verifies") {
                wefton_process::win_process::JobVerification::ActiveProcesses(0) => {}
                other => panic!("job must be empty after relay drop teardown: {other:?}"),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            use wefton_foundation::core_error::ErrorCode;
            assert_eq!(
                wefton_process::win_process::create_job()
                    .expect_err("no job off windows")
                    .code,
                ErrorCode::Unsupported
            );
            assert_eq!(
                wefton_process::win_process::verify_job(&job)
                    .expect_err("no verify off windows")
                    .code,
                ErrorCode::Unsupported
            );
        }
    }

    #[test]
    fn product_path_refuses_without_g5a() {
        #[cfg(target_os = "windows")]
        let job = wefton_process::win_process::create_job().expect("job creates");
        #[cfg(not(target_os = "windows"))]
        let job = wefton_process::win_process::JobObject {};
        let exe = std::env::current_exe().expect("current exe");
        let env = fixture_env();
        let request = fixture_request(&job, &exe, "g5b-no-g5a", "space.1", &env);
        for _ in 0..2 {
            let error = WindowsRelay::start(&request).expect_err("product start must refuse");
            assert_eq!(reason_of(&error), "relay_start_failed");
            assert_eq!(stage_of(&error), G5A_UNAVAILABLE_STAGE);
        }
        let expired = RelayStartRequest {
            deadline: Instant::now() - Duration::from_secs(1),
            ..fixture_request(&job, &exe, "g5b-no-g5a", "space.1", &env)
        };
        assert_eq!(
            stage_of(&WindowsRelay::start(&expired).expect_err("deadline first")),
            "readiness_timeout"
        );
        let argv: Vec<String> = vec![
            INTERNAL_FLAG.to_string(),
            "--pipe-id".to_string(),
            "g5b-no-g5a".to_string(),
            "--space".to_string(),
            "space.1".to_string(),
        ];
        assert_eq!(
            run_helper(&argv),
            1,
            "product helper must refuse, never serve echo"
        );
        assert_eq!(
            run_helper(&[INTERNAL_FLAG.to_string()]),
            1,
            "malformed helper argv refused, no CLI fallthrough"
        );
    }

    #[test]
    fn sequential_connections_reap_finished_pumps() {
        let (port, shutdown_tx, handle, _) = start_service();
        for index in 0..40 {
            let mut conn = connect(port);
            let stage = format!("seq-{index}");
            echo_roundtrip(&mut conn, b"seq", &stage);
            drop(conn);
        }
        std::thread::sleep(Duration::from_millis(300));
        let mut conn = connect(port);
        echo_roundtrip(&mut conn, b"after-seq", "seq-after");
        drop(conn);
        shutdown_tx.send(()).expect("shutdown is signalled");
        let stats = handle.join().expect("service joins after sequential load");
        assert!(stats.accepted >= 41, "all sequential peers served");
        assert!(stats.peak_active <= MAX_FORWARDERS as u64);
    }
}

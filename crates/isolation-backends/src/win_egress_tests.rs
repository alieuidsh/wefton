use super::*;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

static NATIVE_GATE: Mutex<()> = Mutex::new(());

fn native_gate() -> std::sync::MutexGuard<'static, ()> {
    NATIVE_GATE.lock().unwrap_or_else(|err| err.into_inner())
}

fn fake_error(reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::IoError,
        "fake backend failure",
        &details,
        &held_value_registry(),
    )
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    }
}

fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-egress-test".to_string(),
        phase: "test".to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn spec(attempt: &str, hosts: &[&str], remaining_ms: u64) -> EgressSpec {
    EgressSpec {
        request_id: format!("req-{attempt}"),
        scope: scope(),
        reason_code: "reason-egress-test".to_string(),
        attempt_id: attempt.to_string(),
        endpoints: hosts
            .iter()
            .map(|h| ApprovedEndpoint {
                host: h.to_string(),
                port: APPROVED_PORT,
            })
            .collect(),
        appcontainer_sid: app_sid(1),
        deadline: deadline(remaining_ms),
        network_mode: NetworkMode::Full,
        authority: HostAuthority::host_side(),
    }
}

struct FakeResolver {
    answers: Vec<IpAddr>,
    delay_ms: u64,
    fail: bool,
    calls: AtomicUsize,
    ignore_cancel: bool,
    done: AtomicUsize,
}

impl DnsResolver for FakeResolver {
    fn resolve(
        &self,
        host: &str,
        _budget_ms: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError> {
        assert!(!host.is_empty(), "resolver must see the CONNECT host");
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(fake_error("fake_resolve_failed"));
        }
        if self.ignore_cancel {
            let ready = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
            let hook_ready = Arc::clone(&ready);
            cancel.on_cancel(move || {
                if let Ok(mut woken) = hook_ready.0.lock() {
                    *woken = true;
                }
                hook_ready.1.notify_all();
            });
            let started = Instant::now();
            let deadline = started + Duration::from_millis(self.delay_ms);
            let mut woken = ready.0.lock().unwrap_or_else(|err| err.into_inner());
            while !*woken {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                match ready.1.wait_timeout(woken, deadline - now) {
                    Ok((guard, _waiting)) => woken = guard,
                    Err(poisoned) => woken = poisoned.into_inner().0,
                }
            }
            let woke_early = *woken && Instant::now() < deadline;
            drop(woken);
            self.done.fetch_add(1, Ordering::SeqCst);
            if woke_early {
                return Err(fake_error("fake_resolve_cancelled"));
            }
            return Ok(self.answers.clone());
        }
        let mut waited = 0u64;
        while waited < self.delay_ms {
            if cancel.is_cancelled() {
                return Err(fake_error("fake_resolve_cancelled"));
            }
            std::thread::sleep(Duration::from_millis(5));
            waited += 5;
        }
        self.done.fetch_add(1, Ordering::SeqCst);
        Ok(self.answers.clone())
    }
}

struct FakeIfaces {
    addrs: Vec<IpAddr>,
    delay_ms: u64,
    fail: bool,
    calls: AtomicUsize,
}

impl InterfaceList for FakeIfaces {
    fn local_addresses(
        &self,
        _budget_ms: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(fake_error("fake_snapshot_failed"));
        }
        let mut waited = 0u64;
        while waited < self.delay_ms {
            if cancel.is_cancelled() {
                return Err(fake_error("fake_snapshot_cancelled"));
            }
            std::thread::sleep(Duration::from_millis(5));
            waited += 5;
        }
        Ok(self.addrs.clone())
    }
}

struct FakeDialer {
    dialed: Mutex<Vec<SocketAddr>>,
    peers: Mutex<Vec<TcpStream>>,
    calls: AtomicUsize,
    fail: bool,
}

impl FakeDialer {
    fn new() -> Self {
        FakeDialer {
            dialed: Mutex::new(Vec::new()),
            peers: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            fail: false,
        }
    }

    fn take_peer(&self) -> Option<TcpStream> {
        self.peers.lock().map(|mut p| p.pop()).unwrap_or(None)
    }
}

impl TcpDialer for FakeDialer {
    fn dial(&self, addr: SocketAddr, _timeout_ms: u64) -> Result<TcpStream, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(fake_error("fake_dial_failed"));
        }
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|_| fake_error("fake_listen_failed"))?;
        let port = listener
            .local_addr()
            .map_err(|_| fake_error("fake_addr_failed"))?
            .port();
        let client =
            TcpStream::connect(("127.0.0.1", port)).map_err(|_| fake_error("fake_loop_failed"))?;
        let (peer, _) = listener
            .accept()
            .map_err(|_| fake_error("fake_accept_failed"))?;
        if let Ok(mut dialed) = self.dialed.lock() {
            dialed.push(addr);
        }
        if let Ok(mut peers) = self.peers.lock() {
            peers.push(peer);
        }
        Ok(client)
    }
}

struct Fakes {
    deps: EgressDeps,
    resolver: Arc<FakeResolver>,
    ifaces: Arc<FakeIfaces>,
    dialer: Arc<FakeDialer>,
}

fn fakes(
    answers: Vec<IpAddr>,
    local: Vec<IpAddr>,
    resolve_delay_ms: u64,
    snapshot_fail: bool,
) -> Fakes {
    let resolver = Arc::new(FakeResolver {
        answers,
        delay_ms: resolve_delay_ms,
        fail: false,
        calls: AtomicUsize::new(0),
        ignore_cancel: false,
        done: AtomicUsize::new(0),
    });
    let ifaces = Arc::new(FakeIfaces {
        addrs: local,
        delay_ms: 0,
        fail: snapshot_fail,
        calls: AtomicUsize::new(0),
    });
    let dialer = Arc::new(FakeDialer::new());
    Fakes {
        deps: EgressDeps {
            resolver: Arc::clone(&resolver) as Arc<dyn DnsResolver>,
            ifaces: Arc::clone(&ifaces) as Arc<dyn InterfaceList>,
            dialer: Arc::clone(&dialer) as Arc<dyn TcpDialer>,
            clock: Arc::new(SystemClock),
        },
        resolver,
        ifaces,
        dialer,
    }
}

#[derive(Clone)]
struct ManualClock {
    now: Arc<Mutex<Instant>>,
}

impl ManualClock {
    fn new() -> Self {
        Self {
            now: Arc::new(Mutex::new(Instant::now())),
        }
    }

    fn advance(&self, by: Duration) {
        let mut now = self.now.lock().unwrap_or_else(|err| err.into_inner());
        *now += by;
    }
}

impl EgressClock for ManualClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap_or_else(|err| err.into_inner())
    }
}

fn global(ip: [u8; 4]) -> IpAddr {
    IpAddr::from(ip)
}

fn loopback_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listen");
    let port = listener.local_addr().expect("loopback addr").port();
    let client = TcpStream::connect(("127.0.0.1", port)).expect("loopback connect");
    let (server, _) = listener.accept().expect("loopback accept");
    (server, client)
}

fn read_head(client: &TcpStream, timeout_ms: u64) -> Vec<u8> {
    let _ = client.set_read_timeout(Some(Duration::from_millis(timeout_ms.max(60_000))));
    let mut out = Vec::new();
    let mut one = [0u8; 1];
    let mut reader = client.try_clone().expect("client clone");
    loop {
        match reader.read(&mut one) {
            Ok(0) => break,
            Ok(_) => {
                out.push(one[0]);
                if out.len() >= 4 && out[out.len() - 4..] == *b"\r\n\r\n" {
                    break;
                }
                if out.len() > 16 * 1024 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    out
}

fn read_exact_timeout(stream: &mut TcpStream, n: usize, timeout_ms: u64) -> Vec<u8> {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(timeout_ms.max(60_000))));
    let mut out = vec![0u8; n];
    stream.read_exact(&mut out).expect("exact upstream bytes");
    out
}

fn connect_bytes(host: &str, port: u16, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n{extra}\r\n")
        .into_bytes();
    out.extend_from_slice(body);
    out
}

#[cfg(target_os = "linux")]
fn count_handles() -> u64 {
    std::fs::read_dir("/proc/self/fd")
        .map(|entries| entries.count() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
fn count_handles() -> u64 {
    #[allow(unsafe_code)]
    unsafe {
        let mut count = 0u32;
        if windows::Win32::System::Threading::GetProcessHandleCount(
            windows::Win32::System::Threading::GetCurrentProcess(),
            &mut count,
        )
        .is_ok()
        {
            count as u64
        } else {
            0
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn count_handles() -> u64 {
    0
}

fn wait_handles_within(before: u64, slack: u64) -> u64 {
    let start = Instant::now();
    loop {
        let now = count_handles();
        if now <= before + slack || start.elapsed() >= Duration::from_secs(60) {
            return now;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn remote_open_refused(remote: &[u16]) -> bool {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    unsafe {
        CreateFileW(
            windows::core::PCWSTR(remote.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .is_err()
    }
}

fn app_sid(seed: u8) -> Vec<u8> {
    let mut sid = vec![1, 8, 0, 0, 0, 0, 0, 15];
    sid.extend_from_slice(&2u32.to_le_bytes());
    for i in 0..7u8 {
        sid.extend_from_slice(&(seed.wrapping_add(i) as u32).to_le_bytes());
    }
    sid
}

fn sid_with(count: u8, first: u32, extra: usize) -> Vec<u8> {
    let mut sid = vec![1, count, 0, 0, 0, 0, 0, 15];
    sid.extend_from_slice(&first.to_le_bytes());
    for i in 1..count {
        sid.extend_from_slice(&(0x100u32 + i as u32).to_le_bytes());
    }
    sid.extend(std::iter::repeat_n(0u8, extra));
    sid
}

#[test]
fn sid_local_only() {
    let good = random_pipe_name().expect("random pipe name");
    assert!(is_local_pipe_name(&good), "fresh name is local: {good}");
    assert!(!is_local_pipe_name(
        "\\\\remote-host\\pipe\\wefton-egress-0123456789abcdef0123456789abcdef"
    ));
    assert!(!is_local_pipe_name(
        "\\\\.\\pipe\\wefton-other-0123456789abcdef0123456789abcdef"
    ));
    assert!(!is_local_pipe_name("\\\\.\\pipe\\wefton-egress-short"));
    assert!(!is_local_pipe_name(
        "\\\\.\\pipe\\wefton-egress-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
    ));
    let other = random_pipe_name().expect("second random pipe name");
    assert_ne!(good, other, "per-attempt names are unique");

    reserve_pipe_name(&good).expect("first reservation");
    assert!(WinEgress::is_name_live(&good));
    assert!(
        reserve_pipe_name(&good).is_err(),
        "name reuse is refused while live"
    );
    release_pipe_name(&good);
    assert!(!WinEgress::is_name_live(&good));
    reserve_pipe_name(&good).expect("reservation works after release");
    release_pipe_name(&good);

    let mut bad_spec = spec("attempt-sid-1", &["proxy.example.com"], 5_000);
    bad_spec.appcontainer_sid.clear();
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    assert!(WinEgress::start_with(bad_spec, f.deps).is_err());

    let mut none_spec = spec("attempt-none-1", &["proxy.example.com"], 5_000);
    none_spec.network_mode = NetworkMode::None;
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let err = WinEgress::start_with(none_spec, f.deps).expect_err("None starts nothing");
    assert!(format!("{err:?}").contains("egress_none_no_start"));

    #[cfg(windows)]
    {
        let sid_app = app_sid(3);
        let name = random_pipe_name().expect("win pipe name");
        let raw = create_pipe_instance(&name, &sid_app).expect("first instance");
        assert!(
            create_pipe_instance(&name, &sid_app).is_err(),
            "occupation refuses second first-instance"
        );
        assert!(
            create_pipe_instance(
                "\\\\other\\pipe\\wefton-egress-0123456789abcdef0123456789abcdef",
                &sid_app
            )
            .is_err(),
            "remote pipe admission is refused"
        );
        assert!(
            create_pipe_instance(&name, &[9, 9, 9]).is_err(),
            "invalid SID bytes are refused"
        );
        let tail = &name[PIPE_NAMESPACE_PREFIX.len()..];
        let remote: Vec<u16> = format!("\\\\127.0.0.1\\pipe\\wefton-egress-{tail}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        assert!(
            remote_open_refused(&remote),
            "remote open of the local-only namespace fails"
        );
        close_pipe_handle(raw);
    }
}

#[test]
fn connect_rules() {
    let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    let cancel = AtomicBool::new(false);
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let dials_before = || f.dialer.calls.load(Ordering::SeqCst);

    let denied_cases: Vec<Vec<u8>> = vec![
        connect_bytes("other.example.com", 443, "", &[]),
        connect_bytes("proxy.example.com", 80, "", &[]),
        connect_bytes("proxy.example.com", 444, "", &[]),
        connect_bytes("10.0.0.5", 443, "", &[]),
        connect_bytes("::1", 443, "", &[]),
        connect_bytes("*.example.com", 443, "", &[]),
        connect_bytes("localhost", 443, "", &[]),
        connect_bytes("proxy.local", 443, "", &[]),
        b"GET http://proxy.example.com/ HTTP/1.1\r\n\r\n".to_vec(),
        b"CONNECT proxy.example.com:443 HTTP/2\r\n\r\n".to_vec(),
        b"CONNECT proxy.example.com:443\r\n\r\n".to_vec(),
        b"CONNECT proxy.example.com:443 HTTP/1.1\r\n".to_vec(),
        {
            let mut big = b"CONNECT proxy.example.com:443 HTTP/1.1\r\nH: ".to_vec();
            big.extend_from_slice(&vec![b'A'; MAX_HEAD_BYTES]);
            big.extend_from_slice(b"\r\n\r\n");
            big
        },
    ];
    for head in &denied_cases {
        let before = dials_before();
        let result = decide_connect(head, &approved, &gate, &f.deps, 2_000, &counters, &cancel);
        assert!(result.is_err(), "denied: {}", String::from_utf8_lossy(head));
        assert_eq!(
            dials_before(),
            before,
            "denied CONNECT dials nothing: {}",
            String::from_utf8_lossy(head)
        );
    }

    let before = dials_before();
    let mixed_ok = decide_connect(
        &connect_bytes("proxy.example.com", 443, "", &[]),
        &[("allowed.example.com".to_string(), APPROVED_PORT)],
        &gate,
        &f.deps,
        2_000,
        &counters,
        &cancel,
    );
    assert!(mixed_ok.is_err());
    assert_eq!(dials_before(), before);

    let body = b"POST-BODY-BYTES";
    let mut framed = connect_bytes("proxy.example.com", 443, "", body);
    let (host, port, head_len) = parse_connect_head(&framed).expect("framed head parses");
    assert_eq!(host, "proxy.example.com");
    assert_eq!(port, 443);
    assert_eq!(&framed[head_len..], body, "post-header bytes are preserved");
    framed.extend_from_slice(b"MORE");
    assert_eq!(
        &framed[head_len..],
        [body.as_slice(), b"MORE".as_slice()].concat()
    );

    for bad in ["10.0.0.1", "localhost", "proxy.example.com."] {
        let f2 = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        assert!(
            WinEgress::start_with(spec("attempt-rule-1", &[bad], 5_000), f2.deps).is_err(),
            "approved set rejects {bad}"
        );
    }
    let f3 = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let mut port_spec = spec("attempt-rule-2", &["proxy.example.com"], 5_000);
    port_spec.endpoints[0].port = 80;
    assert!(WinEgress::start_with(port_spec, f3.deps).is_err());
}

#[test]
fn resolver_and_liveness() {
    let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
    let head = connect_bytes("proxy.example.com", 443, "", &[]);

    {
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        let decision = decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel)
            .expect("all-good CONNECT dials");
        assert_eq!(
            decision.dial_addr,
            SocketAddr::new(global([8, 8, 8, 8]), 443)
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 1);
        let dialed = f.dialer.dialed.lock().expect("dialed log").clone();
        assert_eq!(dialed, vec![decision.dial_addr], "no re-resolution at dial");
        let c = counters.lock().expect("counters").clone();
        assert_eq!(c.resolutions, 1);
        assert_eq!(c.interface_refreshes, 1);
        assert_eq!(
            f.resolver.calls.load(Ordering::SeqCst),
            1,
            "one bounded DNS op"
        );
        assert_eq!(
            f.ifaces.calls.load(Ordering::SeqCst),
            1,
            "one refresh per dial"
        );
    }

    {
        let f = fakes(
            vec![global([8, 8, 8, 8]), global([10, 0, 0, 1])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        assert!(
            decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err()
        );
        assert_eq!(
            f.dialer.calls.load(Ordering::SeqCst),
            0,
            "mixed answers dial zero"
        );
    }

    for special in [
        global([192, 0, 2, 1]),
        global([198, 51, 100, 7]),
        global([203, 0, 113, 9]),
        global([100, 64, 0, 1]),
        IpAddr::from([0, 0, 0, 0]),
    ] {
        let f = fakes(vec![special], vec![global([127, 0, 0, 1])], 0, false);
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        assert!(
            decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err(),
            "special address refuses: {special}"
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    }

    {
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([8, 8, 8, 8])],
            0,
            false,
        );
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        assert!(
            decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err()
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    }

    {
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            true,
        );
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        assert!(
            decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err()
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            f.ifaces.calls.load(Ordering::SeqCst),
            1,
            "refresh was attempted"
        );
        assert_eq!(
            counters.lock().expect("counters").interface_refresh_failed,
            1
        );
    }

    {
        let f = fakes(vec![global([8, 8, 8, 8])], vec![], 0, true);
        assert!(
            WinEgress::start_with(
                spec("attempt-live-1", &["proxy.example.com"], 5_000),
                f.deps
            )
            .is_err()
        );
    }

    {
        let many: Vec<IpAddr> = (1u8..=17).map(|i| global([1, 1, 1, i])).collect();
        let f = fakes(many, vec![global([127, 0, 0, 1])], 0, false);
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        assert!(
            decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err()
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    }

    {
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            3_000,
            false,
        );
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        assert!(decide_connect(&head, &approved, &gate, &f.deps, 200, &counters, &cancel).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "slow lookup is bounded"
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    }

    {
        struct HeldResolver {
            entered: std::sync::mpsc::Sender<()>,
            release: Arc<(Mutex<bool>, std::sync::Condvar)>,
        }
        impl DnsResolver for HeldResolver {
            fn resolve(
                &self,
                _host: &str,
                _budget_ms: u64,
                _cancel: &CancelToken,
            ) -> Result<Vec<IpAddr>, WeftonError> {
                self.entered
                    .send(())
                    .map_err(|_| fake_error("fixture_closed"))?;
                let deadline = Instant::now() + Duration::from_secs(60);
                let mut released = self.release.0.lock().unwrap();
                while !*released {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(fake_error("fixture_timeout"));
                    }
                    released = self.release.1.wait_timeout(released, remaining).unwrap().0;
                }
                Ok(vec![global([8, 8, 8, 8])])
            }
        }
        struct Release(Arc<(Mutex<bool>, std::sync::Condvar)>);
        impl Drop for Release {
            fn drop(&mut self) {
                *self.0.0.lock().unwrap_or_else(|error| error.into_inner()) = true;
                self.0.1.notify_all();
            }
        }
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let release_guard = Release(Arc::clone(&release));
        let (entered, ready) = std::sync::mpsc::channel();
        let mut deps = f.deps;
        deps.resolver = Arc::new(HeldResolver { entered, release });
        let deps = Arc::new(deps);
        let gate = Arc::new(SlotGate::new(RESOLVER_SLOTS));
        let run = |deps: Arc<EgressDeps>, gate: Arc<SlotGate>| {
            let head = connect_bytes("proxy.example.com", 443, "", &[]);
            let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
            let counters = Mutex::new(EgressCounters::default());
            let cancel = AtomicBool::new(false);
            decide_connect(&head, &approved, &gate, &deps, 120_000, &counters, &cancel).is_ok()
        };
        let d1 = Arc::clone(&deps);
        let g1 = Arc::clone(&gate);
        let h1 = std::thread::spawn(move || run(d1, g1));
        let d2 = Arc::clone(&deps);
        let g2 = Arc::clone(&gate);
        let h2 = std::thread::spawn(move || run(d2, g2));
        for _ in 0..RESOLVER_SLOTS {
            ready
                .recv_timeout(Duration::from_secs(60))
                .expect("resolver entered");
        }
        assert_eq!(
            RESOLVER_SLOTS, 2,
            "shared limit: two resolver slots (ORDER.md)"
        );
        let counters = Mutex::new(EgressCounters::default());
        let cancel = AtomicBool::new(false);
        let busy = decide_connect(&head, &approved, &gate, &deps, 5_000, &counters, &cancel);
        assert!(busy.is_err(), "third concurrent lookup refuses busy");
        drop(release_guard);
        assert!(h1.join().expect("slow lookup one"));
        assert!(h2.join().expect("slow lookup two"));
    }
}

#[test]
fn echo() {
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, pipe_id) = WinEgress::start_with(
        spec("attempt-echo-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("egress starts");
    assert!(WinEgress::is_name_live(&pipe_id));

    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("tunnel slot");
    const EACH: usize = 512 * 1024;
    let up_body: Vec<u8> = (0..EACH).map(|i| (i % 251) as u8).collect();
    let down_body: Vec<u8> = (0..EACH).map(|i| (255 - (i % 251)) as u8).collect();
    let request = connect_bytes("tunnel.example.com", 443, "", &up_body);
    client.write_all(&request).expect("client CONNECT+body");
    let status = read_head(&client, 10_000);
    assert!(
        status.starts_with(b"HTTP/1.1 200"),
        "allowed CONNECT gets 200: {}",
        String::from_utf8_lossy(&status)
    );

    let mut peer = f.dialer.take_peer().expect("upstream peer");
    let seen = read_exact_timeout(&mut peer, EACH, 15_000);
    assert_eq!(seen, up_body, "post-header bytes preserved exactly");
    peer.write_all(&down_body).expect("upstream reply");
    peer.flush().expect("upstream flush");
    let got = read_exact_timeout(&mut client, EACH, 15_000);
    assert_eq!(got, down_body, "downstream bytes preserved exactly");

    drop(client);
    drop(peer);
    let evidence = owner.stop().expect("clean stop");
    assert_eq!(evidence.active_after, 0);
    assert_eq!(evidence.tunnels_unconfirmed, 0);
    assert_eq!(
        evidence.counters.bytes_client_to_upstream as usize, EACH,
        "host-only byte counters are exact"
    );
    assert_eq!(evidence.counters.bytes_upstream_to_client as usize, EACH);
    assert_eq!(
        evidence.counters.tunnels_capped, 0,
        "1 MiB total is allowed, not capped"
    );
}

#[test]
fn overload_and_timeout() {
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        50,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-over-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("egress starts");
    let mut held: Vec<TcpStream> = Vec::new();
    for _ in 0..MAX_TUNNELS {
        let (server_end, mut client) = loopback_pair();
        owner.handle_client(server_end).expect("slot");
        client
            .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
            .expect("CONNECT");
        let status = read_head(&client, 10_000);
        assert!(status.starts_with(b"HTTP/1.1 200"));
        held.push(client);
    }
    assert_eq!(owner.active_tunnels(), MAX_TUNNELS);
    let (extra_server, _) = loopback_pair();
    assert!(
        owner.handle_client(extra_server).is_err(),
        "17th tunnel refuses busy"
    );
    assert!(owner.counters().tunnels_denied >= 1);
    drop(held);
    owner.stop().expect("stop joins sixteen");

    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-slowhead-1", &["tunnel.example.com"], 800),
        f.deps,
    )
    .expect("egress starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client.write_all(b"CONNECT tun").expect("partial head");
    let started = Instant::now();
    let status = read_head(&client, 60_000);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "slow headers are bounded"
    );
    assert!(
        status.starts_with(b"HTTP/1.1 400") || status.is_empty(),
        "slow head refuses: {}",
        String::from_utf8_lossy(&status)
    );
    drop(client);
    owner.stop().expect("stop after slow head");

    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        5_000,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-slowdns-1", &["tunnel.example.com"], 500),
        f.deps,
    )
    .expect("egress starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let started = Instant::now();
    let status = read_head(&client, 60_000);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "slow resolution is bounded"
    );
    assert!(
        status.starts_with(b"HTTP/1.1 403") || status.is_empty(),
        "slow resolution refuses: {}",
        String::from_utf8_lossy(&status)
    );
    drop(client);
    owner.stop().expect("stop after slow resolution");

    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-idle-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("egress starts");
    owner.set_idle_scan_ms(200);
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let status = read_head(&client, 10_000);
    assert!(status.starts_with(b"HTTP/1.1 200"));
    let deadline = Instant::now() + Duration::from_secs(60);
    while owner.counters().tunnels_closed_idle == 0 {
        assert!(Instant::now() < deadline, "idle tunnel is not reaped");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        owner.counters().tunnels_closed_idle,
        1,
        "idle tunnel is reaped"
    );
    drop(client);
    owner.stop().expect("stop after idle reap");
}

#[test]
fn bounded_cleanup_probe() {
    let _gate = native_gate();
    let before = count_handles();
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, pipe_id) = WinEgress::start_with(
        spec("attempt-clean-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("egress starts");
    assert_eq!(
        f.ifaces.calls.load(Ordering::SeqCst),
        1,
        "space-start interface snapshot happens once at start"
    );
    let timings = owner.step_timings();
    assert!(
        timings.total_ms < 10_000,
        "start latency is minimal: {timings:?}"
    );
    println!(
        "WINLIFT_EGRESS_STEP_MS validate={} random_name={} snapshot={} listen_ready={} total={}",
        timings.validate_ms,
        timings.random_name_ms,
        timings.snapshot_ms,
        timings.listen_ready_ms,
        timings.total_ms
    );

    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", b"ping"))
        .expect("CONNECT");
    let status = read_head(&client, 10_000);
    assert!(status.starts_with(b"HTTP/1.1 200"));
    let mut peer = f.dialer.take_peer().expect("upstream peer");
    assert_eq!(read_exact_timeout(&mut peer, 4, 10_000), b"ping");
    peer.write_all(b"pong").expect("reply");
    assert_eq!(read_exact_timeout(&mut client, 4, 10_000), b"pong");
    drop(client);
    drop(peer);

    const SENTINEL: &str = "s3cr3t-egress-probe-xyz";
    for i in 0..140u32 {
        let (server_end, mut client) = loopback_pair();
        owner.handle_client(server_end).expect("deny slot");
        let head = if i == 0 {
            connect_bytes(
                "tunnel.example.com",
                443,
                &format!("X-Sentinel: {SENTINEL}"),
                &[],
            )
        } else {
            connect_bytes("forbidden.example.com", 443, "", &[])
        };
        client.write_all(&head).expect("denied CONNECT");
        let _ = read_head(&client, 10_000);
        drop(client);
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while owner.active_tunnels() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(owner.active_tunnels(), 0, "no pending jobs after denies");
    let metadata = owner.metadata();
    assert_eq!(
        metadata.len(),
        MAX_METADATA_RECORDS,
        "metadata is capped at 128 records"
    );
    assert!(
        owner.counters().metadata_overflow > 0,
        "overflow is counted, not dropped silently"
    );
    let rendered = format!("{:?} {:?}", metadata, owner.counters());
    assert!(
        !rendered.contains(SENTINEL),
        "host-only metadata never carries headers or payload"
    );

    let evidence = owner.stop().expect("bounded stop");
    assert_eq!(evidence.active_after, 0);
    assert_eq!(evidence.tunnels_unconfirmed, 0);
    assert!(
        evidence.elapsed_ms < 60_000,
        "stop joins inside its bound: {} ms",
        evidence.elapsed_ms
    );
    assert!(!WinEgress::is_name_live(&pipe_id), "pipe name released");
    let after = wait_handles_within(before, 24);
    assert!(
        after <= before + 24,
        "no socket/handle residue: before={before} after={after}"
    );

    match windows_build_ubr() {
        Some((build, ubr)) => {
            println!("WINLIFT_EGRESS_BUILD_UBR build={build} ubr={ubr}");
            assert!(build > 1000, "native build number is sane");
        }
        None => {
            println!("WINLIFT_EGRESS_BUILD_UBR unavailable-off-windows");
        }
    }
    #[cfg(not(target_os = "windows"))]
    assert!(windows_build_ubr().is_none());
    println!("WINLIFT_GATE win_egress::tests::bounded_cleanup_probe PASS");
}

#[test]
fn connect_head_framing() {
    let framed = b"CONNECT Proxy.Example.COM:443 HTTP/1.1\r\nHost: x\r\n\r\nDATA";
    let (host, port, len) = parse_connect_head(framed).expect("parses");
    assert_eq!(host, "proxy.example.com", "authority lowercases");
    assert_eq!(port, 443);
    assert_eq!(
        &framed[len..],
        b"DATA",
        "head_len stops at the terminator, body preserved"
    );

    assert!(parse_connect_head(b"CONNECT a.b:443 HTTP/1.0\r\n\r\n").is_ok());
    assert!(parse_connect_head(b"CONNECT a.b:443 HTTP/2\r\n\r\n").is_err());
    assert!(parse_connect_head(b"connect a.b:443 HTTP/1.1\r\n\r\n").is_err());
    assert!(parse_connect_head(b"CONNECT  a.b:443 HTTP/1.1\r\n\r\n").is_err());
    assert!(parse_connect_head(b"CONNECT [::1]:443 HTTP/1.1\r\n\r\n").is_err());
    assert!(parse_connect_head(b"CONNECT user@a.b:443 HTTP/1.1\r\n\r\n").is_err());
    assert!(parse_connect_head(b"CONNECT a.b HTTP/1.1\r\n\r\n").is_err());
    assert!(parse_connect_head(b"CONNECT a.b:notaport HTTP/1.1\r\n\r\n").is_err());
    assert!(parse_connect_head(b"CONNECT a.b:443 HTTP/1.1\r\n").is_err());
    assert!(parse_connect_head(b"\xffCONNECT a.b:443 HTTP/1.1\r\n\r\n").is_err());

    assert!(is_dns_hostname("proxy.example.com"));
    assert!(!is_dns_hostname("10.0.0.1"));
    assert!(!is_dns_hostname("::1"));
    assert!(!is_dns_hostname("*.example.com"));
    assert!(!is_dns_hostname("localhost"));
    assert!(!is_dns_hostname("single"));
    assert!(!is_dns_hostname("proxy.example.com."));
    assert!(!is_dns_hostname("bad..example.com"));
    assert!(!is_dns_hostname("-bad.example.com"));
    assert!(is_dns_hostname("a-b.example-domain.com"));

    assert!(is_global_ip(&global([8, 8, 8, 8])));
    assert!(is_global_ip(&global([1, 1, 1, 1])));
    for bad in [
        IpAddr::from([10, 1, 2, 3]),
        IpAddr::from([172, 16, 0, 1]),
        IpAddr::from([192, 168, 1, 1]),
        IpAddr::from([127, 0, 0, 1]),
        IpAddr::from([169, 254, 1, 1]),
        IpAddr::from([100, 64, 0, 1]),
        IpAddr::from([224, 0, 0, 1]),
        IpAddr::from([0, 0, 0, 0]),
        IpAddr::from([192, 0, 2, 1]),
        IpAddr::from([198, 51, 100, 1]),
        IpAddr::from([203, 0, 113, 1]),
        IpAddr::from([198, 18, 0, 1]),
        IpAddr::from([240, 0, 0, 1]),
        "::1".parse().expect("v6 loopback"),
        "fe80::1".parse().expect("v6 link-local"),
        "fc00::1".parse().expect("v6 ula"),
        "ff02::1".parse().expect("v6 multicast"),
        "2001:db8::1".parse().expect("v6 documentation"),
        "::ffff:10.0.0.1".parse().expect("v4-mapped private"),
    ] {
        assert!(!is_global_ip(&bad), "not global: {bad}");
    }
    assert!(is_global_ip(
        &"::ffff:8.8.8.8".parse().expect("mapped global")
    ));
    assert!(is_global_ip(
        &"2001:4860:4860::8888".parse().expect("v6 global")
    ));
}

#[cfg(windows)]
#[path = "win_egress_tests_native.rs"]
mod native;
#[path = "win_egress_tests_redress.rs"]
mod redress;

fn identity(
    admission: wefton_contracts::runtime_list::resolve::AdmissionKind,
    hosts: &[&str],
) -> wefton_contracts::runtime_list::resolve::ResolvedIdentity {
    wefton_contracts::runtime_list::resolve::ResolvedIdentity {
        runtime_id: "openai.codex".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        version: "0.174.0".into(),
        admission,
        executable_sha256: "a".repeat(64),
        executable_relpath: "bin/codex.exe".into(),
        helpers: Vec::new(),
        egress_hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
        evidence_verifiable: admission
            == wefton_contracts::runtime_list::resolve::AdmissionKind::Signed
            || !hosts.is_empty(),
    }
}

#[test]
fn endpoint_reference_follows_verified_admission_only() {
    use wefton_contracts::runtime_list::resolve::AdmissionKind;
    let hosts = ["api.openai.com", "auth.openai.com"];
    let signed = signed_endpoint_reference(&identity(AdmissionKind::Signed, &hosts)).unwrap();
    let vendor =
        signed_endpoint_reference(&identity(AdmissionKind::LocalVerified, &hosts)).unwrap();
    assert!(
        signed
            .as_deref()
            .is_some_and(|r| r.starts_with("windows-egress:"))
    );
    assert_eq!(
        signed, vendor,
        "the reference binds the identity and hosts only"
    );
    assert_eq!(
        signed_endpoint_reference(&identity(AdmissionKind::UserConfirmed, &hosts)).unwrap(),
        None,
        "a runtime confirmed without vendor evidence gets no relay"
    );
    assert_eq!(
        signed_endpoint_reference(&identity(AdmissionKind::LocalVerified, &[])).unwrap(),
        None
    );
}

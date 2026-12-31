use super::*;
use std::sync::{Arc, Condvar, Mutex, atomic::AtomicBool};

#[test]
fn earlier_of_future_absolute_and_remaining_budget_wins() {
    let now = SystemTime::UNIX_EPOCH;
    let mut deadline = PlatformDeadline {
        operation_id: "n01".into(),
        phase: "download".into(),
        remaining_ms: 200,
        absolute_not_after_utc: Some(now + Duration::from_millis(100)),
        clock_evidence: ClockEvidence::Verified,
    };
    assert_eq!(
        transfer_budget(&deadline, || now),
        Duration::from_millis(100)
    );

    deadline.remaining_ms = 50;
    assert_eq!(
        transfer_budget(&deadline, || now),
        Duration::from_millis(50)
    );
}

#[test]
fn product_client_builds_without_test_provider_install() {
    let client = super::build_client().expect("product client should build");
    let request = client
        .get("http://127.0.0.1:12345/artifact")
        .build()
        .expect("request should build");
    assert_eq!(request.url().as_str(), "http://127.0.0.1:12345/artifact");
}

#[test]
fn redirect_allows_the_declared_loopback_hop() {
    // Ports are not compared: the declared host names the peer, the SRI
    // pins the bytes.
    let next = super::validate_redirect(
        "http://127.0.0.1:11/file",
        "http://127.0.0.1:12/file?x=1",
        "127.0.0.1",
    )
    .unwrap();
    assert_eq!(next, "http://127.0.0.1:12/file?x=1");
}

#[test]
fn redirect_refuses_anything_but_the_declared_safe_target() {
    let cases = [
        // Undeclared host.
        ("http://127.0.0.1:11/f", "http://127.0.0.1:12/f", "other"),
        // Relative target.
        ("http://127.0.0.1:11/f", "/f", "127.0.0.1"),
        // Downgrade.
        ("https://github.com/x", "http://github.com/y", "github.com"),
        // Private target from a loopback source.
        ("http://127.0.0.1:11/f", "http://10.0.0.1/f", "10.0.0.1"),
        // IP literals are never followed over https.
        ("https://github.com/x", "https://127.0.0.1/f", "127.0.0.1"),
        ("https://github.com/x", "https://10.0.0.1/f", "10.0.0.1"),
        // Userinfo in the target.
        (
            "https://github.com/x",
            "https://user@github.com/f",
            "github.com",
        ),
        // No host at all.
        ("https://github.com/x", "https:///no-host", "github.com"),
        // An upgrade still runs the same address checks.
        (
            "http://127.0.0.1:11/f",
            "https://127.0.0.1:12/f",
            "127.0.0.1",
        ),
    ];
    for (source, location, declared) in cases {
        assert!(
            super::validate_redirect(source, location, declared).is_err(),
            "{source} -> {location} (declared {declared}) must be refused"
        );
    }
}

#[test]
fn redirect_host_lookup_refuses_unsafe_or_missing_addresses() {
    let _guard = DNS_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let end = None;
    fn failed(_: &str) -> io::Result<Vec<SocketAddr>> {
        Err(io::Error::other("lookup failed"))
    }
    for lookup in [loopback_only as super::Lookup, failed] {
        let error = super::resolve_redirect_host("fixture.invalid", end, None, lookup)
            .expect_err("unsafe addresses and lookup errors must be refused");
        assert_eq!(reason(&error), "http_redirect_refused");
    }
    // One unsafe address among safe ones refuses the hop; no address too.
    fn mixed(_: &str) -> io::Result<Vec<SocketAddr>> {
        Ok(vec![
            SocketAddr::from(([203, 0, 113, 7], 443)),
            SocketAddr::from(([10, 0, 0, 1], 443)),
        ])
    }
    fn none(_: &str) -> io::Result<Vec<SocketAddr>> {
        Ok(Vec::new())
    }
    for lookup in [mixed as super::Lookup, none] {
        let error = super::resolve_redirect_host("dns-probe.invalid", end, None, lookup)
            .expect_err("unsafe or missing addresses must be refused");
        assert_eq!(reason(&error), "http_redirect_refused");
    }
    fn public(_: &str) -> io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([203, 0, 113, 7], 443))])
    }
    assert_eq!(
        super::resolve_redirect_host("dns-probe.invalid", end, None, public).unwrap(),
        vec![SocketAddr::from(([203, 0, 113, 7], 443))]
    );
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

// The capacity probe temporarily exhausts a process-wide pool. Cargo test
// runs these cases in the same process, unlike nextest.
static DNS_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[derive(Default)]
struct LookupGate {
    entered: usize,
    active: usize,
    released: bool,
}

static LOOKUP_GATE: (Mutex<LookupGate>, Condvar) = (
    Mutex::new(LookupGate {
        entered: 0,
        active: 0,
        released: false,
    }),
    Condvar::new(),
);

// Release blocked resolver threads even if an assertion panics.
struct ReleaseLookups;
impl Drop for ReleaseLookups {
    fn drop(&mut self) {
        let (lock, changed) = &LOOKUP_GATE;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.released = true;
        changed.notify_all();
        while state.active != 0 {
            state = changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn reset_lookup_gate() {
    *LOOKUP_GATE.0.lock().unwrap_or_else(|e| e.into_inner()) = LookupGate::default();
}

fn gated_lookup(_: &str) -> io::Result<Vec<SocketAddr>> {
    let (lock, changed) = &LOOKUP_GATE;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    state.entered += 1;
    state.active += 1;
    changed.notify_all();
    while !state.released {
        state = changed.wait(state).unwrap_or_else(|e| e.into_inner());
    }
    state.active -= 1;
    changed.notify_all();
    Ok(vec![SocketAddr::from(([203, 0, 113, 7], 443))])
}

fn loopback_only(_: &str) -> io::Result<Vec<SocketAddr>> {
    Ok(vec![SocketAddr::from(([127, 0, 0, 1], 443))])
}

/// A one-request loopback server answering 302 to `location`; returns the
/// source URL and its allow-list entry.
fn redirect_once(location: &str) -> (String, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answer = format!(
        "HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\nLocation: {location}\r\n\r\n"
    );
    std::thread::spawn(move || {
        if let Ok((mut socket, _)) = listener.accept() {
            let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buffer = [0u8; 4096];
            let _ = socket.read(&mut buffer);
            let _ = io::Write::write_all(&mut socket, answer.as_bytes());
        }
    });
    (
        format!("http://127.0.0.1:{port}/artifact"),
        format!("127.0.0.1:{port}"),
    )
}

fn scratch_stage(tag: &str) -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new(&format!("wefton-d44-hop-{tag}"))
}

fn pinned_sri() -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(b"d44"))
    )
}

/// Runs one redirected fetch through the product entry (`acquire_with`,
/// the function `acquire` calls) with `lookup` as the name resolver, on
/// both the fresh and the pinned path; returns each error.
fn redirected_fetch(lookup: super::Lookup, remaining_ms: u64) -> Vec<WeftonError> {
    let mut out = Vec::new();
    for sri in [None, Some(pinned_sri())] {
        let (source, host) = redirect_once("https://dns-probe.invalid/f");
        let stage = scratch_stage("hop");
        let request = HttpTransferRequest {
            source_ref: source,
            staging_destination: stage.to_path_buf(),
            max_bytes: 1_000_000,
            expected_sha512_sri: sri,
            declared_redirect_host: Some("dns-probe.invalid".to_owned()),
            deadline: PlatformDeadline {
                operation_id: "d44".into(),
                phase: "download".into(),
                remaining_ms,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let error = super::acquire_with(&request, Some(std::slice::from_ref(&host)), None, lookup)
            .expect_err("the hop must not complete");
        let left: Vec<_> = fs::read_dir(&stage).unwrap().flatten().collect();
        assert!(left.is_empty(), "nothing may stay staged: {left:?}");
        out.push(error);
    }
    out
}

#[test]
fn redirect_lookup_that_never_answers_ends_at_the_fetch_deadline() {
    let _guard = DNS_TEST.lock().unwrap_or_else(|e| e.into_inner());
    reset_lookup_gate();
    let release = ReleaseLookups;
    let results = redirected_fetch(gated_lookup, 1_500);
    assert_eq!(
        LOOKUP_GATE
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entered,
        2
    );
    drop(release);
    for error in results {
        assert_eq!(reason(&error), "http_deadline_expired");
    }
}

#[test]
fn redirect_host_that_resolves_only_to_loopback_is_refused() {
    let _guard = DNS_TEST.lock().unwrap_or_else(|e| e.into_inner());
    for error in redirected_fetch(loopback_only, 60_000) {
        assert_eq!(reason(&error), "http_redirect_refused");
    }
}
#[test]
fn crartifacts_10_lookup_capacity() {
    let _guard = DNS_TEST.lock().unwrap_or_else(|e| e.into_inner());
    reset_lookup_gate();
    let release = ReleaseLookups;
    struct Cancel(AtomicBool);
    impl CancellationState for Cancel {
        fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
        fn cancellation(&self) -> Option<wefton_contracts::turn_contract::CancellationRequest> {
            None
        }
    }
    let cancel = Arc::new(Cancel(AtomicBool::new(false)));
    let mut callers = Vec::new();
    for _ in 0..4 {
        let cancel = Arc::clone(&cancel);
        callers.push(std::thread::spawn(move || {
            let limit = Instant::now() + Duration::from_secs(60);
            loop {
                let result =
                    resolve_redirect_host("fixture.invalid", None, Some(&*cancel), gated_lookup);
                if result
                    .as_ref()
                    .is_err_and(|e| reason(e) == "http_transfer_busy")
                    && Instant::now() < limit
                {
                    std::thread::yield_now();
                } else {
                    break result;
                }
            }
        }));
    }
    let (lock, changed) = &LOOKUP_GATE;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    let (next, _) = changed
        .wait_timeout_while(state, Duration::from_secs(60), |state| state.entered < 4)
        .unwrap_or_else(|e| e.into_inner());
    state = next;
    assert_eq!(state.entered, 4, "workers did not enter the resolver");
    assert_eq!(state.active, 4);
    drop(state);
    cancel.0.store(true, Ordering::Release);
    for caller in callers {
        let error = caller
            .join()
            .unwrap()
            .expect_err("caller must be cancelled");
        assert_eq!(reason(&error), "http_cancelled");
    }
    let error = resolve_redirect_host("fixture.invalid", None, None, loopback_only)
        .expect_err("a fifth lookup must be refused while all slots are occupied");
    assert_eq!(reason(&error), "http_transfer_busy");
    drop(release);
    // A worker sends its answer just before dropping its permit. Allow that
    // handoff to finish before asserting that capacity is reusable.
    let limit = Instant::now() + Duration::from_secs(60);
    loop {
        match resolve_redirect_host("fixture.invalid", None, None, gated_lookup) {
            Ok(_) => break,
            Err(error) => {
                assert_eq!(reason(&error), "http_transfer_busy");
                assert!(Instant::now() < limit, "lookup capacity was not released");
                std::thread::yield_now();
            }
        }
    }
}

#[test]
fn crartifacts_12_lock_race() {
    let stage = scratch_stage("race");
    let path = stage.join(".wefton-http-test.lockdir");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("pid"), b"999999999").unwrap();
    let (ready, seen) = mpsc::channel();
    let (go, resume) = mpsc::channel();
    std::thread::scope(|s| {
        let dir = &stage;
        let contender = s.spawn(move || {
            LOCK_GATE.set(Some((ready, resume)));
            acquire_lock(dir, "test")
        });
        seen.recv_timeout(Duration::from_secs(60)).unwrap();
        let winner = acquire_lock(&stage, "test").unwrap();
        go.send(()).unwrap();
        let loser = contender.join().unwrap();
        assert!(loser.is_err(), "two owners entered");
        assert!(path.exists());
        drop(winner);
    });
}

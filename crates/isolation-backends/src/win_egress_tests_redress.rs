use super::*;
use wefton_contracts::platform_records::ClockEvidence;

fn fakes_hung(answers: Vec<IpAddr>, local: Vec<IpAddr>, delay_ms: u64) -> Fakes {
    let resolver = Arc::new(FakeResolver {
        answers,
        delay_ms,
        fail: false,
        calls: AtomicUsize::new(0),
        ignore_cancel: true,
        done: AtomicUsize::new(0),
    });
    let ifaces = Arc::new(FakeIfaces {
        addrs: local,
        delay_ms: 0,
        fail: false,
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

fn fakes_slow(
    answers: Vec<IpAddr>,
    local: Vec<IpAddr>,
    resolve_delay_ms: u64,
    iface_delay_ms: u64,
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
        delay_ms: iface_delay_ms,
        fail: false,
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

#[test]
fn redress_framing_strict() {
    for bad in [
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nNoColonHere\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\n Fold: x\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\n: novalue\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nH: caf\u{e9}\r\n\r\n",
        "CONNECT proxy.example.com:+443 HTTP/1.1\r\n\r\n",
        "CONNECT proxy.example.com:00443 HTTP/1.1\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nH: ok\r\nBADLINE\r\n\r\n",
    ] {
        assert!(
            parse_connect_head(bad.as_bytes()).is_err(),
            "strict head refuses {bad:?}"
        );
    }
    let mut ctl = b"CONNECT proxy.example.com:443 HTTP/1.1\r\nH: v".to_vec();
    ctl.push(0x01);
    ctl.extend_from_slice(b"ue\r\n\r\n");
    assert!(parse_connect_head(&ctl).is_err());
    let good = "CONNECT proxy.example.com:443 HTTP/1.1\r\nHost: proxy.example.com:443\r\nX-A: b: c\r\nEmpty:\r\n\r\n";
    assert!(parse_connect_head(good.as_bytes()).is_ok());
    assert!(parse_connect_head(b"CONNECT h:0 HTTP/1.1\r\n\r\n").is_ok());
    let mut over = b"CONNECT proxy.example.com:443 HTTP/1.1\r\nH: ".to_vec();
    over.extend_from_slice(&vec![b'A'; 8200]);
    over.extend_from_slice(b"\r\n\r\n");
    assert!(parse_connect_head(&over).is_err());
    let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    let cancel = AtomicBool::new(false);
    let f = fakes(
        vec![global([9, 9, 9, 9])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let mut buf = connect_bytes("proxy.example.com", 443, "", &[]);
    buf.extend_from_slice(&vec![b'B'; 9000]);
    let decision = decide_connect(&buf, &approved, &gate, &f.deps, 5_000, &counters, &cancel);
    assert!(decision.is_ok(), "in-bound head with body proceeds");
    assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn redress_address_canonical() {
    let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
    let head = connect_bytes("proxy.example.com", 443, "", &[]);
    let mapped_self: IpAddr = "::ffff:8.8.8.8".parse().expect("mapped");
    let f = fakes(vec![mapped_self], vec![global([8, 8, 8, 8])], 0, false);
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    let cancel = AtomicBool::new(false);
    assert!(
        decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err(),
        "mapped form of a host address refuses"
    );
    assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    let mapped_global: IpAddr = "::ffff:9.9.9.9".parse().expect("mapped");
    let f = fakes(vec![mapped_global], vec![global([127, 0, 0, 1])], 0, false);
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    let decision = decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel)
        .expect("mapped global proceeds");
    assert_eq!(
        decision.dial_addr,
        SocketAddr::new(global([9, 9, 9, 9]), 443),
        "mapped dials its canonical v4 form"
    );
    for text in [
        "192.0.0.1",
        "192.31.196.1",
        "192.52.193.1",
        "192.88.99.1",
        "192.175.48.1",
        "2001:1::1",
        "2001:2::1",
        "2001:3::1",
        "2001:4:112::1",
        "2001:10::1",
        "2001:20::1",
        "2001:30::1",
        "2620:4f:8000::1",
        "3fff::1",
        "5f00::1",
        "::9.9.9.9",
    ] {
        let special: IpAddr = text.parse().expect("special addr");
        assert!(!is_global_ip(&special), "special refuses: {text}");
        let f = fakes(vec![special], vec![global([127, 0, 0, 1])], 0, false);
        let gate = SlotGate::new(8);
        let counters = Mutex::new(EgressCounters::default());
        assert!(
            decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err(),
            "special dials nothing: {text}"
        );
        assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    }
    let wide: IpAddr = "2001:4860:4860::8888".parse().expect("v6 global");
    assert!(is_global_ip(&wide));
    let f = fakes(vec![global([8, 8, 8, 8])], vec![], 0, false);
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    assert!(
        decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters, &cancel).is_err(),
        "empty interface evidence refuses"
    );
    assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    let f = fakes(vec![global([8, 8, 8, 8])], vec![], 0, false);
    assert!(
        WinEgress::start_with(
            spec("attempt-empty-1", &["proxy.example.com"], 5_000),
            f.deps
        )
        .is_err(),
        "empty start snapshot refuses"
    );
}

#[test]
fn redress_deadline_single() {
    let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
    let head = connect_bytes("proxy.example.com", 443, "", &[]);
    let f = fakes_slow(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        400,
        400,
    );
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let slow = decide_connect(&head, &approved, &gate, &f.deps, 600, &counters, &cancel);
    assert!(slow.is_err(), "phases share one deadline");
    assert_eq!(f.dialer.calls.load(Ordering::SeqCst), 0);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the shared deadline bounds the total"
    );
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let gate = SlotGate::new(8);
    let counters = Mutex::new(EgressCounters::default());
    let spent = decide_connect(&head, &approved, &gate, &f.deps, 0, &counters, &cancel);
    assert!(spent.is_err());
    assert_eq!(f.resolver.calls.load(Ordering::SeqCst), 0);
    let mut past = spec("attempt-abs-1", &["proxy.example.com"], 5_000);
    past.deadline.absolute_not_after_utc =
        std::time::SystemTime::now().checked_sub(Duration::from_secs(1));
    past.deadline.clock_evidence = ClockEvidence::Verified;
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    assert!(
        WinEgress::start_with(past, f.deps).is_err(),
        "past absolute deadline refuses start"
    );
    let mut unconfirmed = spec("attempt-abs-2", &["proxy.example.com"], 5_000);
    unconfirmed.deadline.absolute_not_after_utc =
        std::time::SystemTime::now().checked_sub(Duration::from_secs(1));
    unconfirmed.deadline.clock_evidence = ClockEvidence::Unconfirmed;
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) =
        WinEgress::start_with(unconfirmed, f.deps).expect("unconfirmed uses remaining");
    owner.stop().expect("stop");
}

#[test]
fn redress_resolver_owned() {
    let approved = vec![("proxy.example.com".to_string(), APPROVED_PORT)];
    let head = connect_bytes("proxy.example.com", 443, "", &[]);
    let f = fakes_hung(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        800,
    );
    let gate = SlotGate::new(1);
    let counters = Mutex::new(EgressCounters::default());
    let cancel = AtomicBool::new(false);
    let first = decide_connect(&head, &approved, &gate, &f.deps, 100, &counters, &cancel);
    assert!(first.is_err());
    assert_eq!(
        gate.in_use(),
        1,
        "the slot stays held until the live op completes"
    );
    let counters2 = Mutex::new(EgressCounters::default());
    let second = decide_connect(&head, &approved, &gate, &f.deps, 5_000, &counters2, &cancel);
    assert!(
        second.is_err(),
        "a second op refuses while the straggler holds the only slot"
    );
    let start = Instant::now();
    while gate.in_use() > 0 {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the straggler releases its slot on completion"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.resolver.done.load(Ordering::SeqCst), 1);
    let f = fakes_hung(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        800,
    );
    let done_flag = Arc::clone(&f.resolver);
    let (owner, _) = WinEgress::start_with(
        spec("attempt-strag-1", &["tunnel.example.com"], 500),
        f.deps,
    )
    .expect("starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let status = read_head(&client, 8_000);
    assert!(status.starts_with(b"HTTP/1.1 403"));
    drop(client);
    let evidence = owner.stop().expect("stop joins the straggler");
    assert_eq!(evidence.tunnels_unconfirmed, 0);
    assert_eq!(
        done_flag.done.load(Ordering::SeqCst),
        1,
        "stop joined the live resolution"
    );
}

#[test]
fn redress_relay_eof() {
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-eof-1", &["tunnel.example.com"], 600_000),
        f.deps,
    )
    .expect("starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let status = read_head(&client, 10_000);
    assert!(status.starts_with(b"HTTP/1.1 200"));
    let peer = f.dialer.take_peer().expect("upstream peer");
    client
        .shutdown(std::net::Shutdown::Write)
        .expect("half-close");
    let start = Instant::now();
    while owner.active_tunnels() > 0 && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let half_freed = owner.active_tunnels() == 0;
    drop(client);
    drop(peer);
    owner.stop().expect("stop after half-close");
    assert!(half_freed, "the relay ends on client half-close");
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-eof-2", &["tunnel.example.com"], 600_000),
        f.deps,
    )
    .expect("starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    assert!(read_head(&client, 10_000).starts_with(b"HTTP/1.1 200"));
    let peer = f.dialer.take_peer().expect("peer");
    peer.shutdown(std::net::Shutdown::Write)
        .expect("peer half-close");
    let sender = std::thread::spawn(move || {
        let chunk = vec![7u8; 65536];
        for _ in 0..128 {
            if client.write_all(&chunk).is_err() {
                break;
            }
        }
    });
    let start = Instant::now();
    while owner.active_tunnels() > 0 && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let blocked_freed = owner.active_tunnels() == 0;
    drop(peer);
    owner.stop().expect("stop after blocked EOF");
    let _ = sender.join();
    assert!(blocked_freed, "a write-blocked relay ends on peer EOF");
}

#[test]
fn redress_relay_accounting() {
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-cap-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    const C2S: usize = 600 * 1024;
    const S2C: usize = 600 * 1024 + 1;
    let up_body = vec![3u8; C2S];
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &up_body))
        .expect("CONNECT+body");
    let status = read_head(&client, 10_000);
    assert!(status.starts_with(b"HTTP/1.1 200"));
    let mut peer = f.dialer.take_peer().expect("peer");
    let seen = read_exact_timeout(&mut peer, C2S, 15_000);
    assert_eq!(seen, up_body);
    peer.write_all(&vec![4u8; S2C]).expect("reply");
    peer.flush().expect("flush");
    let _ = client.set_read_timeout(Some(Duration::from_millis(5_000)));
    let mut got = 0usize;
    let mut chunk = [0u8; 8192];
    loop {
        match client.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => break,
        }
    }
    drop(client);
    drop(peer);
    let evidence = owner.stop().expect("stop after large transfer");
    assert_eq!(
        evidence.counters.tunnels_capped, 0,
        "over 1 MiB total is not capped"
    );
    assert_eq!(got, S2C, "the full downstream volume arrives");
    for peak in [
        evidence.counters.peak_buffered_client_to_upstream,
        evidence.counters.peak_buffered_upstream_to_client,
    ] {
        assert!(
            peak > 0 && 2 * peak + u64::from(LOCAL_PIPE_WINDOW) <= MAX_BYTES_PER_DIRECTION,
            "relay read-ahead plus the pipe window must fit 64 KiB, pump read {peak} bytes"
        );
    }
    assert_eq!(
        evidence.counters.bytes_client_to_upstream as usize, C2S,
        "upstream tally is exact over 1 MiB"
    );
    assert_eq!(
        evidence.counters.bytes_upstream_to_client as usize, S2C,
        "downstream tally is exact over 1 MiB"
    );
}

#[test]
fn redress_write_tally() {
    let (client_read_relay, _client_read_test) = loopback_pair();
    let (upstream_read_relay, mut upstream_test) = loopback_pair();
    let (upstream_write_relay, _upstream_write_test) = loopback_pair();
    upstream_test
        .write_all(&vec![44u8; 8192])
        .expect("seed chunk");
    upstream_test.flush().expect("flush");
    let sink = Arc::new(Mutex::new(Vec::new()));
    let partial = PartialWriter {
        allowance: Arc::new(AtomicUsize::new(1000)),
        sink: Arc::clone(&sink),
    };
    let counters = Mutex::new(EgressCounters::default());
    let activity = Arc::new(Mutex::new(Instant::now()));
    let outcome = relay_pair(
        StreamBox::Tcp(client_read_relay),
        StreamBox::Partial(partial),
        StreamBox::Tcp(upstream_read_relay),
        StreamBox::Tcp(upstream_write_relay),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        &counters,
        activity,
        0,
        Arc::new(SystemClock),
    );
    assert_eq!(outcome.upstream_to_client, 1000, "only written bytes tally");
    assert_eq!(outcome.client_to_upstream, 0);
    assert_eq!(sink.lock().expect("sink").len(), 1000);
}

#[test]
fn redress_stop_cancels_resolve() {
    let f = fakes_hung(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        3_600_000,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-stopdns-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("starts");
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let deadline = Instant::now() + Duration::from_secs(60);
    while f.resolver.calls.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "resolver was never entered");
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    let evidence = owner.stop().expect("stop cancels the in-flight resolve");
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "stop returns well inside its bound, took {:?}",
        started.elapsed()
    );
    assert_eq!(evidence.tunnels_unconfirmed, 0);
    drop(client);
}

#[test]
fn redress_sid_wildcard() {
    for bad in [
        sid_with(1, 2, 0),
        sid_with(2, 2, 0),
        sid_with(5, 2, 0),
        sid_with(8, 2, 4),
        sid_with(8, 1, 0),
    ] {
        assert!(
            appcontainer_sid_len(&bad).is_none(),
            "wildcard or malformed SID refuses"
        );
        let mut s = spec("attempt-wildsid-1", &["proxy.example.com"], 5_000);
        s.appcontainer_sid = bad;
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        assert!(
            WinEgress::start_with(s, f.deps).is_err(),
            "start refuses a wildcard or malformed SID"
        );
    }
    assert!(appcontainer_sid_len(&app_sid(9)).is_some());
    assert!(appcontainer_sid_len(&sid_with(12, 2, 0)).is_some());
}

#[test]
fn redress_budget_counts_down() {
    let mut f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    // The budget expires on the injected clock, not by sleeping past it:
    // under load the serve thread used to miss its 1 ms head window and
    // answer 400 instead of the asserted 403.
    let clock = ManualClock::new();
    f.deps.clock = Arc::new(clock.clone());
    let dialer = Arc::clone(&f.dialer);
    let (owner, _) = WinEgress::start_with(
        spec("attempt-budget-1", &["tunnel.example.com"], 1_200),
        f.deps,
    )
    .expect("starts");
    clock.advance(Duration::from_millis(1_400));
    let (server_end, mut client) = loopback_pair();
    owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let status = read_head(&client, 5_000);
    assert!(
        status.starts_with(b"HTTP/1.1 403"),
        "an expired start budget denies CONNECT"
    );
    assert_eq!(dialer.calls.load(Ordering::SeqCst), 0);
    drop(client);
    owner.stop().expect("stop");
}

#[test]
fn redress_completion_order() {
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let (owner, _) = WinEgress::start_with(
        spec("attempt-cord-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("starts");
    for _ in 0..1000 {
        let (server_end, mut client) = loopback_pair();
        let id = owner.handle_client(server_end).expect("slot");
        client
            .write_all(&connect_bytes("forbidden.example.com", 443, "", &[]))
            .expect("deny CONNECT");
        let status = read_head(&client, 5_000);
        assert!(status.starts_with(b"HTTP/1.1 403"));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let live = owner.inner.live.lock().expect("live");
            let present = live.iter().any(|r| r.id == id);
            let in_use = owner.inner.tunnels.in_use();
            drop(live);
            if !present {
                assert_eq!(in_use, 0, "the record leaves only after the slot is free");
                break;
            }
            assert!(Instant::now() < deadline, "tunnel record did not leave");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(client);
    }
    owner.stop().expect("stop after order probe");
}

#[test]
fn redress_relay_activity_uses_injected_clock() {
    let mut f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let clock = ManualClock::new();
    f.deps.clock = Arc::new(clock.clone());
    let dialer = Arc::clone(&f.dialer);
    let (owner, _) = WinEgress::start_with(
        spec("attempt-relay-clock-1", &["tunnel.example.com"], 30_000),
        f.deps,
    )
    .expect("starts");
    owner.set_idle_scan_ms(200);
    // Run the injected clock ahead of wall time: relay activity stamped
    // on the wall clock would read as idle on the injected clock.
    clock.advance(Duration::from_millis(500));
    let (server_end, mut client) = loopback_pair();
    let id = owner.handle_client(server_end).expect("slot");
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT");
    let status = read_head(&client, 5_000);
    assert!(
        status.starts_with(b"HTTP/1.1 200"),
        "approved CONNECT relays: {status:?}"
    );
    let mut peer = dialer.take_peer().expect("upstream peer");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("client timeout");
    peer.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("peer timeout");
    // Read the tunnel's current stamp through the live record on every
    // poll: the serve thread swaps the activity tracker after answering
    // 200, so a cloned tracker may be the stale pre-relay one.
    let current_stamp = || {
        let live = owner.inner.live.lock().expect("live");
        live.iter()
            .find(|r| r.id == id)
            .map(|r| *r.last_activity.lock().expect("activity"))
    };
    let wall_start = Instant::now();
    let opened = loop {
        if let Some(stamp) = current_stamp() {
            break stamp;
        }
        assert!(
            wall_start.elapsed() < Duration::from_secs(60),
            "tunnel record appears"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(opened, clock.now(), "tunnel opens on the injected clock");
    // Move the injected clock forward (less than the idle bound) and relay
    // in both directions, so a correct stamp differs from the opening stamp.
    clock.advance(Duration::from_millis(100));
    let stamped = clock.now();
    client.write_all(b"ping").expect("client write");
    let mut got = [0u8; 4];
    peer.read_exact(&mut got).expect("peer read");
    assert_eq!(&got, b"ping");
    peer.write_all(b"pong").expect("peer write");
    client.read_exact(&mut got).expect("client read");
    assert_eq!(&got, b"pong");
    let wall_start = Instant::now();
    let last = loop {
        match current_stamp() {
            // Only a relay-pump stamp can move the value off the opening
            // stamp; the tracker swap itself keeps the same value.
            Some(stamp) if stamp != opened => break Some(stamp),
            Some(_) if wall_start.elapsed() > Duration::from_secs(60) => break current_stamp(),
            Some(_) => std::thread::sleep(Duration::from_millis(5)),
            // The record only disappears when the tunnel is torn down; in
            // that case the idle-kill counter below carries the verdict.
            None => break None,
        }
    };
    assert_eq!(
        last,
        Some(stamped),
        "relay activity is stamped on the injected clock"
    );
    // Let the watchdog scan without advancing the injected clock: the
    // active tunnel must not be reaped as idle.
    let wall_start = Instant::now();
    while wall_start.elapsed() < Duration::from_millis(300) {
        assert_eq!(
            owner.counters().tunnels_closed_idle,
            0,
            "active tunnel must not be killed as idle when the injected clock did not advance"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(client);
    drop(peer);
    owner.stop().expect("stop");
}

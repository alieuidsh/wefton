use super::*;
use std::os::windows::io::{FromRawHandle, RawHandle};

#[allow(unsafe_code)]
fn open_pipe_client(name: &str) -> windows::core::Result<std::fs::File> {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::core::PCWSTR;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let desired = 0x0001 | 0x0002 | 0x00100000;
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            desired,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )?
    };
    Ok(unsafe { std::fs::File::from_raw_handle(handle.0 as RawHandle) })
}

fn wait_open(name: &str, timeout_ms: u64) -> Option<std::fs::File> {
    let start = Instant::now();
    loop {
        if let Ok(file) = open_pipe_client(name) {
            return Some(file);
        }
        if start.elapsed() >= Duration::from_millis(timeout_ms) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn pipe_read_head(file: &mut std::fs::File) -> Vec<u8> {
    let mut out = Vec::new();
    let mut one = [0u8; 1];
    loop {
        match file.read(&mut one) {
            Ok(0) => break,
            Ok(_) => {
                out.push(one[0]);
                if out.len() >= 4 && out[out.len() - 4..] == *b"\r\n\r\n" {
                    break;
                }
                if out.len() > 16384 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    out
}

fn pipe_head_timeout(client: &std::fs::File, timeout_ms: u64) -> Vec<u8> {
    let mut dup = client.try_clone().expect("dup pipe client");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(pipe_read_head(&mut dup));
    });
    rx.recv_timeout(Duration::from_millis(timeout_ms.max(60_000)))
        .expect("pipe head arrives in time")
}

fn pipe_read_exact_timeout(client: &std::fs::File, n: usize, timeout_ms: u64) -> Vec<u8> {
    let mut dup = client.try_clone().expect("dup pipe client");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![0u8; n];
        let done = dup.read_exact(&mut out).map(|()| out);
        let _ = tx.send(done);
    });
    rx.recv_timeout(Duration::from_millis(timeout_ms.max(60_000)))
        .expect("pipe bytes arrive in time")
        .expect("exact pipe bytes")
}

#[allow(unsafe_code)]
fn intended_ace_mask(raw: u64, sid: &[u8]) -> Option<u32> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetKernelObjectSecurity, GetSecurityDescriptorDacl, PSECURITY_DESCRIPTOR, PSID,
    };
    unsafe {
        let mut needed = 0u32;
        let _ = GetKernelObjectSecurity(
            HANDLE(raw as *mut std::ffi::c_void),
            DACL_SECURITY_INFORMATION.0,
            Some(PSECURITY_DESCRIPTOR(std::ptr::null_mut())),
            0,
            &mut needed,
        );
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        GetKernelObjectSecurity(
            HANDLE(raw as *mut std::ffi::c_void),
            DACL_SECURITY_INFORMATION.0,
            Some(PSECURITY_DESCRIPTOR(
                buf.as_mut_ptr() as *mut std::ffi::c_void
            )),
            needed,
            &mut needed,
        )
        .ok()?;
        let mut present = windows::core::BOOL::from(false);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = windows::core::BOOL::from(false);
        GetSecurityDescriptorDacl(
            PSECURITY_DESCRIPTOR(buf.as_ptr() as *mut std::ffi::c_void),
            &mut present,
            &mut dacl,
            &mut defaulted,
        )
        .ok()?;
        if !present.as_bool() || dacl.is_null() {
            return None;
        }
        let count = (*dacl).AceCount as u32;
        for index in 0..count {
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            GetAce(dacl as *const ACL, index, &mut ace).ok()?;
            if ace.is_null() {
                return None;
            }
            let header = &*(ace as *const ACE_HEADER);
            if header.AceType == 0 {
                let allowed = &*(ace as *const ACCESS_ALLOWED_ACE);
                let ace_sid = PSID(&allowed.SidStart as *const u32 as *mut std::ffi::c_void);
                let want = PSID(sid.as_ptr() as *mut std::ffi::c_void);
                if EqualSid(ace_sid, want).is_ok() {
                    return Some(allowed.Mask);
                }
            }
        }
        None
    }
}

#[test]
fn native_start_invalid_sid() {
    let _gate = native_gate();
    for (round, bad) in [vec![9u8, 9, 9], vec![1u8, 1, 0, 0, 0, 0, 0]]
        .into_iter()
        .enumerate()
    {
        let mut s = spec(
            &format!("attempt-badsid-{round}"),
            &["proxy.example.com"],
            5_000,
        );
        s.appcontainer_sid = bad;
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        assert!(
            WinEgress::start_with(s, f.deps).is_err(),
            "start fails without listener ownership"
        );
    }
}

#[test]
fn native_pipe_sid_dacl() {
    let _gate = native_gate();
    let intended = app_sid(11);
    let other = app_sid(77);
    let everyone = vec![1u8, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    let users = vec![1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];
    let name = random_pipe_name().expect("name");
    assert!(
        create_pipe_instance(&name, &everyone).is_err(),
        "a non-appcontainer SID is refused"
    );
    assert!(
        create_pipe_instance(&name, &users).is_err(),
        "a non-appcontainer SID is refused"
    );
    assert!(
        create_pipe_instance(&name, &[9u8, 9, 9]).is_err(),
        "a short SID is refused"
    );
    for bad in [
        sid_with(1, 2, 0),
        sid_with(2, 2, 0),
        sid_with(5, 2, 0),
        sid_with(8, 2, 4),
    ] {
        assert!(
            create_pipe_instance(&name, &bad).is_err(),
            "a wildcard or malformed SID is refused"
        );
    }
    let raw = create_pipe_instance(&name, &intended).expect("intended appcontainer accepted");
    let mask = intended_ace_mask(raw, &intended).expect("intended ACE present");
    assert_eq!(
        mask & 0x0004,
        0,
        "the client holds no instance-creation right"
    );
    assert_eq!(
        mask & (0x0001 | 0x0002 | 0x00100000),
        0x0001 | 0x0002 | 0x00100000,
        "the client holds data rights"
    );
    assert!(
        intended_ace_mask(raw, &other).is_none(),
        "a second SID has no ACE"
    );
    assert!(
        intended_ace_mask(raw, &everyone).is_none(),
        "everyone has no ACE"
    );
    close_pipe_handle(raw);
}

#[test]
fn native_pipe_echo() {
    let _gate = native_gate();
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let mut s = spec("attempt-necho-1", &["tunnel.example.com"], 30_000);
    s.appcontainer_sid = app_sid(21);
    let (owner, pipe_id) = WinEgress::start_with(s, f.deps).expect("starts");
    let client = wait_open(&pipe_id, 60_000).expect("client opens the owned pipe");
    let tail = &pipe_id[PIPE_NAMESPACE_PREFIX.len()..];
    let remote: Vec<u16> = format!("\\\\127.0.0.1\\pipe\\wefton-egress-{tail}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    assert!(
        remote_open_refused(&remote),
        "remote open of the live listener fails"
    );
    const EACH: usize = 512 * 1024;
    let up_body: Vec<u8> = (0..EACH).map(|i| (i % 251) as u8).collect();
    let down_body: Vec<u8> = (0..EACH).map(|i| (255 - (i % 251)) as u8).collect();
    let mut head_client = client.try_clone().expect("dup pipe client");
    head_client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
        .expect("CONNECT head");
    let status = pipe_head_timeout(&client, 10_000);
    assert!(
        status.starts_with(b"HTTP/1.1 200"),
        "allowed CONNECT gets 200"
    );
    let mut writer_client = client.try_clone().expect("dup pipe client");
    let body = up_body.clone();
    let writer = std::thread::spawn(move || writer_client.write_all(&body));
    let mut peer = f.dialer.take_peer().expect("peer");
    let seen = read_exact_timeout(&mut peer, EACH, 15_000);
    assert_eq!(seen, up_body);
    peer.write_all(&down_body).expect("reply");
    peer.flush().expect("flush");
    let got = pipe_read_exact_timeout(&client, EACH, 15_000);
    assert_eq!(got, down_body);
    writer
        .join()
        .expect("writer joins")
        .expect("CONNECT+body writes");
    drop(client);
    drop(peer);
    let evidence = owner.stop().expect("clean stop");
    assert_eq!(evidence.active_after, 0);
    assert_eq!(evidence.tunnels_unconfirmed, 0);
    assert!(
        evidence.elapsed_ms < 60_000,
        "stop joins inside its generous bound"
    );
}

#[test]
fn native_pipe_pool16() {
    let _gate = native_gate();
    let handles_before = count_handles();
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let mut s = spec("attempt-npool-1", &["tunnel.example.com"], 60_000);
    s.appcontainer_sid = app_sid(31);
    let (owner, pipe_id) = WinEgress::start_with(s, f.deps).expect("starts");
    let mut clients = Vec::new();
    for i in 0..16usize {
        let mut client = wait_open(&pipe_id, 60_000).unwrap_or_else(|| panic!("client {i} opens"));
        client
            .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
            .expect("CONNECT");
        let status = pipe_head_timeout(&client, 10_000);
        assert!(status.starts_with(b"HTTP/1.1 200"), "client {i} gets 200");
        clients.push(client);
    }
    assert_eq!(owner.active_tunnels(), 16);
    assert!(
        wait_open(&pipe_id, 1_000).is_none(),
        "a 17th client finds the pool busy"
    );
    for (i, client) in clients.iter_mut().enumerate() {
        client.write_all(&vec![i as u8; 1024]).expect("up");
    }
    let mut peers = Vec::new();
    for _ in 0..16 {
        let mut peer = f.dialer.take_peer().expect("peer");
        let got = read_exact_timeout(&mut peer, 1024, 10_000);
        assert_eq!(got.len(), 1024);
        peer.write_all(&got).expect("echo");
        peer.flush().expect("flush");
        peers.push(peer);
    }
    for (i, client) in clients.iter_mut().enumerate() {
        let want = vec![i as u8; 1024];
        let got = pipe_read_exact_timeout(client, 1024, 15_000);
        assert_eq!(got, want, "tunnel {i} carries its own bytes");
    }
    drop(clients);
    drop(peers);
    let evidence = owner.stop().expect("pool stop joins all");
    assert_eq!(evidence.tunnels_unconfirmed, 0);
    assert_eq!(evidence.active_after, 0);
    assert!(
        evidence.elapsed_ms < 60_000,
        "pool teardown stays inside its generous bound"
    );
    let handles_after = wait_handles_within(handles_before, 24);
    assert!(
        handles_after <= handles_before + 24,
        "no handle residue: {handles_before} -> {handles_after}"
    );
}

#[test]
fn native_pipe_shutdown_drain() {
    let _gate = native_gate();
    let before = count_handles();
    for round in 0..3u32 {
        let f = fakes(
            vec![global([8, 8, 8, 8])],
            vec![global([127, 0, 0, 1])],
            0,
            false,
        );
        let mut s = spec(
            &format!("attempt-ndrain-{round}"),
            &["tunnel.example.com"],
            30_000,
        );
        s.appcontainer_sid = app_sid(41);
        let (owner, pipe_id) = WinEgress::start_with(s, f.deps).expect("starts");
        let mut first = wait_open(&pipe_id, 60_000).expect("first client opens");
        first
            .write_all(&connect_bytes("tunnel.example.com", 443, "", &[]))
            .expect("CONNECT");
        assert!(
            pipe_head_timeout(&first, 10_000).starts_with(b"HTTP/1.1 200"),
            "first client tunnels"
        );
        let second = wait_open(&pipe_id, 60_000).expect("second client opens while first tunnels");
        let third = wait_open(&pipe_id, 60_000).expect("third client opens");
        let evidence = owner.stop().expect("stop drains pending and active");
        assert_eq!(evidence.tunnels_unconfirmed, 0);
        assert_eq!(evidence.active_after, 0);
        drop(first);
        drop(second);
        drop(third);
    }
    let after = wait_handles_within(before, 8);
    assert!(
        after <= before + 8,
        "no handle residue: {before} -> {after}"
    );
}

#[test]
fn native_completion_order_pipe() {
    let _gate = native_gate();
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let mut s = spec("attempt-ncord-1", &["tunnel.example.com"], 30_000);
    s.appcontainer_sid = app_sid(51);
    let (owner, pipe_id) = WinEgress::start_with(s, f.deps).expect("starts");
    for _ in 0..100 {
        let mut client = wait_open(&pipe_id, 60_000).expect("client opens");
        client
            .write_all(&connect_bytes("forbidden.example.com", 443, "", &[]))
            .expect("deny");
        let status = pipe_head_timeout(&client, 10_000);
        assert!(status.starts_with(b"HTTP/1.1 403"));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let live = owner.inner.live.lock().expect("live");
            let empty = live.is_empty();
            let in_use = owner.inner.tunnels.in_use();
            drop(live);
            if empty {
                assert_eq!(
                    in_use, 0,
                    "the pipe record leaves only after the slot is free"
                );
                break;
            }
            assert!(Instant::now() < deadline, "pipe record did not leave");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(client);
    }
    owner.stop().expect("stop");
}

#[test]
fn native_pipe_client_eof() {
    let _gate = native_gate();
    let f = fakes(
        vec![global([8, 8, 8, 8])],
        vec![global([127, 0, 0, 1])],
        0,
        false,
    );
    let mut s = spec("attempt-neof-1", &["tunnel.example.com"], 600_000);
    s.appcontainer_sid = app_sid(61);
    let (owner, pipe_id) = WinEgress::start_with(s, f.deps).expect("starts");
    let mut client = wait_open(&pipe_id, 60_000).expect("client opens");
    let body = vec![9u8; 32 * 1024];
    client
        .write_all(&connect_bytes("tunnel.example.com", 443, "", &body))
        .expect("CONNECT+body");
    assert!(
        pipe_head_timeout(&client, 10_000).starts_with(b"HTTP/1.1 200"),
        "client tunnels"
    );
    let mut peer = f.dialer.take_peer().expect("peer");
    let seen = read_exact_timeout(&mut peer, 32 * 1024, 10_000);
    assert_eq!(seen, body);
    drop(client);
    let started = Instant::now();
    while owner.active_tunnels() > 0 && started.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        owner.active_tunnels(),
        0,
        "client EOF tears down the tunnel without stop"
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "teardown is prompt"
    );
    drop(peer);
    let evidence = owner.stop().expect("stop after EOF teardown");
    assert_eq!(evidence.tunnels_unconfirmed, 0);
}

#[test]
fn native_system_resolver_cancellable() {
    let token = CancelToken::new();
    let addrs = SystemResolver
        .resolve("localhost", 5_000, &token)
        .expect("localhost resolves");
    assert!(!addrs.is_empty(), "localhost has addresses");
    let token = Arc::new(CancelToken::new());
    let started = Instant::now();
    let hook_token = Arc::clone(&token);
    let worker = std::thread::spawn(move || {
        SystemResolver.resolve("nonexistent.invalid", 30_000, &hook_token)
    });
    std::thread::sleep(Duration::from_millis(150));
    token.cancel();
    let outcome = worker.join().expect("resolver worker");
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "cancelled resolve returns inside the bound, took {:?}",
        started.elapsed()
    );
    assert!(outcome.is_err(), "cancelled resolve fails");
}

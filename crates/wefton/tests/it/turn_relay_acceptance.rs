//! ACCEPTANCE: the model relay of one turn against a local provider.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::sync::{Arc, Mutex};

use wefton::app_entry::turn_relay::{
    FORWARD_FLAG, StoredDay, TurnRelay, Upstream, open_relay, open_relay_at,
};

const KEY: &str = "made-up-relay-key-0123456789";

fn provider() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        let body = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"relayed"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}"#;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(count) = stream.read(&mut chunk) {
                request.extend_from_slice(&chunk[..count]);
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if count == 0 || sent.len() >= length {
                    break;
                }
            }
            record
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).into_owned());
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

fn request(token: &str, model: &str) -> String {
    let body = format!(r#"{{"model":"{model}","messages":[{{"role":"user","content":"hi"}}]}}"#);
    format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn ask(relay: &TurnRelay, token: &str, model: &str) -> String {
    let mut stream = UnixStream::connect(relay.socket()).unwrap();
    stream.write_all(request(token, model).as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

fn limited(url: &str, data: &std::path::Path, turn: u64, day: u64) -> TurnRelay {
    open_relay(&Upstream {
        provider: "local",
        base_url: url,
        key: KEY,
        model: "m",
        turn_tokens: turn,
        day: Arc::new(StoredDay::new(data, "local", day)),
        session_dir: data,
    })
    .unwrap()
}

fn relay(url: &str) -> (TurnRelay, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    let relay = limited(url, data.path(), 100_000, 100_000);
    (relay, data)
}

fn relay_with_key(url: &str, key: &str) -> (TurnRelay, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    let relay = open_relay(&Upstream {
        provider: "local",
        base_url: url,
        key,
        model: "m",
        turn_tokens: 100_000,
        day: Arc::new(StoredDay::new(data.path(), "local", 100_000)),
        session_dir: data.path(),
    })
    .unwrap();
    (relay, data)
}

/// A certificate for `localhost` that no authority signed, and its key, made
/// for the test below only.
const UNSIGNED: &str = concat!(
    "MIIBlDCCATugAwIBAgIUcebruwlGFQD0paEqsYFu+uDBU5wwCgYIKoZIzj0EAwIwFDESMBAGA1UE",
    "AwwJbG9jYWxob3N0MCAXDTI2MTIyNDA1MjYwOFoYDzIxMjYxMTMwMDUyNjA4WjAUMRIwEAYDVQQD",
    "DAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATkClYkGglBbzcxri/4p3uCqtrN",
    "zObiTjwpdg3knEM4vuHhJ++N1NHvBOcEIC3cW1xevcIyjw1aJhtoy3Ot4++Io2kwZzAdBgNVHQ4E",
    "FgQUgbXbX4VG89FoEGBY6sm4ZkjiOh4wHwYDVR0jBBgwFoAUgbXbX4VG89FoEGBY6sm4ZkjiOh4w",
    "DwYDVR0TAQH/BAUwAwEB/zAUBgNVHREEDTALgglsb2NhbGhvc3QwCgYIKoZIzj0EAwIDRwAwRAIg",
    "DgFsIDD1ipQP1vhtYwdPjsW1D9j3NlTVFtTG8yOdCacCIHO+/ukSp41mVixBPrTDtw0h3iqPcR40",
    "a79FA9/Rm0Ra",
);
const UNSIGNED_KEY: &str = concat!(
    "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg/b6TWJ/3/M9QD+3ax2ynAZP/Nmcd",
    "0TIpaVsiKbyuvi+hRANCAATkClYkGglBbzcxri/4p3uCqtrNzObiTjwpdg3knEM4vuHhJ++N1NHv",
    "BOcEIC3cW1xevcIyjw1aJhtoy3Ot4++I",
);

/// A provider whose certificate nobody vouches for gets nothing: the
/// connection ends before the request, and with it the key, is sent.
#[test]
fn a_provider_with_an_unknown_certificate_never_gets_the_key() {
    use base64::Engine as _;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let der = |text: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .unwrap()
    };
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![der(UNSIGNED).into()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(der(UNSIGNED_KEY)).into(),
        )
        .unwrap();
    let config = Arc::new(config);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let read = Arc::new(Mutex::new(Vec::new()));
    let seen = read.clone();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let tls = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut stream = rustls::StreamOwned::new(tls, tcp);
            let mut bytes = [0u8; 1024];
            let ended = match stream.read(&mut bytes) {
                Ok(count) => String::from_utf8_lossy(&bytes[..count]).into_owned(),
                Err(error) => format!("refused: {error}"),
            };
            seen.lock().unwrap().push(ended);
        }
    });
    let (relay, _data) = relay(&format!("https://localhost:{port}/v1/"));
    let answer = ask(&relay, relay.token(), "local");
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if !read.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let read = read.lock().unwrap();
    assert!(!read.is_empty(), "the provider was never asked");
    for ended in read.iter() {
        assert!(ended.starts_with("refused:"), "{ended}");
    }
}

#[test]
fn usage_of_every_request_is_added_and_the_limits_hold_over_a_restart() {
    let (url, seen) = provider();
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let first = limited(&url, data, 100_000, 300);
    for _ in 0..2 {
        assert!(ask(&first, first.token(), "local").starts_with("HTTP/1.1 200"));
    }
    let usage = first.usage().unwrap().counters;
    assert_eq!(usage.input_count, Some(200));
    assert_eq!(usage.output_count, Some(40));
    assert!(first.limit_reached().is_none());
    drop(first);
    // A new process of the same day: 240 of 300 are gone.
    assert_eq!(StoredDay::new(data, "local", 300).used().unwrap(), 240);
    let second = limited(&url, data, 100_000, 300);
    assert!(ask(&second, second.token(), "local").starts_with("HTTP/1.1 200"));
    let answer = ask(&second, second.token(), "local");
    assert!(answer.contains("token_limit_reached"), "{answer}");
    assert!(second.limit_reached().is_some());
    let turn = limited(&url, data, 10, 100_000);
    let answer = ask(&turn, turn.token(), "local");
    assert!(answer.contains("token_limit_reached"), "{answer}");
    assert_eq!(seen.lock().unwrap().len(), 3, "a refused request went out");
}

#[test]
fn the_token_is_good_for_one_model_of_one_turn_and_the_key_stays_on_the_host() {
    let (url, seen) = provider();
    let (first, _first_data) = relay(&url);
    let (second, _second_data) = relay(&url);
    let answer = ask(&first, first.token(), "local");
    assert!(
        answer.contains("relayed") && !answer.contains(KEY),
        "{answer}"
    );
    assert!(
        seen.lock().unwrap()[0].contains(KEY),
        "the provider gets the key"
    );
    for (token, model) in [
        (second.token(), "local"),
        ("made-up-token", "local"),
        (first.token(), "m"),
        (first.token(), "another-model"),
    ] {
        let answer = ask(&first, token, model);
        assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
    assert_eq!(seen.lock().unwrap().len(), 1, "a refused request went out");
    assert!(!format!("{first:?}").contains(first.token()));
    let socket = first.socket().to_path_buf();
    drop(first);
    assert!(!socket.exists());
    assert!(UnixStream::connect(&socket).is_err());
}

#[test]
fn the_relay_answers_the_fixed_pi_model_name_on_the_same_route() {
    // pi starts with a fixed `--model wefton` (the sandbox argv is fixed
    // before the turn), so the token is good for that name too. Same
    // provider, same model, same budget: no other route opens.
    let (url, seen) = provider();
    let (relay, _data) = relay(&url);
    let answer = ask(&relay, relay.token(), "wefton");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("relayed"), "{answer}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0].contains("\"model\":\"m\""),
        "the fixed name maps to the route model: {}",
        seen[0]
    );
    assert!(seen[0].contains(KEY), "the real key rides upstream");
    let other = ask(&relay, relay.token(), "another-model");
    assert!(!other.starts_with("HTTP/1.1 200"), "{other}");
    assert!(!other.contains("relayed"), "{other}");
    let usage = relay.usage().unwrap();
    assert_eq!(usage.counters.input_count, Some(100));
    assert_eq!(usage.counters.output_count, Some(20));
}

#[test]
fn relay_at_a_fixed_path_serves_and_cleans_up() {
    let (url, _) = provider();
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("relay.sock");
    // A stale file from a crashed turn (or anything else) at the path is
    // removed: the next start cleans up.
    std::fs::write(&socket, b"stale").unwrap();
    let relay = open_relay_at(
        &Upstream {
            provider: "local",
            base_url: &url,
            key: KEY,
            model: "m",
            turn_tokens: 100_000,
            day: Arc::new(StoredDay::new(root.path(), "local", 100_000)),
            session_dir: root.path(),
        },
        &socket,
    )
    .unwrap();
    assert_eq!(relay.socket(), socket.as_path());
    let answer = ask(&relay, relay.token(), "local");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(socket.exists());
    drop(relay);
    assert!(!socket.exists(), "the socket dies with the relay");
}

/// A sandbox with its own empty network reaches the provider through the
/// socket and the forwarder, and holds no key.
#[test]
fn real_iso_turn_relay_serves_a_sandbox_without_network() {
    let (url, seen) = provider();
    let (relay, _data) = relay(&url);
    let script = r#"env; cat /proc/self/cmdline; exec 3<>/dev/tcp/127.0.0.1/18431; printf %s "$0" >&3; cat <&3"#;
    let output = Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .args(["--unshare-net", "--unshare-pid", "--die-with-parent"])
        .args(["--clearenv", "--setenv", "PATH", "/usr/bin:/bin", "--"])
        .arg(env!("CARGO_BIN_EXE_wefton"))
        .arg(FORWARD_FLAG)
        .arg(relay.socket())
        .args(["18431", "--", "bash", "-c", script])
        .arg(request(relay.token(), relay.model()))
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&output.stdout);
    assert!(shown.contains("relayed"), "{output:?}");
    assert!(!shown.contains(KEY), "the key is in the sandbox");
    assert!(seen.lock().unwrap()[0].contains(KEY));
}

/// The echoed key, with a character JSON escapes so the escaped form is
/// really a second form, not the plain key again.
const ECHO_KEY: &str = "echo-\"quoted\"-key-0123456789";

/// A provider that quotes the route's key back at the agent: plain, in
/// a JSON string, and base64-encoded, all in one error body padded past
/// every cutting length, or split across two stream pieces.
fn echo_provider() -> String {
    use base64::Engine as _;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let b64 = base64::engine::general_purpose::STANDARD.encode(ECHO_KEY.as_bytes());
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(count) = stream.read(&mut chunk) {
                request.extend_from_slice(&chunk[..count]);
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if count == 0 || sent.len() >= length {
                    break;
                }
            }
            let asked_stream = String::from_utf8_lossy(&request).contains("\"stream\":true");
            if !asked_stream {
                let pad = "p".repeat(5000);
                let escaped = ECHO_KEY.replace('\\', "\\\\").replace('"', "\\\"");
                let body = format!(
                    r#"{{"error":{{"message":"bad key {ECHO_KEY} quoted \"{escaped}\" encoded {b64} {pad}","code":"bad_key"}}}}"#,
                );
                let _ = write!(
                    stream,
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                continue;
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
            );
            // The key, JSON-escaped as a real chunk carries it,
            // contiguous on the wire but split across two pieces (flush
            // between), mid-key and mid-JSON; its base64 form rides along.
            let escaped = ECHO_KEY.replace('\\', "\\\\").replace('"', "\\\"");
            let cut = escaped.len() / 2;
            let _ = write!(
                stream,
                "data: {{\"choices\":[{{\"delta\":{{\"content\":\"leak:{}",
                &escaped[..cut]
            );
            let _ = stream.flush();
            std::thread::sleep(std::time::Duration::from_millis(50));
            let _ = write!(
                stream,
                "{} b64:{}\"}}}}]}}\n\ndata: {{\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5}}}}\n\ndata: [DONE]\n\n",
                &escaped[cut..],
                b64,
            );
        }
    });
    url
}

fn ask_body(relay: &TurnRelay, body: &str) -> String {
    let mut stream = UnixStream::connect(relay.socket()).unwrap();
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        relay.token(),
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

#[test]
fn an_upstream_echo_of_the_key_never_reaches_the_sandbox() {
    use base64::Engine as _;
    let url = echo_provider();
    let (relay, _data) = relay_with_key(&url, ECHO_KEY);
    let b64 = base64::engine::general_purpose::STANDARD.encode(ECHO_KEY.as_bytes());
    let escaped = ECHO_KEY.replace('\\', "\\\\").replace('"', "\\\"");
    assert_ne!(escaped, ECHO_KEY);
    // An error body quoting the key three ways: told by one sentence of
    // ours, and the key in it never passes in any form.
    let answer = ask_body(
        &relay,
        r#"{"model":"local","messages":[{"role":"user","content":"hi"}]}"#,
    );
    assert!(!answer.contains(ECHO_KEY), "plain key leaked: {answer}");
    assert!(!answer.contains(&escaped), "escaped key leaked: {answer}");
    assert!(!answer.contains(&b64), "base64 key leaked: {answer}");
    assert!(
        answer.contains("the provider refused the request: change the request and ask again"),
        "{answer}"
    );
    // A stream splitting the key across two pieces, base64 along.
    let answer = ask_body(
        &relay,
        r#"{"model":"local","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
    );
    assert!(!answer.contains(ECHO_KEY), "split key leaked: {answer}");
    assert!(!answer.contains(&b64), "stream base64 leaked: {answer}");
    // Not in one piece, and not cut in two by a chunk header either.
    for form in [ECHO_KEY, b64.as_str()] {
        for half in [&form[..form.len() / 2], &form[form.len() / 2..]] {
            assert!(!answer.contains(half), "half a key leaked: {answer}");
        }
    }
    assert!(answer.contains("***"), "{answer}");
    drop(relay);
}

#[test]
fn real_iso_two_turns_at_once_share_the_fixed_port_in_separate_namespaces() {
    use wefton_transports::pi_pi::PI_RELAY_PORT;
    let (url, _seen) = provider();
    let stub_port: u16 = url
        .rsplit(':')
        .next()
        .and_then(|tail| tail.strip_suffix("/v1/"))
        .and_then(|port| port.parse().ok())
        .unwrap();
    // Each sandbox tries the host stub's loopback port directly (only its
    // own loopback answers there: refused), then asks through the
    // forwarder on the fixed relay port both sandboxes bind at once.
    let script = format!(
        "if (exec 3<>/dev/tcp/127.0.0.1/{stub_port}) 2>/dev/null; then echo DIRECT-LEAK; else echo no-direct; fi; exec 3<>/dev/tcp/127.0.0.1/{PI_RELAY_PORT}; printf %s \"$0\" >&3; cat <&3"
    );
    let run = |relay: &TurnRelay| {
        Command::new("bwrap")
            .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
            .args(["--unshare-net", "--unshare-pid", "--die-with-parent"])
            .args(["--clearenv", "--setenv", "PATH", "/usr/bin:/bin", "--"])
            .arg(env!("CARGO_BIN_EXE_wefton"))
            .arg(FORWARD_FLAG)
            .arg(relay.socket())
            .args([
                PI_RELAY_PORT.to_string(),
                "--".into(),
                "bash".into(),
                "-c".into(),
                script.clone(),
            ])
            .arg(request(relay.token(), relay.model()))
            .output()
            .unwrap()
    };
    let (relay_a, _data_a) = relay(&url);
    let (relay_b, _data_b) = relay(&url);
    let (out_a, out_b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| run(&relay_a));
        let b = scope.spawn(|| run(&relay_b));
        (a.join().unwrap(), b.join().unwrap())
    });
    for (name, out) in [("first", out_a), ("second", out_b)] {
        let shown = String::from_utf8_lossy(&out.stdout);
        assert!(shown.contains("relayed"), "{name}: {out:?}");
        assert!(shown.contains("no-direct"), "{name}: {out:?}");
        assert!(!shown.contains("DIRECT-LEAK"), "{name}: {out:?}");
    }
}

#[test]
fn the_forwarder_ends_with_the_exit_code_of_its_program() {
    let status = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            FORWARD_FLAG,
            "/nonexistent.sock",
            "0",
            "--",
            "sh",
            "-c",
            "exit 7",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(7));
}

/// The relay's socket folder is made inside the given session folder,
/// and nothing of the relay is in /tmp.
#[test]
fn the_relay_socket_lives_in_the_given_session_folder() {
    let (url, _) = provider();
    let data = tempfile::tempdir().unwrap();
    let session = tempfile::tempdir().unwrap();
    let relay = open_relay(&Upstream {
        provider: "local",
        base_url: &url,
        key: KEY,
        model: "m",
        turn_tokens: 100_000,
        day: Arc::new(StoredDay::new(data.path(), "local", 100_000)),
        session_dir: session.path(),
    })
    .unwrap();
    assert!(relay.socket().starts_with(session.path()));
    assert!(relay.socket().exists());
    let folder = relay.socket().parent().unwrap().to_path_buf();
    let socket = relay.socket().to_path_buf();
    drop(relay);
    assert!(!folder.exists(), "the relay folder stays behind");
    assert!(!socket.exists());
}

/// A session folder too deep for a socket address still gets its
/// relay: binding goes through the open folder, and the socket is made
/// in the session folder all the same.
#[test]
fn a_deep_session_folder_still_gets_its_relay() {
    let (url, _) = provider();
    let data = tempfile::tempdir().unwrap();
    let deep = data.path().join("s".repeat(100));
    std::fs::create_dir(&deep).unwrap();
    let relay = open_relay(&Upstream {
        provider: "local",
        base_url: &url,
        key: KEY,
        model: "m",
        turn_tokens: 100_000,
        day: Arc::new(StoredDay::new(data.path(), "local", 100_000)),
        session_dir: &deep,
    })
    .unwrap();
    assert!(relay.socket().starts_with(&deep));
    assert!(relay.socket().as_os_str().len() > 107);
    assert!(relay.socket().exists());
}

/// Opening a relay removes nothing by name: a folder that only looks
/// like a relay folder of a dead process is left alone.
#[test]
fn opening_a_relay_removes_nothing_by_name() {
    let (url, _) = provider();
    let data = tempfile::tempdir().unwrap();
    let decoy = std::env::temp_dir().join("wefton-relay-4294967295-decoy");
    let _ = std::fs::remove_dir_all(&decoy);
    std::fs::create_dir(&decoy).unwrap();
    std::fs::write(decoy.join("note.txt"), "not a relay folder").unwrap();
    let relay = limited(&url, data.path(), 100_000, 100_000);
    assert!(decoy.join("note.txt").exists(), "the decoy was removed");
    drop(relay);
    assert!(decoy.join("note.txt").exists(), "the decoy was removed");
    std::fs::remove_dir_all(&decoy).unwrap();
}

/// Past the connection cap, new connections are refused at once: they
/// read EOF instead of waiting for an answer.
#[test]
fn connections_past_the_cap_are_refused_at_once() {
    use std::time::Duration;
    let (url, _) = provider();
    let data = tempfile::tempdir().unwrap();
    let relay = limited(&url, data.path(), 100_000, 100_000);
    let socket = relay.socket().to_path_buf();
    let mut streams = Vec::new();
    for _ in 0..40 {
        let stream = UnixStream::connect(&socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        streams.push(stream);
    }
    // The accept loop needs a moment for all forty; refused ones stay
    // refused, so waiting only settles the count.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let refused = loop {
        let mut refused = 0;
        for stream in &streams {
            let mut byte = [0u8; 1];
            if let Ok(0) = stream.try_clone().unwrap().read(&mut byte) {
                refused += 1;
            }
        }
        if refused >= 8 || std::time::Instant::now() > deadline {
            break refused;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(refused, 8, "40 connections, a cap of 32");
}

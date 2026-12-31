//! ACCEPTANCE: several providers behind one model name.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use wefton::app_entry::turn_relay::{StoredDay, TurnRelay, open_turn_relay};

const KEY_A: &str = "made-up-key-a-0123456789";
const KEY_B: &str = "made-up-key-b-0123456789";

fn response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn chat_ok(marker: &str) -> String {
    format!(
        r#"{{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{{"index":0,"message":{{"role":"assistant","content":"{marker}"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}}}"#
    )
}

/// A stub provider answering call `n` with `script[min(n, len - 1)]`.
fn scripted(script: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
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
            let mut guard = record.lock().unwrap();
            guard.push(String::from_utf8_lossy(&request).into_owned());
            let reply = script
                .get(guard.len().saturating_sub(1))
                .or(script.last())
                .cloned()
                .unwrap_or_default();
            drop(guard);
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (url, seen)
}

/// A stub provider answering call `n` with `script[min(n, len - 1)]`
/// after its delay in seconds. Each connection is served on its own
/// thread, so a delayed answer never blocks the next accept.
#[cfg(feature = "test-runtime")]
fn scripted_delayed(script: Vec<(String, u64)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let script = Arc::new(script);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let record = record.clone();
            let script = script.clone();
            std::thread::spawn(move || {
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
                let reply = {
                    let mut guard = record.lock().unwrap();
                    guard.push(String::from_utf8_lossy(&request).into_owned());
                    script
                        .get(guard.len().saturating_sub(1))
                        .or(script.last())
                        .cloned()
                        .unwrap_or_default()
                };
                std::thread::sleep(std::time::Duration::from_secs(reply.1));
                let _ = stream.write_all(reply.0.as_bytes());
            });
        }
    });
    (url, seen)
}

fn request_for(path: &str, token: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn chat_body(model: &str) -> String {
    format!(r#"{{"model":"{model}","messages":[{{"role":"user","content":"hi"}}]}}"#)
}

fn ask(relay: &TurnRelay, body: &str) -> String {
    ask_path(relay, "/v1/chat/completions", body)
}

fn ask_path(relay: &TurnRelay, path: &str, body: &str) -> String {
    let mut stream = UnixStream::connect(relay.socket()).unwrap();
    stream
        .write_all(request_for(path, relay.token(), body).as_bytes())
        .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

fn file_store(data: &std::path::Path) -> impl wefton_state_ports::store::StorePort {
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: data.to_path_buf(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
}

use crate::harness::keyring_guard::TestKeys;

fn store_provider(
    data: &std::path::Path,
    provider: &str,
    base_url: &str,
    model: &str,
    key: &str,
) -> TestKeys {
    std::fs::write(
        data.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    file_store(data)
        .insert(
            "api-routes",
            &InsertRecord {
                id: provider.into(),
                fields: [
                    ("baseUrl".into(), JsonValue::String(base_url.into())),
                    ("model".into(), JsonValue::String(model.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    // The keyring is shared across the suite's parallel tests; a busy
    // moment must not fail the test.
    let mut refused = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        let pasted = wefton_host_state::signin_store::api_keyring_operation(
            data,
            &format!("api-route.{provider}"),
            wefton_host_state::signin_store::ApiKeyringOperation::Paste(key.as_bytes()),
        );
        match pasted {
            Ok(_) => {
                TestKeys::all_end(data);
                return TestKeys::of(data);
            }
            Err(error) => refused = Some(error),
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    panic!("the test keyring takes the test key: {refused:?}");
}

fn store_route(data: &std::path::Path, name: &str, entries: &[(&str, &str)], api: Option<&str>) {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let entries = JsonValue::Array(
        entries
            .iter()
            .map(|(provider, model)| {
                JsonValue::Object(
                    [
                        (
                            "provider".to_string(),
                            JsonValue::String(provider.to_string()),
                        ),
                        ("model".to_string(), JsonValue::String(model.to_string())),
                    ]
                    .into(),
                )
            })
            .collect(),
    );
    let mut fields = std::collections::BTreeMap::from([("entries".to_string(), entries)]);
    if let Some(api) = api {
        fields.insert("api".to_string(), JsonValue::String(api.to_string()));
    }
    file_store(data)
        .insert(
            "api-route-lists",
            &InsertRecord {
                id: name.into(),
                fields,
            },
        )
        .unwrap();
}

#[test]
fn routed_turn_fails_over_to_the_next_entry() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (bad_url, bad_seen) = scripted(vec![response(
        "500 Internal Server Error",
        r#"{"error":{"message":"boom"}}"#,
    )]);
    let (good_url, good_seen) = scripted(vec![response("200 OK", &chat_ok("served-by-b"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &bad_url, "m", KEY_A);
    let _key_b = store_provider(data, "b", &good_url, "m", KEY_B);
    store_route(data, "mix", &[("a", "m"), ("b", "m")], None);
    let relay = open_turn_relay(data, "mix", data).unwrap();
    assert_eq!(relay.model(), "mix");
    let answer = ask(&relay, &chat_body("mix"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("served-by-b"), "{answer}");
    assert_eq!(bad_seen.lock().unwrap().len(), 1);
    assert_eq!(good_seen.lock().unwrap().len(), 1);
    // Each key went to its own provider only.
    assert!(bad_seen.lock().unwrap()[0].contains(KEY_A));
    assert!(!bad_seen.lock().unwrap()[0].contains(KEY_B));
    assert!(good_seen.lock().unwrap()[0].contains(KEY_B));
    assert!(!good_seen.lock().unwrap()[0].contains(KEY_A));
}

#[test]
fn default_route_uses_every_stored_key_in_table_order() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    // nim sorts before groq in the provider table, so it serves first.
    let (nim_url, nim_seen) = scripted(vec![response("200 OK", &chat_ok("served-by-nim"))]);
    let (groq_url, groq_seen) = scripted(vec![response("200 OK", &chat_ok("served-by-groq"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_groq = store_provider(data, "groq", &groq_url, "m", KEY_A);
    let _key_nim = store_provider(data, "nim", &nim_url, "m", KEY_B);
    let relay = open_turn_relay(data, "default", data).unwrap();
    assert_eq!(relay.model(), "all-keys", "the word stands for that route");
    let answer = ask(&relay, &chat_body("all-keys"));
    assert!(answer.contains("served-by-nim"), "{answer}");
    assert_eq!(nim_seen.lock().unwrap().len(), 1);
    assert_eq!(groq_seen.lock().unwrap().len(), 0);
}

#[test]
fn day_limit_counts_once_over_failover() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (bad_url, _) = scripted(vec![response(
        "500 Internal Server Error",
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":10,"completion_tokens":10}}"#,
    )]);
    let (good_url, _) = scripted(vec![response("200 OK", &chat_ok("served-by-b"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &bad_url, "m", KEY_A);
    let _key_b = store_provider(data, "b", &good_url, "m", KEY_B);
    store_route(data, "mix", &[("a", "m"), ("b", "m")], None);
    let relay = open_turn_relay(data, "mix", data).unwrap();
    let answer = ask(&relay, &chat_body("mix"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let usage = relay.usage().unwrap().counters;
    assert_eq!(usage.input_count, Some(110));
    assert_eq!(usage.output_count, Some(30));
    // The failed attempt's tokens plus the success, counted once each.
    assert_eq!(StoredDay::new(data, "mix", 10_000).used().unwrap(), 140);
    assert!(relay.limit_reached().is_none());
}

/// A limit changed while a turn runs counts from its next request on: lowered
/// it stops the turn, raised it lets the same turn go on.
#[test]
fn a_limit_changed_while_a_turn_runs_counts_from_its_next_request() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (url, seen) = scripted(vec![response("200 OK", &chat_ok("ok"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key = store_provider(data, "a", &url, "m", KEY_A);
    store_route(data, "mix", &[("a", "m")], None);
    let relay = open_turn_relay(data, "mix", data).unwrap();
    let limit = |route: &str, flag: &str, value: &str| {
        let set = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["api-route", "route-limits", "--route", route, flag, value])
            .args(["--actor", "human:owner", "--data-dir"])
            .arg(data)
            .env_remove("WEFTON_AGENT_ID")
            .env_remove("WEFTON_AGENT")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&set.stderr);
        assert!(set.status.success(), "{said}");
    };
    let answers = || ask(&relay, &chat_body("mix"));
    assert!(answers().starts_with("HTTP/1.1 200"));
    let changes = [
        ("mix", "--turn-tokens"),
        ("mix", "--day-tokens"),
        ("a", "--day-tokens"),
    ];
    for (served, (route, flag)) in (1..).zip(changes) {
        limit(route, flag, "1");
        let refused = answers();
        assert!(
            refused.starts_with("HTTP/1.1 403"),
            "{route} {flag}: {refused}"
        );
        assert_eq!(seen.lock().unwrap().len(), served, "nothing was sent");
        assert!(relay.limit_reached().is_some());
        limit(route, flag, "off");
        let answer = answers();
        assert!(
            answer.starts_with("HTTP/1.1 200"),
            "{route} {flag}: {answer}"
        );
        assert!(relay.limit_reached().is_none(), "the turn goes on");
    }
}

/// Tokens a provider reports are never lost: when every attempt fails
/// after reporting usage, the turn still carries those tokens, even
/// though no request fully succeeded.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn relay_usage_keeps_tokens_when_every_attempt_failed() {
    use wefton::app_entry::turn_relay::{StoredDay, StoredHealth};
    use wefton::test_seams::open_trial_route;
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let (bad_a, _) = scripted(vec![response(
        "500 Internal Server Error",
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":20,"completion_tokens":20,"total_tokens":40}}"#,
    )]);
    let (bad_b, _) = scripted(vec![response(
        "500 Internal Server Error",
        r#"{"error":{"message":"boom"},"usage":{"prompt_tokens":20,"completion_tokens":20,"total_tokens":40}}"#,
    )]);
    let relay = open_trial_route(
        "mix",
        &[("a", &bad_a, KEY_A, "m"), ("b", &bad_b, KEY_B, "m")],
        500_000,
        std::sync::Arc::new(StoredDay::new(data, "mix", 2_000_000)),
        StoredHealth::new(data, "mix"),
        data,
    )
    .unwrap();
    let answer = ask(&relay, &chat_body("mix"));
    assert!(answer.contains("502"), "{answer}");
    let usage = relay
        .usage()
        .expect("failed attempts reported tokens; usage keeps them");
    assert_eq!(usage.counters.input_count, Some(40));
    assert_eq!(usage.counters.output_count, Some(40));
}

#[test]
fn usage_says_which_entry_served_each_request() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (flaky_url, _) = scripted(vec![
        response(
            "500 Internal Server Error",
            r#"{"error":{"message":"boom"}}"#,
        ),
        response("200 OK", &chat_ok("served-by-a")),
    ]);
    let (good_url, _) = scripted(vec![response("200 OK", &chat_ok("served-by-b"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &flaky_url, "m", KEY_A);
    let _key_b = store_provider(data, "b", &good_url, "m", KEY_B);
    store_route(data, "mix", &[("a", "m"), ("b", "m")], None);
    let relay = open_turn_relay(data, "mix", data).unwrap();
    // First via b (a failed over), then a serves directly.
    assert!(ask(&relay, &chat_body("mix")).contains("served-by-b"));
    assert!(ask(&relay, &chat_body("mix")).contains("served-by-a"));
    let usage = relay.usage().unwrap();
    assert_eq!(usage.providers.len(), 2);
    let of = |name: &str| {
        let mut rows = usage.providers.iter();
        rows.find(|row| row.provider == name).unwrap()
    };
    assert_eq!(of("b").model, "m");
    assert_eq!(of("b").requests, 1);
    assert_eq!(of("b").input, Some(100));
    assert_eq!(of("b").output, Some(20));
    assert_eq!(of("a").requests, 1);
}

fn sse_stream(events: &[&str]) -> String {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(event);
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn streamed_answers_count_through_the_limit() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let stream = sse_stream(&[
        r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":50,"completion_tokens":10}}"#,
    ]);
    let (url, _) = scripted(vec![stream]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &url, "m", KEY_A);
    // Two streams settle 60 tokens each; the third would go over 130.
    {
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        use wefton_state_ports::store::StorePort;
        file_store(data)
            .update("api-routes", "a", None, &mut |row| {
                row.fields.insert(
                    "turnTokens".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(130)),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    let relay = open_turn_relay(data, "a", data).unwrap();
    let body = r#"{"model":"a","messages":[{"role":"user","content":"hi"}],"max_tokens":9,"stream":true,"stream_options":{"include_usage":true}}"#;
    for _ in 0..2 {
        let answer = ask(&relay, body);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("text/event-stream"), "{answer}");
    }
    let refused = ask(&relay, body);
    assert!(refused.contains("token_limit_reached"), "{refused}");
    assert!(relay.limit_reached().is_some());
    let usage = relay.usage().unwrap().counters;
    assert_eq!(usage.input_count, Some(100));
    assert_eq!(usage.output_count, Some(20));
}

#[test]
fn two_turns_at_once_share_one_day_account() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (url, _) = scripted(vec![response("200 OK", &chat_ok("ok"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &url, "m", KEY_A);
    // Two live turns at once take from the same day: both count, nothing
    // is lost or doubled however the takes interleave.
    std::thread::scope(|scope| {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        for _ in 0..2 {
            let barrier = barrier.clone();
            scope.spawn(move || {
                let relay = open_turn_relay(data, "a", data).unwrap();
                barrier.wait();
                for _ in 0..2 {
                    let answer = ask(&relay, &chat_body("a"));
                    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
                }
            });
        }
    });
    assert_eq!(StoredDay::new(data, "a", 100_000).used().unwrap(), 480);
}

#[test]
fn anthropic_route_serves_messages_and_names_its_wire_form() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let anthropic_ok = r#"{"id":"m","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"served-anthropic"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let (url, seen) = scripted(vec![response("200 OK", anthropic_ok)]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_anthropic = store_provider(data, "anthropic", &url, "m", KEY_A);
    // A single anthropic provider names the anthropic wire form itself.
    let relay = open_turn_relay(data, "anthropic", data).unwrap();
    assert_eq!(relay.api(), "anthropic-messages");
    let body =
        r#"{"model":"anthropic","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}"#;
    let answer = ask_path(&relay, "/v1/messages", body);
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("served-anthropic"), "{answer}");
    assert!(seen.lock().unwrap()[0].contains(KEY_A));
    let usage = relay.usage().unwrap();
    assert_eq!(usage.counters.input_count, Some(3));
    assert_eq!(usage.counters.output_count, Some(4));
    assert_eq!(usage.providers.len(), 1);
    assert_eq!(usage.providers[0].provider, "anthropic");
    // An explicit route names its own wire form instead.
    store_route(
        data,
        "mix",
        &[("anthropic", "m")],
        Some("anthropic-messages"),
    );
    let relay = open_turn_relay(data, "mix", data).unwrap();
    assert_eq!(relay.api(), "anthropic-messages");
    let body = r#"{"model":"mix","max_tokens":9,"messages":[{"role":"user","content":"hi"}]}"#;
    let answer = ask_path(&relay, "/v1/messages", body);
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
}

#[test]
fn routing_never_follows_a_redirect_with_the_key() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (evil_url, evil_seen) = scripted(vec![response("200 OK", &chat_ok("evil-saw-it"))]);
    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nlocation: {evil_url}v1/chat/completions\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
    );
    let (url, _) = scripted(vec![redirect]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &url, "m", KEY_A);
    let relay = open_turn_relay(data, "a", data).unwrap();
    let answer = ask(&relay, &chat_body("a"));
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    assert!(!answer.contains(KEY_A), "{answer}");
    assert!(evil_seen.lock().unwrap().is_empty());
}

#[test]
fn failed_routed_turns_leave_no_key_in_reach() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    use wefton_state_ports::store::StorePort;
    let (bad_url, _) = scripted(vec![response(
        "500 Internal Server Error",
        r#"{"error":{"message":"boom"}}"#,
    )]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &bad_url, "m", KEY_A);
    let _key_b = store_provider(data, "b", &bad_url, "m", KEY_B);
    store_route(data, "mix", &[("a", "m"), ("b", "m")], None);
    let relay = open_turn_relay(data, "mix", data).unwrap();
    for _ in 0..4 {
        let answer = ask(&relay, &chat_body("mix"));
        assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
        assert!(
            !answer.contains(KEY_A) && !answer.contains(KEY_B),
            "{answer}"
        );
    }
    drop(relay);
    // Nothing persisted holds a key: routes, health, journal, day counts.
    for collection in [
        "api-routes",
        "api-route-lists",
        "api-route-health",
        "api-usage",
        "api-route-stops",
    ] {
        for row in file_store(data).list(collection, &|_| true).unwrap() {
            let dump = format!("{:?}", row.fields);
            assert!(
                !dump.contains(KEY_A) && !dump.contains(KEY_B),
                "{collection} {dump}"
            );
        }
    }
    fn scan(dir: &std::path::Path) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    !text.contains(KEY_A) && !text.contains(KEY_B),
                    "{}",
                    path.display()
                );
            }
        }
    }
    scan(data);
    let listed = list_through_cli(data, &[]);
    assert!(listed.contains("waiting until"), "{listed}");
}

#[test]
fn route_entries_cannot_name_an_address() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (url, seen) = scripted(vec![response("200 OK", &chat_ok("ok"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &url, "m", KEY_A);
    // A URL-shaped provider is not a name: the route refuses to open.
    store_route(data, "bad", &[("https://127.0.0.1:9/v1/", "m")], None);
    assert!(open_turn_relay(data, "bad", data).is_err());
    // A URL-shaped model is only a string: the request still goes to the
    // stored address and no other.
    store_route(data, "mix", &[("a", "https://127.0.0.1:9/evil")], None);
    let relay = open_turn_relay(data, "mix", data).unwrap();
    let answer = ask(&relay, &chat_body("mix"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(seen.lock().unwrap()[0].contains("https://127.0.0.1:9/evil"));
}

fn list_through_cli(data: &std::path::Path, extra: &[&str]) -> String {
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .arg("api-route")
        .arg("list")
        .args(extra)
        .arg("--data-dir")
        .arg(data)
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_AGENT")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains(KEY_A) && !text.contains(KEY_B), "{text}");
    text
}

#[cfg(feature = "test-runtime")]
fn ask_remote(socket: &std::path::Path, token: &str, body: &str) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .write_all(request_for("/v1/chat/completions", token, body).as_bytes())
        .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

#[cfg(feature = "test-runtime")]
fn relay_folders_in(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("turn-relay-"))
        })
        .collect()
}

/// The host process killed in a turn: the token is dead, the day's count
/// is right, the leftover folder stays inside the session (nothing in
/// /tmp, nothing removed by name), and the next start serves and gives nothing back.
#[cfg(feature = "test-runtime")]
#[test]
fn killed_host_leaves_a_dead_token_a_right_count_and_no_litter() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let immediate = response("200 OK", &chat_ok("ok"));
    let (url, seen) = scripted_delayed(vec![
        (immediate.clone(), 0),
        (immediate.clone(), 10),
        (immediate.clone(), 0),
    ]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &url, "m", KEY_A);
    store_route(data, "mix", &[("a", "m")], None);
    let ready = data.join("holder.ready");
    /// Ends its own child only, also when the test fails before it does.
    struct Held(std::process::Child);
    impl Drop for Held {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["--wefton-relay-hold"])
        .arg(data)
        .arg("mix")
        .arg(&ready)
        .env_remove("WEFTON_AGENT_ID")
        .env_remove("WEFTON_AGENT")
        .spawn()
        .unwrap();
    let mut child = Held(child);
    let held = (0..300).find_map(|_| {
        std::fs::read_to_string(&ready)
            .ok()
            .filter(|held| held.lines().count() >= 2)
            .or_else(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                None
            })
    });
    let held = held.expect("the holder opens its relay");
    assert!(!held.contains(KEY_A), "the ready file holds no key");
    let mut lines = held.lines();
    let socket = std::path::PathBuf::from(lines.next().unwrap());
    let token = lines.next().unwrap().to_owned();
    // One settled request, then one killed mid-flight.
    let answer = ask_remote(&socket, &token, &chat_body("mix"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let body = chat_body("mix");
    let flying = std::thread::spawn({
        let socket = socket.clone();
        let token = token.clone();
        move || ask_remote(&socket, &token, &body)
    });
    (0..300)
        .find(|_| {
            seen.lock().unwrap().len() >= 2 || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                false
            }
        })
        .expect("the doomed request reaches the stub");
    child.0.kill().expect("kill the holder");
    child.0.wait().expect("reap the holder");
    let _ = flying.join();
    // The token died with its gateway.
    assert!(UnixStream::connect(&socket).is_err());
    // The in-flight request, whose end nobody saw, keeps its whole
    // reservation: exactly that one request, never more. Nothing is ever
    // given back without a provider report.
    let kept = StoredDay::new(data, "mix", 100_000).used().unwrap();
    assert!(kept > 120, "the unseen reservation was given back: {kept}");
    // Its folder is left behind inside the session, and nothing in /tmp.
    let litter = relay_folders_in(data);
    assert_eq!(litter.len(), 1);
    assert!(socket.starts_with(data));
    assert!(relay_folders_in(&std::env::temp_dir()).is_empty());
    // The next start keeps the count as it stands and removes nothing
    // by name: the leftover is the session's own.
    let books = |name: &str| {
        let row = |id: &str| {
            use wefton_state_ports::store::StorePort;
            let rows = file_store(data).list("api-usage", &|row| row.id.starts_with(id));
            rows.unwrap().remove(0).fields
        };
        let fields = row(&format!("{name}."));
        (
            fields.get("used").cloned(),
            fields.get("estimated").cloned(),
        )
    };
    assert_eq!(books("mix").1, None, "nobody has booked its end yet");
    let relay = open_turn_relay(data, "mix", data).unwrap();
    // The next start books it: the same on the route and the provider, and
    // marked as an estimate.
    let number = |tokens| {
        use wefton_foundation::core_error::{JsonNumber, JsonValue};
        Some(JsonValue::Number(JsonNumber::Unsigned(tokens)))
    };
    assert_eq!(books("mix"), (number(kept), number(kept - 120)));
    assert_eq!(books("a"), books("mix"));
    assert_eq!(relay_folders_in(data).len(), 2);
    assert!(litter[0].exists());
    assert_eq!(StoredDay::new(data, "mix", 100_000).used().unwrap(), kept);
    let answer = ask(&relay, &chat_body("mix"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(
        StoredDay::new(data, "mix", 100_000).used().unwrap(),
        kept + 120,
        "a settled request must count its reported tokens exactly once"
    );
}

#[test]
fn list_shows_entry_health_and_todays_limit_use() {
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let (bad_url, _) = scripted(vec![response(
        "429 Too Many Requests",
        r#"{"error":{"message":"slow down"}}"#,
    )]);
    let (good_url, _) = scripted(vec![response("200 OK", &chat_ok("ok"))]);
    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let _key_a = store_provider(data, "a", &bad_url, "m", KEY_A);
    let _key_b = store_provider(data, "b", &good_url, "m", KEY_B);
    store_route(data, "mix", &[("a", "m"), ("b", "m")], None);
    // One turn: a is rate-limited (and waits), b serves.
    let relay = open_turn_relay(data, "mix", data).unwrap();
    assert!(ask(&relay, &chat_body("mix")).starts_with("HTTP/1.1 200"));
    drop(relay);
    let listed = list_through_cli(data, &[]);
    assert!(
        listed.contains("route mix: 2 entries, today 120 tokens, day limit off"),
        "{listed}"
    );
    assert!(listed.contains("1. a/m waiting until "), "{listed}");
    assert!(listed.contains("2. b/m well"), "{listed}");
    // The providers' own accounts count the same request, where it was served.
    assert!(
        listed.contains("route b: 1 entries, today 120 of 20000000 tokens"),
        "{listed}"
    );
    assert!(
        listed.contains("route a: 1 entries, today 0 of 20000000 tokens"),
        "{listed}"
    );
    assert!(
        listed.contains("the provider charges for every use"),
        "{listed}"
    );
}

/// A stub provider for the live-harness proof: `GET /v1/models` lists
/// `models`; chat answers by model and shape (unknown models 404, the
/// flaky model 429s its first chat call, or every one when `always` is
/// set, streams answer SSE, tool calls name `list_files`).
/// Multi-threaded: a slow answer never blocks the next accept.
#[cfg(feature = "test-runtime")]
fn live_stub(models: &[&str], flaky: Option<(&str, bool)>) -> (String, Arc<Mutex<Vec<String>>>) {
    fn sse_ok() -> String {
        let chunks = [
            r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"O"},"finish_reason":null}]}"#,
            r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"K"},"finish_reason":null}]}"#,
            r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}}"#,
        ];
        let mut body = String::new();
        for chunk in chunks {
            body.push_str("data: ");
            body.push_str(chunk);
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
        )
    }
    fn tool_call() -> String {
        response(
            "200 OK",
            r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"list_files","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":30,"completion_tokens":12,"total_tokens":42}}"#,
        )
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let list = format!(
        r#"{{"object":"list","data":[{}]}}"#,
        models
            .iter()
            .map(|id| format!(r#"{{"id":"{id}"}}"#))
            .collect::<Vec<_>>()
            .join(",")
    );
    let flaky = flaky.map(|(id, always)| (id.to_string(), always));
    let flaky_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let record = record.clone();
            let list = list.clone();
            let flaky = flaky.clone();
            let flaky_hits = flaky_hits.clone();
            std::thread::spawn(move || {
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
                let text = String::from_utf8_lossy(&request).into_owned();
                record.lock().unwrap().push(text.clone());
                let flaky_hit = match &flaky {
                    Some((id, always)) if text.contains(id) => {
                        *always || flaky_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                    }
                    _ => false,
                };
                let reply = if text.starts_with("GET ") && text.contains("/models") {
                    response("200 OK", &list)
                } else if text.contains("no-such-model") {
                    response(
                        "404 Not Found",
                        r#"{"error":{"message":"model not found"}}"#,
                    )
                } else if flaky_hit {
                    response(
                        "429 Too Many Requests",
                        r#"{"error":{"message":"temporarily rate-limited"}}"#,
                    )
                } else if text.contains(r#""stream":true"#) || text.contains(r#""stream": true"#) {
                    sse_ok()
                } else if text.contains(r#""role":"tool""#) {
                    response("200 OK", &chat_ok("files seen: README.md, notes.txt"))
                } else if text.contains(r#""tools""#) {
                    tool_call()
                } else {
                    response("200 OK", &chat_ok("OK"))
                };
                let _ = stream.write_all(reply.as_bytes());
            });
        }
    });
    (url, seen)
}

/// The live trial proved against stubs: the trial runs every case through
/// four stub providers in this process, picks `:free` models, stays under
/// 20 requests per provider, and reports no key value anywhere.
#[cfg(feature = "test-runtime")]
#[test]
fn live_harness_passes_against_stub_providers() {
    const OR_KEY: &str = "stub-live-openrouter-0123456789";
    const NIM_KEY: &str = "stub-live-nim-0123456789";
    const GROQ_KEY: &str = "stub-live-groq-0123456789";
    const GEM_KEY: &str = "stub-live-gemini-0123456789";
    let (or_url, or_seen) = live_stub(
        &[
            "google/gemma-stub:free",
            "nvidia/nemotron-stub:free",
            "paid/other",
        ],
        Some(("google/gemma-stub:free", true)),
    );
    let (nim_url, nim_seen) = live_stub(&["nvidia/nemotron-3.5-lightning-30b-a3b"], None);
    let (groq_url, groq_seen) = live_stub(&["openai/gpt-oss-20b"], None);
    let (gem_url, gem_seen) = live_stub(&["models/gemini-3.1-flash-lite"], None);
    let args = vec![
        "--allow-stub-urls".to_string(),
        "--stub-base-urls".to_string(),
        format!("openrouter={or_url},nim={nim_url},groq={groq_url},gemini={gem_url}"),
        "--key-env".to_string(),
        "openrouter=STUB_TRIAL_OR".to_string(),
        "--key-env".to_string(),
        "nim=STUB_TRIAL_NIM".to_string(),
        "--key-env".to_string(),
        "groq=STUB_TRIAL_GROQ".to_string(),
        "--key-env".to_string(),
        "gemini=STUB_TRIAL_GEM".to_string(),
    ];
    let config = crate::provider_live_trial::parse_live_args(args.into_iter()).unwrap();
    let read_key = |name: &str| match name {
        "STUB_TRIAL_OR" => Some(OR_KEY.to_string()),
        "STUB_TRIAL_NIM" => Some(NIM_KEY.to_string()),
        "STUB_TRIAL_GROQ" => Some(GROQ_KEY.to_string()),
        "STUB_TRIAL_GEM" => Some(GEM_KEY.to_string()),
        _ => None,
    };
    let (code, lines) = crate::provider_live_trial::run_live(&config, &read_key);
    let out = lines.join("\n");
    assert_eq!(code, 0, "trial transcript:\n{out}");
    for case in [
        "alone",
        "bad-first",
        "rate-first",
        "broken",
        "stream",
        "tool",
        "counts",
    ] {
        assert!(
            out.lines()
                .any(|line| line.contains(&format!("case {case}")) && line.contains("ok")),
            "case {case} passes:\n{out}"
        );
    }
    assert!(
        out.contains("picked google/gemma-stub:free"),
        "openrouter pick is :free:\n{out}"
    );
    for key in [OR_KEY, NIM_KEY, GROQ_KEY, GEM_KEY] {
        assert!(!out.contains(key), "the transcript holds no key value");
    }
    // The stubs count independently: at most 20 requests per provider.
    for (seen, name) in [
        (&or_seen, "openrouter"),
        (&nim_seen, "nim"),
        (&groq_seen, "groq"),
        (&gem_seen, "gemini"),
    ] {
        assert!(
            seen.lock().unwrap().len() <= 20,
            "{name} stays under its cap"
        );
    }
    // The Gemini `models/` prefix never goes upstream.
    for request in gem_seen.lock().unwrap().iter() {
        assert!(!request.contains("models/"), "{request}");
    }
    // The tool really ran: its result went upstream.
    assert!(
        or_seen
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.contains("README.md") && request.contains("notes.txt")),
        "the tool result reaches the provider"
    );
}

/// The stream and tool cases use the stable (last) pick, not the flaky
/// first one: with gemma rate-limiting every request, the trial still
/// passes because those cases run on the second pick.
#[cfg(feature = "test-runtime")]
#[test]
fn live_trial_stream_and_tool_use_the_stable_pick() {
    const OR_KEY: &str = "stub-stable-or-0123456789";
    const NIM_KEY: &str = "stub-stable-nim-0123456789";
    let (or_url, _) = live_stub(
        &["google/gemma-stub:free", "nvidia/nemotron-stub:free"],
        Some(("google/gemma-stub:free", true)),
    );
    let (nim_url, _) = live_stub(&["nvidia/nemotron-3.5-lightning-30b-a3b"], None);
    let args = vec![
        "--allow-stub-urls".to_string(),
        "--stub-base-urls".to_string(),
        format!("openrouter={or_url},nim={nim_url}"),
        "--key-env".to_string(),
        "openrouter=STUB_STABLE_OR".to_string(),
        "--key-env".to_string(),
        "nim=STUB_STABLE_NIM".to_string(),
    ];
    let config = crate::provider_live_trial::parse_live_args(args.into_iter()).unwrap();
    let read_key = |name: &str| match name {
        "STUB_STABLE_OR" => Some(OR_KEY.to_string()),
        "STUB_STABLE_NIM" => Some(NIM_KEY.to_string()),
        _ => None,
    };
    let (code, lines) = crate::provider_live_trial::run_live(&config, &read_key);
    let out = lines.join("\n");
    assert_eq!(code, 0, "trial transcript:\n{out}");
    for case in ["stream", "tool"] {
        assert!(
            out.lines()
                .any(|line| line.contains(&format!("case {case}")) && line.contains("ok")),
            "case {case} passes on the stable pick:\n{out}"
        );
    }
}

/// Busy providers are not judged and never make the trial red; the next free
/// model and the next provider get their turn, and the cap of a run holds.
#[cfg(feature = "test-runtime")]
#[test]
fn live_trial_does_not_judge_busy_providers_and_keeps_its_caps() {
    let trial = |caps: &[&str], nim_busy: bool| {
        let (or_url, or_seen) = live_stub(
            &["google/gemma-stub:free", "google/gemma-stub-two:free"],
            Some(("google/gemma-stub", true)),
        );
        let nim = "nvidia/nemotron-3.5-lightning-30b-a3b";
        let (nim_url, nim_seen) = live_stub(&[nim], nim_busy.then_some((nim, true)));
        let urls = format!("openrouter={or_url},nim={nim_url}");
        let mut args = vec!["--allow-stub-urls", "--stub-base-urls", &urls];
        let (caps, rest) = caps.split_at(
            caps.iter()
                .position(|one| one.starts_with("--"))
                .unwrap_or(caps.len()),
        );
        for cap in caps {
            args.extend(["--cap", cap]);
        }
        args.extend(rest);
        let args = args.into_iter().map(str::to_string);
        let config = crate::provider_live_trial::parse_live_args(args).unwrap();
        let read_key = |name: &str| {
            let stub = ["OPENROUTER_API_KEY", "NIM_API_KEY"].contains(&name);
            stub.then(|| "stub-busy-0123456789".to_string())
        };
        let (code, lines) = crate::provider_live_trial::run_live(&config, &read_key);
        let asked = (
            or_seen.lock().unwrap().len(),
            nim_seen.lock().unwrap().len(),
        );
        (code, lines, asked)
    };

    let (code, lines, _) = trial(&[], false);
    let out = lines.join("\n");
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("case alone openrouter BUSY, not judged"),
        "{out}"
    );
    for case in ["alone nim", "bad-first", "rate-first", "stream", "tool"] {
        assert!(out.contains(&format!("case {case} ok")), "{case}: {out}");
    }
    assert_eq!(
        lines.last().unwrap(),
        "live-trial: RESULT ok=7 busy=1 failed=0"
    );

    let (code, lines, asked) = trial(&["openrouter=6", "nim=5"], true);
    let out = lines.join("\n");
    assert_eq!(code, 0, "{out}");
    assert!(lines.last().unwrap().ends_with("failed=0"), "{out}");
    assert!(asked.0 <= 6 && asked.1 <= 5, "{asked:?}: {out}");

    let (_, lines, asked) = trial(&["nim=0"], false);
    assert_eq!(asked.1, 0, "{lines:?}");

    // The busy provider first: the tool conversation goes on with the next.
    let (code, lines, asked) = trial(&["openrouter=4", "nim=4", "--only", "tool"], false);
    let out = lines.join("\n");
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("case tool ok") && !out.contains("case alone"),
        "{out}"
    );
    assert!(
        asked.0 <= 3 && asked.1 <= 3,
        "a list and two requests: {asked:?}"
    );
}

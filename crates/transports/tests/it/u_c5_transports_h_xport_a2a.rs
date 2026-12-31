use crate::u_c5_transports_h_xport_a2a_common;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use u_c5_transports_h_xport_a2a_common::*;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_transports::xport_a2a::{
    A2aHttpResponse, AgentCard, HttpMethod, IpRange, default_a2a_timeout_ms, fetch_agent_card,
    ip_literal_kind, new_a2a_client, send_message,
};

fn post_status(status: u16, key: &'static str, value: Value) -> FakeFetch {
    FakeFetch::new(Box::new(move |request| {
        answer(status, request, key, value.clone())
    }))
}

fn status_only(status: u16, body: String) -> FakeFetch {
    FakeFetch::new(Box::new(move |_| {
        Ok(A2aHttpResponse {
            status,
            body: body.clone().into_bytes(),
        })
    }))
}

fn flat(error: &WeftonError) -> String {
    let details = error
        .details
        .iter()
        .map(|(k, v)| format!("{k}={}", text(v)))
        .collect::<Vec<_>>()
        .join(";");
    format!("{}|{details}", error.message)
}

fn timeout_error(secret: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("timeout".to_string()),
    );
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("timed out with {secret}"),
        details,
    }
}

fn network_error(secret: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("connect failed {secret}"),
        details: BTreeMap::new(),
    }
}

#[test]
fn t3_xport_a2a_default_timeout_30000() {
    assert!(default_a2a_timeout_ms() == 30000, "comparison failed");
}

#[test]
fn t3_xport_a2a_timeout_reaches_request() {
    for timeout in [50, 30000] {
        let mut opts = options("http://127.0.0.1:8080/", None);
        opts.timeout_ms = timeout;
        let c = new_a2a_client(opts).safe_ok();
        let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
        fetch_agent_card(&c, &fake).safe_ok();
        send_message(&c, &fake, "hi", None).safe_ok();
        assert!(fake.count() == 2, "comparison failed");
        assert!(fake.call(0).timeout_ms == timeout, "comparison failed");
        assert!(fake.call(1).timeout_ms == timeout, "comparison failed");
    }
}

#[test]
fn t3_xport_a2a_card_loopback_no_token() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
    let card = fetch_agent_card(&c, &fake);
    assert!(
        card == Ok(AgentCard {
            name: "mock".to_string(),
            url: "http://127.0.0.1:8080/".to_string()
        }),
        "comparison failed"
    );
    assert!(fake.count() == 1, "comparison failed");
    let sent = fake.call(0);
    assert!(sent.method == HttpMethod::Get, "comparison failed");
    assert!(
        sent.url == "http://127.0.0.1:8080/.well-known/agent-card.json",
        "comparison failed"
    );
    assert!(
        !sent.headers.contains_key("authorization"),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_send_message_result() {
    let c = client("http://127.0.0.1:8080/", Some("mock-token"));
    let result = json!({"kind": "task", "id": "task-1", "status": {"state": "completed"}});
    let fake = post_with("result", result);
    let got = send_message(&c, &fake, "hello", Some("task-0"));
    let expected = obj(vec![
        ("kind", s("task")),
        ("id", s("task-1")),
        ("status", obj(vec![("state", s("completed"))])),
    ]);
    assert!(got == Ok(expected), "comparison failed");
    let sent = fake.call(0);
    assert!(sent.method == HttpMethod::Post, "comparison failed");
    assert!(sent.url == "http://127.0.0.1:8080/", "comparison failed");
    assert!(
        sent.headers.get("authorization").map(String::as_str) == Some("Bearer mock-token"),
        "comparison failed"
    );
    assert!(
        sent_body(&fake, 0)["params"]["message"]["taskId"] == "task-0",
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_message_send_body() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = post_with("result", json!({"kind": "task"}));
    send_message(&c, &fake, "hi", Some("task-0")).safe_ok();
    let body: Value = sent_body(&fake, 0);
    assert!(body["jsonrpc"] == "2.0", "comparison failed");
    assert!(body["method"] == "message/send", "comparison failed");
    let message = &body["params"]["message"];
    assert!(message["role"] == "user", "comparison failed");
    assert!(
        message["parts"] == json!([{"kind": "text", "text": "hi"}]),
        "comparison failed"
    );
    assert!(message["taskId"] == "task-0", "comparison failed");
    assert!(body["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(
        message["messageId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    send_message(&c, &fake, "hi", None).safe_ok();
    let second: Value = sent_body(&fake, 1);
    assert!(
        second["params"]["message"].get("taskId").is_none(),
        "comparison failed"
    );
    assert!(
        second["params"]["message"]["parts"][0]["text"] == "hi",
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_no_token_401() {
    let c = client("http://127.0.0.1:8080/", None);
    let control = (200, "result", json!({"kind": "task"}));
    let failing = (401, control.1, control.2.clone());
    assert!(
        control.0 != failing.0 && control.1 == failing.1 && control.2 == failing.2,
        "fixture mismatch"
    );
    let fake = post_status(failing.0, failing.1, failing.2);
    let err = send_message(&c, &fake, "hello", None).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "http_status", "comparison failed");
    assert!(
        err.details.get("status") == Some(&JsonValue::Number(JsonNumber::Signed(401))),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_wrong_token_401() {
    let c = client("http://127.0.0.1:8080/", Some("wrong-token"));
    let control = (200, "result", json!({"kind": "task"}));
    let failing = (401, control.1, control.2.clone());
    assert!(
        control.0 != failing.0 && control.1 == failing.1 && control.2 == failing.2,
        "fixture mismatch"
    );
    let fake = post_status(failing.0, failing.1, failing.2);
    let err = send_message(&c, &fake, "hello", None).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "http_status", "comparison failed");
    assert!(
        err.details.get("status") == Some(&JsonValue::Number(JsonNumber::Signed(401))),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_rpc_error_code() {
    let (control_opts, control_key, control_value) = rpc_fixture(false);
    let (failing_opts, failing_key, failing_value) = rpc_fixture(true);
    assert!(
        control_opts.base_url == failing_opts.base_url
            && control_opts.token == failing_opts.token
            && control_opts.timeout_ms == failing_opts.timeout_ms
            && control_opts.allow_private_network == failing_opts.allow_private_network,
        "fixture mismatch"
    );
    assert!(
        control_key != failing_key && control_value == failing_value,
        "fixture mismatch"
    );
    let c = new_a2a_client(failing_opts).safe_ok();
    let fake = post_with(failing_key, failing_value);
    let err = send_message(&c, &fake, "hello", None).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "rpc_error", "comparison failed");
    assert!(
        err.details.get("code") == Some(&JsonValue::Number(JsonNumber::Signed(-32000))),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_empty_text_before_request() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
    let control = ("hi", None);
    let failing = ("   ", control.1);
    assert!(
        control.0 != failing.0 && control.1 == failing.1,
        "fixture mismatch"
    );
    let err = send_message(&c, &fake, failing.0, failing.1).safe_err();
    assert!(err.code == ErrorCode::InvalidInput, "comparison failed");
    assert!(fake.count() == 0, "comparison failed");
    assert!(send_message(&c, &fake, "hi", None).is_ok());
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn t3_xport_a2a_remote_no_token_forbidden() {
    let control = options("https://example.com", Some("secret-token"));
    let mut failing = control.clone();
    failing.token = None;
    assert!(
        failing.token.is_none() && control.token.is_some(),
        "fixture mismatch"
    );
    let mut normalized = failing.clone();
    normalized.token = control.token.clone();
    assert!(normalized == control, "fixture mismatch");
    let c = new_a2a_client(failing).safe_ok();
    let fake = router(card_ok("remote", "https://example.com/"));
    let card = fetch_agent_card(&c, &fake).safe_err();
    let sent = send_message(&c, &fake, "hi", None).safe_err();
    assert!(card.code == ErrorCode::Forbidden, "comparison failed");
    assert!(sent.code == ErrorCode::Forbidden, "comparison failed");
    assert!(fake.count() == 0, "comparison failed");
}

#[test]
fn t3_xport_a2a_http_remote_forbidden() {
    let fake = router(card_ok("remote", "http://example.com/"));
    let control = options("https://example.com", Some("secret-token"));
    let mut failing = control.clone();
    failing.base_url = "http://example.com".to_string();
    assert!(
        failing.base_url.strip_prefix("http://") == control.base_url.strip_prefix("https://"),
        "fixture mismatch"
    );
    let mut normalized = failing.clone();
    normalized.base_url = control.base_url.clone();
    assert!(normalized == control, "fixture mismatch");
    let err = new_a2a_client(failing).safe_err();
    assert!(err.code == ErrorCode::Forbidden, "comparison failed");
    assert!(fake.count() == 0, "comparison failed");
    assert!(
        new_a2a_client(control).map(|_| ()) == Ok(()),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_ftp_scheme_forbidden() {
    let control = options("http://127.0.0.1/", None);
    let mut failing = control.clone();
    failing.base_url = "ftp://127.0.0.1/".to_string();
    assert!(
        failing.base_url.strip_prefix("ftp://") == control.base_url.strip_prefix("http://"),
        "fixture mismatch"
    );
    let mut normalized = failing.clone();
    normalized.base_url = control.base_url.clone();
    assert!(normalized == control, "fixture mismatch");
    let err = new_a2a_client(failing).safe_err();
    assert!(err.code == ErrorCode::Forbidden, "comparison failed");
    assert!(
        new_a2a_client(control).map(|_| ()) == Ok(()),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_malformed_url_invalid() {
    let control = options("http://127.0.0.1/", None);
    let mut failing = control.clone();
    failing.base_url = "not a url".to_string();
    assert!(failing.base_url != control.base_url, "fixture mismatch");
    let mut normalized = failing.clone();
    normalized.base_url = control.base_url.clone();
    assert!(normalized == control, "fixture mismatch");
    let err = new_a2a_client(failing).safe_err();
    assert!(err.code == ErrorCode::InvalidInput, "comparison failed");
    assert!(
        new_a2a_client(options("http://127.0.0.1/", None)).map(|_| ()) == Ok(()),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_url_credentials_invalid() {
    let control = options("https://example.com/", Some("secret-token"));
    let mut failing = control.clone();
    failing.base_url = "https://user:pw@example.com/".to_string();
    assert!(
        failing.base_url.strip_prefix("https://user:pw@")
            == control.base_url.strip_prefix("https://"),
        "fixture mismatch"
    );
    let mut normalized = failing.clone();
    normalized.base_url = control.base_url.clone();
    assert!(normalized == control, "fixture mismatch");
    let err = new_a2a_client(failing).safe_err();
    assert!(err.code == ErrorCode::InvalidInput, "comparison failed");
    let all = flat(&err);
    assert!(!all.contains("pw") && !all.contains("user:pw"));
    assert!(
        new_a2a_client(control).map(|_| ()) == Ok(()),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_bearer_header_card_url() {
    let c = client("https://example.com", Some("secret-token"));
    let fake = router(card_ok("remote", "https://example.com/"));
    let card = fetch_agent_card(&c, &fake).safe_ok();
    assert!(card.name == "remote", "comparison failed");
    assert!(fake.count() == 1, "comparison failed");
    let sent = fake.call(0);
    assert!(sent.method == HttpMethod::Get, "comparison failed");
    assert!(
        sent.url == "https://example.com/.well-known/agent-card.json",
        "comparison failed"
    );
    assert!(
        sent.headers.get("authorization").map(String::as_str) == Some("Bearer secret-token"),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_redirect_status_refused() {
    let c = client("https://example.com", Some("secret-token"));
    let control = (200, card_ok("remote", "https://example.com/").to_string());
    let failing = (302, control.1.clone());
    assert!(
        control.0 != failing.0 && control.1 == failing.1,
        "fixture mismatch"
    );
    let fake = status_only(failing.0, failing.1);
    let err = fetch_agent_card(&c, &fake).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "http_status", "comparison failed");
    assert!(
        err.details.get("status") == Some(&JsonValue::Number(JsonNumber::Signed(302))),
        "comparison failed"
    );
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn t3_xport_a2a_card_missing_fields() {
    let c = client("http://127.0.0.1:9/", None);
    for (name, member) in [("no-url", "url"), ("no-name", "name")] {
        let control = card_ok(name, "http://127.0.0.1:9/");
        let mut failing = control.clone();
        let removed = match failing.as_object_mut() {
            Some(object) => object.remove(member),
            None => panic!("fixture must be an object"),
        };
        assert!(removed.is_some(), "fixture mismatch");
        let mut normalized = failing.clone();
        match normalized.as_object_mut() {
            Some(object) => {
                object.insert(member.to_string(), control[member].clone());
            }
            None => panic!("fixture must be an object"),
        }
        assert!(normalized == control, "fixture mismatch");
        let error = fetch_agent_card(&c, &router(failing)).safe_err();
        assert!(error.code == ErrorCode::InvalidInput, "comparison failed");
    }
}

#[test]
fn edge_card_missing_name_invalid() {
    let c = client("http://127.0.0.1:9/", None);
    let mut card = card_ok("no-name", "http://127.0.0.1:9/");
    match card.as_object_mut() {
        Some(object) => assert!(object.remove("name").is_some(), "fixture mismatch"),
        None => panic!("fixture must be an object"),
    }
    let error = fetch_agent_card(&c, &router(card)).safe_err();
    assert!(error.code == ErrorCode::InvalidInput, "comparison failed");
}

#[test]
fn t3_xport_a2a_timeout_reason() {
    let (control_opts, control_response) = timeout_fixture(false);
    let (failing_opts, failing_response) = timeout_fixture(true);
    assert!(
        control_opts.base_url == failing_opts.base_url
            && control_opts.token == failing_opts.token
            && control_opts.timeout_ms == failing_opts.timeout_ms
            && control_opts.allow_private_network == failing_opts.allow_private_network,
        "fixture mismatch"
    );
    assert!(
        control_response.is_ok() && failing_response.is_err(),
        "fixture mismatch"
    );
    let c = new_a2a_client(failing_opts).safe_ok();
    let fake = FakeFetch::new(Box::new(move |_| failing_response.clone()));
    let err = fetch_agent_card(&c, &fake).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "timeout", "comparison failed");
}

#[test]
fn t3_xport_a2a_loopback_ipv6_no_token() {
    let c = client("http://[::1]:9/", None);
    let fake = router(card_ok("v6", "http://[::1]:9/"));
    let card = fetch_agent_card(&c, &fake);
    assert!(
        card == Ok(AgentCard {
            name: "v6".to_string(),
            url: "http://[::1]:9/".to_string()
        }),
        "comparison failed"
    );
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn t3_xport_a2a_body_over_1mib() {
    let c = client("http://127.0.0.1:8080/", None);
    let pad = "x".repeat(2_097_152);
    let fake = post_with("result", json!({"kind": "task", "pad": pad}));
    let got = send_message(&c, &fake, "hi", None).safe_ok();
    let JsonValue::Object(map) = got else {
        panic!("result is an object");
    };
    assert!(
        map.get("pad").map(|v| text(v).len()) == Some(2_097_152),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_body_under_1mib() {
    let c = client("http://127.0.0.1:8080/", None);
    let pad = "x".repeat(1_048_376);
    let fake = post_with("result", json!({"kind": "task", "pad": pad}));
    let got = send_message(&c, &fake, "hi", None).safe_ok();
    let JsonValue::Object(map) = got else {
        panic!("result is an object");
    };
    assert!(map.get("kind") == Some(&s("task")), "comparison failed");
}

#[test]
fn t3_xport_a2a_nonpublic_literals_forbidden() {
    let urls = [
        "https://10.0.0.5/",
        "https://172.16.0.1/",
        "https://172.31.255.255/",
        "https://192.168.1.10/",
        "https://169.254.169.254/",
        "https://0.0.0.0/",
        "https://127.0.0.2/",
        "https://[fd00::1]/",
        "https://[fe80::1]/",
        "https://[::]/",
        "https://[::ffff:169.254.169.254]/",
        "https://[::ffff:127.0.0.1]/",
        "https://[64:ff9b::a9fe:a9fe]/",
    ];
    for url in urls {
        let control = options("https://93.184.216.34/", Some("secret-token"));
        let mut failing = control.clone();
        failing.base_url = url.to_string();
        assert!(failing.base_url != control.base_url, "fixture mismatch");
        let mut normalized = failing.clone();
        normalized.base_url = control.base_url.clone();
        assert!(normalized == control, "fixture mismatch");
        let err = new_a2a_client(failing).safe_err();
        assert!(err.code == ErrorCode::Forbidden, "comparison failed");
        assert!(reason(&err) == "non_public_address", "comparison failed");
    }
    assert!(
        new_a2a_client(options("https://93.184.216.34/", Some("secret-token"))).map(|_| ())
            == Ok(()),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_public_literals_accepted() {
    let urls = [
        "https://93.184.216.34/",
        "https://172.32.0.1/",
        "https://[2606:4700::1111]/",
        "https://100.63.0.1/",
    ];
    for url in urls {
        let c = new_a2a_client(options(url, Some("secret-token"))).safe_ok();
        let fake = router(card_ok("pub", url));
        assert!(
            fetch_agent_card(&c, &fake).map(|card| card.name) == Ok("pub".to_string()),
            "comparison failed"
        );
        assert!(
            fake.call(0).url == format!("{url}.well-known/agent-card.json"),
            "comparison failed"
        );
    }
}

#[test]
fn t3_xport_a2a_allow_private_network() {
    let mut opts = options("https://10.0.0.5/", Some("secret-token"));
    opts.allow_private_network = true;
    let c = new_a2a_client(opts).safe_ok();
    let fake = router(card_ok("lan", "https://10.0.0.5/"));
    let card = fetch_agent_card(&c, &fake).safe_ok();
    assert!(card.name == "lan", "comparison failed");
    assert!(
        fake.call(0).url == "https://10.0.0.5/.well-known/agent-card.json",
        "comparison failed"
    );
    let mut bare = options("https://10.0.0.5/", None);
    bare.allow_private_network = true;
    let tokenless = new_a2a_client(bare).safe_ok();
    let err = fetch_agent_card(&tokenless, &fake).safe_err();
    assert!(err.code == ErrorCode::Forbidden, "comparison failed");
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn t3_xport_a2a_card_url_path_and_query() {
    let c = client("https://example.com/a2a?tenant=1", Some("secret-token"));
    let fake = router(card_ok("q", "https://example.com/a2a"));
    fetch_agent_card(&c, &fake).safe_ok();
    assert!(
        fake.call(0).url == "https://example.com/a2a/.well-known/agent-card.json?tenant=1",
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_id_mismatch() {
    let (control_opts, control) = id_fixture(false);
    let (failing_opts, failing) = id_fixture(true);
    assert!(
        control_opts.base_url == failing_opts.base_url
            && control_opts.token == failing_opts.token
            && control_opts.timeout_ms == failing_opts.timeout_ms
            && control_opts.allow_private_network == failing_opts.allow_private_network,
        "fixture mismatch"
    );
    assert!(control["id"] != failing["id"], "fixture mismatch");
    let mut normalized = failing.clone();
    normalized["id"] = control["id"].clone();
    assert!(normalized == control, "fixture mismatch");
    let c = new_a2a_client(failing_opts).safe_ok();
    let wrong = id_fetch(failing);
    let err = send_message(&c, &wrong, "hi", None).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "id_mismatch", "comparison failed");
    let right = id_fetch(control);
    assert!(
        send_message(&c, &right, "hi", None) == Ok(obj(vec![("kind", s("task"))])),
        "comparison failed"
    );
}

#[test]
fn t3_xport_a2a_error_status_no_token() {
    let token = "\x73ecret-token-do-not-leak";
    let c = client("https://example.com/", Some(token));
    let control = (
        200,
        "result",
        json!({"kind": "task", "note": token.repeat(100)}),
    );
    let failing = (500, control.1, control.2.clone());
    assert!(
        control.0 != failing.0 && control.1 == failing.1 && control.2 == failing.2,
        "fixture mismatch"
    );
    let fake = post_status(failing.0, failing.1, failing.2);
    let err = send_message(&c, &fake, "hi", None).safe_err();
    assert!(err.code == ErrorCode::IoError, "comparison failed");
    assert!(reason(&err) == "http_status", "comparison failed");
    assert!(
        err.details.get("status") == Some(&JsonValue::Number(JsonNumber::Signed(500))),
        "comparison failed"
    );
    assert!(!flat(&err).contains(token));
}

#[test]
fn t3_xport_a2a_secret_in_no_error() {
    let token = "tok-xyz-0001";
    let c = client("https://example.com/", Some(token));
    let leak = token.to_string();
    let leak_network = token.to_string();
    let fakes = [
        status_only(500, token.repeat(10)),
        post_with("error", json!({"code": -32000, "message": token})),
        status_only(
            200,
            json!({"jsonrpc": "2.0", "id": token, "result": {}}).to_string(),
        ),
        FakeFetch::new(Box::new(move |_| Err(timeout_error(&leak)))),
        FakeFetch::new(Box::new(move |_| Err(network_error(&leak_network)))),
    ];
    for (fake, expected_reason) in fakes.iter().zip([
        "http_status",
        "rpc_error",
        "id_mismatch",
        "timeout",
        "network",
    ]) {
        let err = send_message(&c, fake, "hi", None).safe_err();
        assert!(reason(&err) == expected_reason, "comparison failed");
        let all = flat(&err);
        assert!(!all.contains(token), "token in error");
    }
    let card_err = fetch_agent_card(&c, &fakes[4]).safe_err();
    assert!(reason(&card_err) == "network", "comparison failed");
    assert!(!flat(&card_err).contains(token));
}

#[test]
fn t3_xport_a2a_ip_kind_ipv4() {
    let cases = [
        ("10.0.0.5", IpRange::Private),
        ("172.16.0.1", IpRange::Private),
        ("172.31.255.255", IpRange::Private),
        ("192.168.1.10", IpRange::Private),
        ("169.254.169.254", IpRange::LinkLocal),
        ("0.0.0.0", IpRange::Unspecified),
        ("127.0.0.1", IpRange::Loopback),
        ("127.0.0.2", IpRange::Loopback),
        ("93.184.216.34", IpRange::Public),
        ("172.32.0.1", IpRange::Public),
        ("100.63.0.1", IpRange::Public),
    ];
    for (host, kind) in cases {
        assert!(ip_literal_kind(host) == Some(kind), "comparison failed");
    }
}

#[test]
fn t3_xport_a2a_ip_kind_ipv6() {
    let cases = [
        ("[fd00::1]", IpRange::Private),
        ("[fe80::1]", IpRange::LinkLocal),
        ("[::ffff:169.254.169.254]", IpRange::LinkLocal),
        ("[64:ff9b::a9fe:a9fe]", IpRange::LinkLocal),
        ("[::]", IpRange::Unspecified),
        ("[::1]", IpRange::Loopback),
        ("[::ffff:127.0.0.1]", IpRange::Loopback),
        ("[2606:4700::1111]", IpRange::Public),
    ];
    for (host, kind) in cases {
        assert!(ip_literal_kind(host) == Some(kind), "comparison failed");
    }
}

#[test]
fn t3_xport_a2a_ip_kind_dns_is_none() {
    assert!(
        ip_literal_kind("example.com").is_none(),
        "comparison failed"
    );
    assert!(ip_literal_kind("localhost").is_none(), "comparison failed");
}

#[test]
fn e_numeric_token_in_rpc_code_is_not_exposed() {
    let token = "123456789";
    let c = client("https://example.com/", Some(token));
    let fake = post_with("error", json!({"code": 123456789, "message": "error"}));
    let err = send_message(&c, &fake, "hi", None).safe_err();
    assert!(reason(&err) == "rpc_error", "comparison failed");
    let serialized =
        serde_json::json!({"message": &err.message, "details": flat(&err)}).to_string();
    assert!(!serialized.contains(token), "token in error");
}

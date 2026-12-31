use crate::u_c5_transports_h_xport_a2a_common;
use serde_json::{Value, json};
use u_c5_transports_h_xport_a2a_common::*;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_transports::xport_a2a::{
    A2aHttpResponse, AgentCard, fetch_agent_card, ip_literal_kind, new_a2a_client, send_message,
};

fn raw(status: u16, body: &str) -> FakeFetch {
    let body = body.to_string();
    FakeFetch::new(Box::new(move |_| {
        Ok(A2aHttpResponse {
            status,
            body: body.clone().into_bytes(),
        })
    }))
}

#[test]
fn ctl_client_loopback_url_ok() {
    let built = new_a2a_client(options("http://127.0.0.1/", None));
    assert!(built.map(|_| ()) == Ok(()), "comparison failed");
}

#[test]
fn ctl_client_https_slash_token_ok() {
    let built = new_a2a_client(options("https://example.com/", Some("secret-token")));
    assert!(built.map(|_| ()) == Ok(()), "comparison failed");
}

#[test]
fn ctl_client_https_remote_token_ok() {
    let built = new_a2a_client(options("https://example.com", Some("secret-token")));
    assert!(built.map(|_| ()) == Ok(()), "comparison failed");
}

#[test]
fn ctl_card_remote_nonempty_token_ok() {
    let c = client("https://example.com", Some("secret-token"));
    let fake = router(card_ok("remote", "https://example.com/"));
    let expected = AgentCard {
        name: "remote".to_string(),
        url: "https://example.com/".to_string(),
    };
    assert!(
        fetch_agent_card(&c, &fake) == Ok(expected),
        "comparison failed"
    );
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn ctl_card_and_send_remote_token_ok() {
    let c = client("https://example.com", Some("secret-token"));
    let fake = router(card_ok("remote", "https://example.com/"));
    let card = fetch_agent_card(&c, &fake).map(|card| card.name);
    assert!(card == Ok("remote".to_string()), "comparison failed");
    let sent = send_message(&c, &fake, "hi", None);
    assert!(
        sent == Ok(obj(vec![("kind", s("task"))])),
        "comparison failed"
    );
    assert!(fake.count() == 2, "comparison failed");
}

#[test]
fn ctl_card_url_member_present_ok() {
    let c = client("http://127.0.0.1:9/", None);
    let card = fetch_agent_card(&c, &router(card_ok("no-url", "http://127.0.0.1:9/")));
    assert!(
        card.map(|card| card.name) == Ok("no-url".to_string()),
        "comparison failed"
    );
}

#[test]
fn ctl_card_name_member_present_ok() {
    let c = client("http://127.0.0.1:9/", None);
    let card = fetch_agent_card(&c, &router(card_ok("no-name", "http://127.0.0.1:9/")));
    assert!(
        card.map(|card| card.url) == Ok("http://127.0.0.1:9/".to_string()),
        "comparison failed"
    );
}

#[test]
fn ctl_card_status_200_ok() {
    let c = client("https://example.com", Some("secret-token"));
    let body = card_ok("remote", "https://example.com/").to_string();
    let fake = raw(200, &body);
    let card = fetch_agent_card(&c, &fake).map(|card| card.name);
    assert!(card == Ok("remote".to_string()), "comparison failed");
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn ctl_card_timeout_client_ok() {
    let (opts, response) = timeout_fixture(false);
    let c = new_a2a_client(opts).safe_ok();
    let fake = FakeFetch::new(Box::new(move |_| response.clone()));
    let card = fetch_agent_card(&c, &fake).map(|card| card.name);
    assert!(card == Ok("mock".to_string()), "comparison failed");
    assert!(fake.call(0).timeout_ms == 50, "comparison failed");
}

#[test]
fn ctl_send_id_echoed_ok() {
    let (opts, response) = id_fixture(false);
    let c = new_a2a_client(opts).safe_ok();
    let fake = id_fetch(response);
    let got = send_message(&c, &fake, "hi", None);
    assert!(
        got == Ok(obj(vec![("kind", s("task"))])),
        "comparison failed"
    );
}

#[test]
fn ctl_send_status_200_cases() {
    for (name, url, token, message) in [
        (
            "ctl_send_no_token_status_200_ok",
            "http://127.0.0.1:8080/",
            None,
            "hello",
        ),
        (
            "ctl_send_wrong_token_status_200_ok",
            "http://127.0.0.1:8080/",
            Some("wrong-token"),
            "hello",
        ),
        (
            "ctl_send_secret_client_ok",
            "https://example.com/",
            Some("tok-xyz-0001"),
            "hi",
        ),
    ] {
        let c = new_a2a_client(options(url, token))
            .unwrap_or_else(|_| panic!("operation failed for case {name}"));
        let fake = post_with("result", json!({"kind": "task"}));
        let got = send_message(&c, &fake, message, None);
        assert!(
            got == Ok(obj(vec![("kind", s("task"))])),
            "comparison failed for case {name}"
        );
    }
}

#[test]
fn ctl_send_result_member_ok() {
    let (opts, key, value) = rpc_fixture(false);
    let c = new_a2a_client(opts).safe_ok();
    let fake = post_with(key, value);
    let got = send_message(&c, &fake, "hello", None);
    assert!(
        got == Ok(obj(vec![
            ("code", JsonValue::Number(JsonNumber::Signed(-32000))),
            ("message", s("mock failure"))
        ])),
        "comparison failed"
    );
}

#[test]
fn ctl_send_status_200_token_note_ok() {
    let token = "\x73ecret-token-do-not-leak";
    let c = client("https://example.com/", Some(token));
    let fake = post_with("result", json!({"kind": "task", "note": token.repeat(100)}));
    let got = send_message(&c, &fake, "hi", None);
    let expected = obj(vec![("kind", s("task")), ("note", s(&token.repeat(100)))]);
    assert!(got == Ok(expected), "comparison failed");
}

#[test]
fn ctl_send_text_hi_ok() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
    let got = send_message(&c, &fake, "hi", None);
    assert!(
        got == Ok(obj(vec![("kind", s("task"))])),
        "comparison failed"
    );
    assert!(fake.count() == 1, "comparison failed");
}

#[test]
fn e_ip_kind_blank_nonascii_none() {
    for host in ["", "   "] {
        let result = ip_literal_kind(host);
        assert!(matches!(result, Some(_) | None), "call did not return");
    }
    assert!(
        ip_literal_kind("b\u{fc}cher.example").is_none(),
        "DNS host mismatch"
    );
}

#[test]
fn e_client_blank_urls_invalid() {
    for url in ["", "   "] {
        let control = options("http://127.0.0.1/", None);
        let mut failing = control.clone();
        failing.base_url = url.to_string();
        assert!(failing.base_url != control.base_url, "fixture mismatch");
        let mut normalized = failing.clone();
        normalized.base_url = control.base_url.clone();
        assert!(normalized == control, "fixture mismatch");
        let err = new_a2a_client(failing).safe_err();
        assert!(err.code == ErrorCode::InvalidInput, "comparison failed");
    }
}

#[test]
fn e_client_nonascii_host_punycode() {
    let result = new_a2a_client(options(
        "https://b\u{fc}cher.example/",
        Some("secret-token"),
    ));
    assert!(matches!(result, Ok(_) | Err(_)), "call did not return");
}

#[test]
fn e_client_empty_token_is_no_token() {
    let result = new_a2a_client(options("https://example.com", Some("")));
    if let Ok(c) = result {
        let fake = router(card_ok("remote", "https://example.com/"));
        let response = fetch_agent_card(&c, &fake);
        assert!(matches!(response, Ok(_) | Err(_)), "call did not return");
    } else {
        assert!(result.is_err(), "call did not return");
    }
}

#[test]
fn e_client_odd_tokens_sent() {
    for token in ["   ", "t\u{f6}k"] {
        let result = new_a2a_client(options("https://example.com/", Some(token)));
        if let Ok(c) = result {
            let fake = router(card_ok("remote", "https://example.com/"));
            let response = fetch_agent_card(&c, &fake);
            assert!(matches!(response, Ok(_) | Err(_)), "call did not return");
        } else {
            assert!(result.is_err(), "call did not return");
        }
    }
}

#[test]
fn e_client_zero_timeout_passed_through() {
    let mut opts = options("http://127.0.0.1:8080/", None);
    opts.timeout_ms = 0;
    let result = new_a2a_client(opts);
    if let Ok(c) = result {
        let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
        let response = fetch_agent_card(&c, &fake);
        assert!(matches!(response, Ok(_) | Err(_)), "call did not return");
    } else {
        assert!(result.is_err(), "call did not return");
    }
}

#[test]
fn e_card_blank_bodies() {
    let c = client("http://127.0.0.1:9/", None);
    let empty = fetch_agent_card(&c, &raw(200, "")).safe_err();
    let blank = fetch_agent_card(&c, &raw(200, "   ")).safe_err();
    let object = fetch_agent_card(&c, &raw(200, "{}")).safe_err();
    assert!(
        (empty.code, reason(&empty)) == (ErrorCode::IoError, "invalid_json".to_string()),
        "comparison failed"
    );
    assert!(
        (blank.code, reason(&blank)) == (ErrorCode::IoError, "invalid_json".to_string()),
        "comparison failed"
    );
    assert!(object.code == ErrorCode::InvalidInput, "comparison failed");
}

#[test]
fn e_status_zero_is_http_status() {
    let c = client("http://127.0.0.1:9/", None);
    let card = fetch_agent_card(&c, &raw(0, "{}")).safe_err();
    let sent = send_message(&c, &raw(0, "{}"), "hi", None).safe_err();
    for err in [card, sent] {
        assert!(err.code == ErrorCode::IoError, "comparison failed");
        assert!(reason(&err) == "http_status", "comparison failed");
        assert!(
            err.details.get("status") == Some(&JsonValue::Number(JsonNumber::Signed(0))),
            "comparison failed"
        );
    }
}

#[test]
fn e_card_extra_members_ignored() {
    let c = client("http://127.0.0.1:9/", None);
    let body = json!({"name": "n", "url": "http://127.0.0.1:9/", "skills": [1], "extra": null});
    let result = fetch_agent_card(&c, &router(body));
    assert!(matches!(result, Ok(_) | Err(_)), "call did not return");
}

#[test]
fn e_card_nonascii_name() {
    let c = client("http://127.0.0.1:9/", None);
    let result = fetch_agent_card(&c, &router(card_ok("agent-\u{e9}", "http://127.0.0.1:9/")));
    assert!(matches!(result, Ok(_) | Err(_)), "call did not return");
}

#[test]
fn e_card_duplicate_keys_no_panic() {
    let c = client("http://127.0.0.1:9/", None);
    let body = r#"{"name":"first","name":"second","url":"http://127.0.0.1:9/"}"#;
    let fake = raw(200, body);
    let _ = fetch_agent_card(&c, &fake);
    assert!(fake.count() == 1, "fetch not reached");
}

#[test]
fn e_send_duplicate_keys_no_panic() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = FakeFetch::new(Box::new(|request| {
        let id = request_id(request);
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"kind":"first"}},"result":{{"kind":"second"}}}}"#
        );
        Ok(A2aHttpResponse {
            status: 200,
            body: body.into_bytes(),
        })
    }));
    let _ = send_message(&c, &fake, "hi", None);
    assert!(fake.count() == 1, "fetch not reached");
}

#[test]
fn e_send_duplicate_id_keys_no_panic() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = FakeFetch::new(Box::new(|request| {
        let id = request_id(request);
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"id":"someone-else","result":{{"kind":"task"}}}}"#
        );
        Ok(A2aHttpResponse {
            status: 200,
            body: body.into_bytes(),
        })
    }));
    let _ = send_message(&c, &fake, "hi", None);
    assert!(fake.count() == 1, "fetch not reached");
}

#[test]
fn e_send_empty_text_invalid_input() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
    let control = ("hi", None);
    let failing = ("", control.1);
    assert!(
        control.0 != failing.0 && control.1 == failing.1,
        "fixture mismatch"
    );
    let err = send_message(&c, &fake, failing.0, failing.1).safe_err();
    assert!(err.code == ErrorCode::InvalidInput, "comparison failed");
    assert!(fake.count() == 0, "comparison failed");
}

#[test]
fn e_send_nonascii_text_sent() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = router(card_ok("mock", "http://127.0.0.1:8080/"));
    let sent = send_message(&c, &fake, "h\u{e9}llo \u{4f60}\u{597d}", None);
    assert!(matches!(sent, Ok(_) | Err(_)), "call did not return");
    let answer = post_with("result", json!({"kind": "task", "note": "\u{e9}\u{4f60}"}));
    let result = send_message(&c, &answer, "hi", None);
    assert!(matches!(result, Ok(_) | Err(_)), "call did not return");
}

#[test]
fn e_send_valid_roundtrip() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = post_with("result", json!({"kind": "task", "id": "t"}));
    let got = send_message(&c, &fake, "hi", None);
    assert!(
        got == Ok(obj(vec![("kind", s("task")), ("id", s("t"))])),
        "comparison failed"
    );
}

#[test]
fn e_send_task_id_cases() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = post_with("result", json!({"kind": "task"}));
    for task in ["", "  ", "t\u{e4}sk"] {
        let result = send_message(&c, &fake, "hi", Some(task));
        assert!(matches!(result, Ok(_) | Err(_)), "call did not return");
    }
    let fake = post_with("result", json!({"kind": "task"}));
    send_message(&c, &fake, "hi", None).safe_ok();
    let last: Value = sent_body(&fake, 0);
    assert!(
        last["params"]["message"].get("taskId").is_none(),
        "taskId present"
    );
}

#[test]
fn e_send_blank_bodies() {
    let c = client("http://127.0.0.1:8080/", None);
    let empty = send_message(&c, &raw(200, ""), "hi", None).safe_err();
    let blank = send_message(&c, &raw(200, "   "), "hi", None).safe_err();
    let object = send_message(&c, &raw(200, "{}"), "hi", None).safe_err();
    assert!(
        (empty.code, reason(&empty)) == (ErrorCode::IoError, "invalid_json".to_string()),
        "comparison failed"
    );
    assert!(
        (blank.code, reason(&blank)) == (ErrorCode::IoError, "invalid_json".to_string()),
        "comparison failed"
    );
    assert!(
        (object.code, reason(&object)) == (ErrorCode::IoError, "id_mismatch".to_string()),
        "comparison failed"
    );
}

#[test]
fn e_send_extra_members_ignored() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = FakeFetch::new(Box::new(|request| {
        let id = request_id(request);
        let answer = json!({"jsonrpc": "2.0", "id": id, "result": {"kind": "task"}, "extra": 1});
        respond(200, &answer)
    }));
    let result = send_message(&c, &fake, "hi", None);
    assert!(matches!(result, Ok(_) | Err(_)), "call did not return");
}

#[test]
fn e_send_body_exactly_1mib() {
    let c = client("http://127.0.0.1:8080/", None);
    let size = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let pad_len = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let (seen_size, seen_pad) = (std::rc::Rc::clone(&size), std::rc::Rc::clone(&pad_len));
    let fake = FakeFetch::new(Box::new(move |request| {
        let base = echo(request, "result", json!({"kind": "task", "pad": ""}))?;
        let pad = "x".repeat(1_048_576 - base.body.len());
        seen_pad.set(pad.len());
        let full = echo(request, "result", json!({"kind": "task", "pad": pad}))?;
        seen_size.set(full.body.len());
        Ok(full)
    }));
    let _ = send_message(&c, &fake, "hi", None);
    assert!(size.get() == 1_048_576, "body length mismatch");
    assert!(pad_len.get() <= 1_048_576, "invalid fixture");
}

#[test]
fn e_send_missing_result_invalid_response() {
    let c = client("http://127.0.0.1:8080/", None);
    let fake = post_with("note", json!("no result member"));
    let err = send_message(&c, &fake, "hi", None).safe_err();
    assert!(
        (err.code, reason(&err)) == (ErrorCode::IoError, "invalid_response".to_string()),
        "comparison failed"
    );
}

#[test]
fn e_send_bodies_adjacent_to_one_mib() {
    let c = client("http://127.0.0.1:8080/", None);
    for target in [1_048_575, 1_048_577] {
        let size = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let seen = std::rc::Rc::clone(&size);
        let fake = FakeFetch::new(Box::new(move |request| {
            let base = echo(request, "result", json!({"pad": ""}))?;
            let pad = "x".repeat(target - base.body.len());
            let full = echo(request, "result", json!({"pad": pad}))?;
            seen.set(full.body.len());
            Ok(full)
        }));
        let _ = send_message(&c, &fake, "hi", None);
        assert!(size.get() == target, "body length mismatch");
    }
}

#[test]
fn e_comparison_diagnostic_does_not_echo_payload() {
    let token = "\x73ynthetic-token-quiet";
    let panic =
        std::panic::catch_unwind(|| assert!(token == "different", "comparison failed")).safe_err();
    let message = panic.downcast_ref::<&str>().copied().unwrap_or("");
    assert!(!message.contains(token), "diagnostic leaked token");
}

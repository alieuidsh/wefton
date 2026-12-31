//! ACCEPTANCE:
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};
use wefton_gateway::{config::Config, start};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gateway_translates_model_reloads_and_shuts_down() {
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    upstream.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        for expected in ["upstream-first", "upstream-second"] {
            let deadline = Instant::now() + Duration::from_secs(60);
            let mut stream = loop {
                match upstream.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "upstream accept timed out");
                        std::thread::yield_now();
                    }
                    Err(error) => panic!("upstream accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut bytes = Vec::new();
            let mut chunk = [0_u8; 4096];
            let (body_start, content_length) = loop {
                let count = stream.read(&mut chunk).unwrap();
                assert_ne!(count, 0, "upstream request ended before headers");
                bytes.extend_from_slice(&chunk[..count]);
                if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                    let headers = std::str::from_utf8(&bytes[..index]).unwrap();
                    assert!(headers.starts_with("POST /v1/chat/completions "));
                    let length = headers
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .unwrap()
                        .1
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                    break (index + 4, length);
                }
            };
            while bytes.len() - body_start < content_length {
                let count = stream.read(&mut chunk).unwrap();
                assert_ne!(count, 0, "upstream request ended before body");
                bytes.extend_from_slice(&chunk[..count]);
            }
            let body: serde_json::Value =
                serde_json::from_slice(&bytes[body_start..body_start + content_length]).unwrap();
            assert_eq!(
                body["model"], expected,
                "virtual model must map to the configured upstream model"
            );
            assert_eq!(body["messages"][0]["content"], "hello");
            let response = serde_json::json!({"id":"fixture", "object":"chat.completion", "model":expected, "choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}]}).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8; note=untrusted-marker\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
        }
    });
    let first: Config = toml::from_str(&format!("[server]\nhost='127.0.0.1'\nport=0\napi_keys=['relay-first']\n[[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{upstream_addr}/v1/'\napi_key='fixture'\nmodels=['upstream-first']\n[virtual_models]\nroute=[{{provider='upstream',model='upstream-first'}}]\n")).unwrap();
    let gateway = start(first, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let addr = gateway.local_addr();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let models = format!("http://{addr}/v1/models");
    assert_eq!(
        client.get(&models).send().await.unwrap().status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    let listed: serde_json::Value = client
        .get(&models)
        .bearer_auth("relay-first")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["data"][0]["id"], "route");
    let response = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("relay-first")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/json"
    );
    let response: serde_json::Value = response.json().await.unwrap();
    assert_eq!(response["model"], "upstream-first");
    let second: Config = toml::from_str(&format!("[server]\nhost='127.0.0.1'\nport=0\napi_keys=['relay-second']\n[[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{upstream_addr}/v1/'\napi_key='fixture'\nmodels=['upstream-second']\n[virtual_models]\nroute=[{{provider='upstream',model='upstream-second'}}]\n")).unwrap();
    gateway.reload(second).unwrap();
    assert_eq!(
        client
            .get(&models)
            .bearer_auth("relay-first")
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    let response: serde_json::Value = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .bearer_auth("relay-second")
        .json(&serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["model"], "upstream-second");
    gateway.shutdown().await;
    let rebound = TcpListener::bind(addr).unwrap();
    drop(rebound);
    server.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_stream_delivers_tool_progress_to_the_client() {
    let names = [
        "response.code_interpreter_call.in_progress",
        "response.code_interpreter_call.interpreting",
        "response.code_interpreter_call.completed",
        "response.file_search_call.in_progress",
        "response.file_search_call.searching",
        "response.file_search_call.completed",
        "response.mcp_call.in_progress",
        "response.mcp_call.completed",
        "response.mcp_call.failed",
    ];
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = upstream.local_addr().unwrap();
    upstream.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match upstream.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "upstream accept timed out");
                    std::thread::yield_now();
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut request = [0u8; 4096];
        let count = stream.read(&mut request).unwrap();
        assert!(String::from_utf8_lossy(&request[..count]).starts_with("POST /v1/responses "));
        let mut body = String::new();
        for (i, name) in names.iter().enumerate() {
            body.push_str(&format!(
                "data: {{\"type\":\"{name}\",\"sequence_number\":{i}}}\n\n"
            ));
        }
        body.push_str("data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"error\":null}}\n\n");
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; note=untrusted-marker\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
    });
    let config: Config = toml::from_str(&format!("[server]\nhost='127.0.0.1'\nport=0\napi_keys=['fixture-client']\n[[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{addr}/v1/'\napi_key='fixture-provider'\nmodels=['upstream-model']\n[virtual_models]\nroute=[{{provider='upstream',model='upstream-model'}}]\n")).unwrap();
    let gateway = start(config, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let response = client
        .post(format!("http://{}/v1/responses", gateway.local_addr()))
        .bearer_auth("fixture-client")
        .json(&serde_json::json!({"model":"route", "input":"hello", "stream":true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let content_type = response
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let body = response.text().await.unwrap();
    gateway.shutdown().await;
    server.join().unwrap();
    assert_eq!(content_type, "text/event-stream");
    for name in names {
        assert!(body.contains(name), "missing {name}: {body}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn translated_streams_identify_the_named_missing_model() {
    for (api, endpoint, payload) in [
        (
            "anthropic",
            "chat/completions",
            serde_json::json!({"model":"route","messages":[{"role":"user","content":"hello"}],"stream":true}),
        ),
        (
            "openai",
            "messages",
            serde_json::json!({"model":"route","max_tokens":16,"messages":[{"role":"user","content":"hello"}],"stream":true}),
        ),
    ] {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = upstream.local_addr().unwrap();
        upstream.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match upstream.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "upstream accept timed out");
                        std::thread::yield_now();
                    }
                    Err(error) => panic!("accept: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut request = [0u8; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            let body = "data: {\"type\":\"error\",\"error\":{\"message\":\"upstream-model not found\"}}\n\n";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let config: Config = toml::from_str(&format!("[server]\nhost='127.0.0.1'\nport=0\napi_keys=['fixture-client']\n[[providers]]\nname='upstream'\nenabled=true\nbase_url='http://{addr}/v1/'\napi_key='fixture-provider'\napi='{api}'\nmodels=['upstream-model']\n[virtual_models]\nroute=[{{provider='upstream',model='upstream-model'}}]\n")).unwrap();
        let gateway = start(config, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let body = client
            .post(format!("http://{}/v1/{endpoint}", gateway.local_addr()))
            .bearer_auth("fixture-client")
            .json(&payload)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        gateway.shutdown().await;
        server.join().unwrap();
        assert!(
            body.contains("the provider has no such model"),
            "{api}: {body}"
        );
    }
}

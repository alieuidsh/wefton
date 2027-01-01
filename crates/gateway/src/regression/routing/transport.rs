use super::*;

/// A provider closes the connection it kept, just as the next request comes:
/// that request must not be lost with it, nor be sent twice.
#[tokio::test]
async fn a_kept_connection_that_the_provider_closes_loses_no_request() {
    let (provider, asked) = abrupt(&[1]);
    let server = Server::new(config(&[&provider])).await;
    for turn in 1..=3 {
        let response = server.post("chat/completions", false).send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "request {turn}: {text}");
        assert_eq!(*asked.lock().unwrap(), turn, "each request once");
    }
}

/// A provider that ends the connection without an answer: the next entry serves,
/// and alone it is named with the cause, not with an address.
#[tokio::test]
async fn a_provider_that_gives_no_answer_hands_over_and_names_the_cause() {
    let (silent, _) = abrupt(&[0]);
    let good = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let server = Server::new(config(&[&silent, &good])).await;
    let body = drain(server.post("chat/completions", false)).await;
    assert!(body.contains("served"), "{body}");

    let server = Server::new(config(&[&silent])).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let text = response.text().await.unwrap();
    assert!(
        text.contains("upstream request failed before a complete response"),
        "the stable diagnostic: {text}"
    );
    assert!(
        !text.contains("connection closed before message completed"),
        "raw error chain leaked: {text}"
    );
    assert!(!text.contains("http://"), "no address: {text}");
}

#[tokio::test]
async fn tls_negotiation_failure_has_a_bounded_diagnostic() {
    let plain_http = Stub::fixed((StatusCode::OK, CHAT_OK)).await;
    let mut settings = config(&[&plain_http]);
    settings.providers[0].base_url = format!("https://{}/v1/", plain_http.addr);
    let server = Server::new(settings).await;
    let response = server.post("chat/completions", false).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    assert!(
        body.contains("upstream connection or TLS negotiation failed"),
        "{body}"
    );
    assert!(
        !body.contains("invalid peer certificate") && !body.contains("client error (Connect)"),
        "{body}"
    );
}

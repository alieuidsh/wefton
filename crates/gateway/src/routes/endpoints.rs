use super::*;

const EMBEDDINGS_SPEC: EndpointSpec = EndpointSpec {
    path: "embeddings",
    operation: "embeddings",
    failure_noun: "embeddings",
    streaming: false,
    api: ApiFormat::Openai,
    stateful: false,
    model: ModelField::Required,
    translate: false,
};

pub async fn create_embeddings(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&EMBEDDINGS_SPEC, app_state, request_id, headers, body).await
}

const DECISIONS_SPEC: EndpointSpec = EndpointSpec {
    path: "decisions",
    operation: "decisions",
    failure_noun: "decisions",
    streaming: false,
    api: ApiFormat::Openai,
    stateful: false,
    model: ModelField::Required,
    translate: false,
};

pub async fn create_decisions(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&DECISIONS_SPEC, app_state, request_id, headers, body).await
}

const SYSTEMONE_SPEC: EndpointSpec = EndpointSpec {
    path: "systemone",
    operation: "systemone",
    failure_noun: "systemone",
    streaming: false,
    api: ApiFormat::Openai,
    stateful: false,
    model: ModelField::Required,
    translate: false,
};

pub async fn create_systemone(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&SYSTEMONE_SPEC, app_state, request_id, headers, body).await
}

const COMPLETIONS_SPEC: EndpointSpec = EndpointSpec {
    path: "completions",
    operation: "completions",
    failure_noun: "completions",
    streaming: true,
    api: ApiFormat::Openai,
    stateful: false,
    model: ModelField::Required,
    translate: false,
};

pub async fn create_completions(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&COMPLETIONS_SPEC, app_state, request_id, headers, body).await
}

const CHAT_SPEC: EndpointSpec = EndpointSpec {
    path: "chat/completions",
    operation: "chat",
    failure_noun: "chat completions",
    streaming: true,
    api: ApiFormat::Openai,
    stateful: false,
    model: ModelField::Required,
    translate: true,
};

pub async fn create_chat_completions(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&CHAT_SPEC, app_state, request_id, headers, body).await
}
const MESSAGES_SPEC: EndpointSpec = EndpointSpec {
    path: "messages",
    operation: "messages",
    failure_noun: "messages",
    streaming: true,
    api: ApiFormat::Anthropic,
    stateful: false,
    model: ModelField::Required,
    translate: true,
};

pub async fn create_messages(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&MESSAGES_SPEC, app_state, request_id, headers, body).await
}

const COUNT_TOKENS_SPEC: EndpointSpec = EndpointSpec {
    path: "messages/count_tokens",
    operation: "count_tokens",
    failure_noun: "count_tokens",
    streaming: false,
    api: ApiFormat::Anthropic,
    stateful: false,
    model: ModelField::Required,
    translate: false,
};

pub async fn count_tokens(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&COUNT_TOKENS_SPEC, app_state, request_id, headers, body).await
}

const RESPONSES_SPEC: EndpointSpec = EndpointSpec {
    path: "responses",
    operation: "responses",
    failure_noun: "responses",
    streaming: true,
    api: ApiFormat::Openai,
    stateful: true,
    model: ModelField::Required,
    translate: false,
};

const RESPONSES_COMPACT_SPEC: EndpointSpec = EndpointSpec {
    path: "responses/compact",
    operation: "responses.compact",
    failure_noun: "responses compact",
    streaming: false,
    api: ApiFormat::Openai,
    stateful: true,
    model: ModelField::Optional,
    translate: false,
};

const RESPONSES_INPUT_TOKENS_SPEC: EndpointSpec = EndpointSpec {
    path: "responses/input_tokens",
    operation: "responses.input_tokens",
    failure_noun: "responses input_tokens",
    streaming: false,
    api: ApiFormat::Openai,
    stateful: true,
    model: ModelField::Optional,
    translate: false,
};

const CONVERSATIONS_SPEC: EndpointSpec = EndpointSpec {
    path: "conversations",
    operation: "conversations.create",
    failure_noun: "conversations",
    streaming: false,
    api: ApiFormat::Openai,
    stateful: true,
    model: ModelField::Absent,
    translate: false,
};

pub async fn create_responses(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&RESPONSES_SPEC, app_state, request_id, headers, body).await
}

pub async fn compact_responses(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(
        &RESPONSES_COMPACT_SPEC,
        app_state,
        request_id,
        headers,
        body,
    )
    .await
}

pub async fn count_response_input_tokens(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(
        &RESPONSES_INPUT_TOKENS_SPEC,
        app_state,
        request_id,
        headers,
        body,
    )
    .await
}

pub async fn create_conversation(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    proxy_request(&CONVERSATIONS_SPEC, app_state, request_id, headers, body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deadline_exhaustion_does_not_wedge_half_open_probe() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let slow_addr = slow_listener.local_addr().unwrap();
            let slow_task = tokio::spawn(async move {
                if let Ok((_sock, _)) = slow_listener.accept().await {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                }
            });
            let mut first = order_test_provider("a");
            first.base_url = reqwest::Url::parse(&format!("http://{slow_addr}/v1/")).unwrap();
            let second = order_test_provider("b");
            *second.circuit.write().await = CircuitState::HalfOpen;
            *second.model_health.get("m").circuit.write().await = CircuitState::HalfOpen;
            let cfg: crate::config::Config = toml::from_str(
                "[server]\nhost='127.0.0.1'\nport=0\nupstream_timeout_secs=1\n\
                 [[providers]]\nname='a'\nenabled=true\nbase_url='http://127.0.0.1:9/v1/'\napi_key='k'\nmodels=['m']\n\
                 [[providers]]\nname='b'\nenabled=true\nbase_url='http://127.0.0.1:9/v1/'\napi_key='k'\nmodels=['m']\n\
                 [virtual_models]\nvm=[{provider='a',model='m'},{provider='b',model='m'}]\n",
            )
            .unwrap();
            let virtual_models = cfg.flatten_virtual_models().unwrap();
            let state = Arc::new(AppState {
                providers: vec![first, second],
                virtual_models,
                aliases: Default::default(),
                default_model: None,
                circuit: Default::default(),
                route_stats: Default::default(),
                policies: Default::default(),
                routing_calls: Default::default(),
                api_keys: Vec::new(),
                session_affinity: Arc::new(crate::state::SessionAffinity::new(
                    Duration::from_secs(60),
                    16,
                )),
                session_affinity_header: String::new(),
                response_affinity: Default::default(),
                upstreams: crate::upstream::Upstreams::new().unwrap(),
                upstream_timeout_secs: 1,
                server: cfg.server,
                request_log: Default::default(),
                shutdown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                busy_clock: crate::state::BusyClock::default(),
            });
            let body = Bytes::from_static(
                br#"{"model":"vm","messages":[{"role":"user","content":"hi"}]}"#,
            );
            let res = proxy_request(&CHAT_SPEC, state.clone(), "req-probe".into(), HeaderMap::new(), body).await;
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
            let p_probe = state.providers[1].probe_in_flight.load(std::sync::atomic::Ordering::SeqCst);
            let m_probe = state.providers[1].model_health.get("m").probe_in_flight.load(std::sync::atomic::Ordering::SeqCst);
            assert!(!p_probe && !m_probe, "probe slot leaked on deadline exhaustion");
            slow_task.abort();
        });
    }

    #[test]
    fn test_empty_body_detection_and_upstream_paths() {
        assert!(is_empty_body(b""));
        assert!(is_empty_body(b" \r\n\t "));
        assert!(!is_empty_body(b"{}"));
        assert!(!is_empty_body(b" null "));

        assert_eq!(
            upstream_path(&CHAT_SPEC, ApiFormat::Openai),
            "chat/completions"
        );
        assert_eq!(upstream_path(&CHAT_SPEC, ApiFormat::Anthropic), "messages");
        assert_eq!(
            upstream_path(&MESSAGES_SPEC, ApiFormat::Anthropic),
            "messages"
        );
        assert_eq!(
            upstream_path(&MESSAGES_SPEC, ApiFormat::Openai),
            "chat/completions"
        );
        assert_eq!(
            upstream_path(&COMPLETIONS_SPEC, ApiFormat::Anthropic),
            "completions"
        );
    }
}

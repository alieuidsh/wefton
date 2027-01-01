use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StateKind {
    Response,
    Conversation,
}

impl StateKind {
    fn collection(self) -> &'static str {
        match self {
            StateKind::Response => "responses",
            StateKind::Conversation => "conversations",
        }
    }

    /// Owner-pin key namespaced by collection: a response id and a
    /// conversation id with the same string never share a pin, so a
    /// DELETE in one collection cannot be redirected into the other
    /// when the later pin overwrites the earlier raw id.
    pub(super) fn owner_key(self, id: &str) -> String {
        format!("{}/{}", self.collection(), id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StateRef {
    pub(super) id: String,
    pub(super) kind: StateKind,
}

pub(super) fn referenced_state_ids(payload: &Value) -> Vec<StateRef> {
    let conversation = payload.get("conversation").and_then(|c| {
        c.as_str()
            .or_else(|| c.get("id").and_then(|id| id.as_str()))
    });
    [
        (
            payload.get("previous_response_id").and_then(|v| v.as_str()),
            StateKind::Response,
        ),
        (conversation, StateKind::Conversation),
    ]
    .into_iter()
    .filter_map(|(id, kind)| {
        id.filter(|id| !id.is_empty()).map(|id| StateRef {
            id: id.to_string(),
            kind,
        })
    })
    .collect()
}

/// Ids created by one upstream reply. A bare top-level `id` belongs to the
/// collection that was created (`bare`): a conversation create returning
/// `{"id":"x"}` pins a conversation, never a response.
pub(super) fn created_state_ids(response: &Value, bare: StateKind) -> Vec<StateRef> {
    [
        (response.get("id").and_then(|v| v.as_str()), bare),
        (
            response
                .get("conversation")
                .and_then(|c| c.get("id"))
                .and_then(|v| v.as_str()),
            StateKind::Conversation,
        ),
    ]
    .into_iter()
    .filter_map(|(id, kind)| {
        id.filter(|id| !id.is_empty()).map(|id| StateRef {
            id: id.to_string(),
            kind,
        })
    })
    .collect()
}

fn valid_state_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Cold owner lookup outcome. An outage (or no eligible owner) is never
/// evidence of absence: only unanimous 404s establish that no provider
/// holds the id. Callers must fail closed on [`OwnerLookup::Unavailable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OwnerLookup {
    Found(String),
    Absent,
    Unavailable,
}

pub(super) async fn discover_state_owner(
    app_state: &AppState,
    state: &StateRef,
    providers: &[&ProviderState],
    deadline: Instant,
) -> OwnerLookup {
    if !valid_state_id(&state.id) {
        return OwnerLookup::Absent;
    }
    let mut failed = false;
    let mut saw_404 = false;
    for provider in providers {
        if launch_shutting_down(app_state) {
            failed = true;
            break;
        }
        if provider.api != ApiFormat::Openai
            || app_state
                .server
                .excluded_sources
                .iter()
                .any(|s| s == &provider.name)
        {
            continue;
        }
        if provider
            .manual_disabled
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            failed = true;
            continue;
        }
        if matches!(
            *provider.circuit.read().await,
            CircuitState::Open { until } if Instant::now() < until
        ) {
            failed = true;
            continue;
        }
        let Ok(url) = provider
            .base_url
            .join(&format!("{}/{}", state.kind.collection(), state.id))
        else {
            failed = true;
            continue;
        };
        // One probe never spends past the shared deadline: serial lookups
        // share a single budget instead of each spending a fresh timeout
        //
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            failed = true;
            break;
        }
        let probe_timeout = remaining.min(Duration::from_secs(
            provider
                .upstream_timeout_secs
                .unwrap_or(app_state.upstream_timeout_secs),
        ));
        let req = app_state
            .upstreams
            .to(&url)
            .get(url.as_str())
            .timeout(probe_timeout);
        let res = with_provider_auth(
            req,
            provider.tuning.auth_header.as_ref(),
            provider.api_key.as_str(),
        )
        .send()
        .await;
        match res {
            Ok(r) if r.status().is_success() => {
                debug!("state id {} found on provider {}", state.id, provider.name);
                app_state
                    .response_affinity
                    .pin(&state.kind.owner_key(&state.id), &provider.name);
                return OwnerLookup::Found(provider.name.clone());
            }
            Ok(r) => {
                debug!(
                    "state id {} lookup on {}: {}",
                    state.id,
                    provider.name,
                    r.status()
                );
                if r.status() == StatusCode::NOT_FOUND {
                    saw_404 = true;
                } else {
                    failed = true;
                }
            }
            Err(e) => {
                debug!(
                    "state id {} lookup on {} failed: {}",
                    state.id,
                    provider.name,
                    scrub(&cause(&e), &app_state.providers)
                );
                failed = true;
            }
        }
    }
    if failed || !saw_404 {
        OwnerLookup::Unavailable
    } else {
        OwnerLookup::Absent
    }
}

pub async fn response_by_id(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    axum::extract::Path(id): axum::extract::Path<String>,
    body: Bytes,
) -> Response {
    let target = OwnerTarget {
        kind: StateKind::Response,
        id: &id,
        rest: &[],
    };
    forward_to_state_owner(&app_state, &request_id, method, &uri, target, body).await
}

pub async fn response_action(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    axum::extract::Path((id, action)): axum::extract::Path<(String, String)>,
    body: Bytes,
) -> Response {
    let allowed = matches!(
        (&method, action.as_str()),
        (&axum::http::Method::GET, "input_items") | (&axum::http::Method::POST, "cancel")
    );
    if !allowed {
        return unknown_endpoint(&method, &format!("/v1/responses/{{id}}/{}", action));
    }
    let target = OwnerTarget {
        kind: StateKind::Response,
        id: &id,
        rest: &[action.as_str()],
    };
    forward_to_state_owner(&app_state, &request_id, method, &uri, target, body).await
}

pub async fn conversation_by_id(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    axum::extract::Path(id): axum::extract::Path<String>,
    body: Bytes,
) -> Response {
    let target = OwnerTarget {
        kind: StateKind::Conversation,
        id: &id,
        rest: &[],
    };
    forward_to_state_owner(&app_state, &request_id, method, &uri, target, body).await
}

pub async fn conversation_items(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    axum::extract::Path(id): axum::extract::Path<String>,
    body: Bytes,
) -> Response {
    let target = OwnerTarget {
        kind: StateKind::Conversation,
        id: &id,
        rest: &["items"],
    };
    forward_to_state_owner(&app_state, &request_id, method, &uri, target, body).await
}

pub async fn conversation_item(
    State(app_state): State<Arc<AppState>>,
    Extension(request_id): Extension<String>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    axum::extract::Path((id, item_id)): axum::extract::Path<(String, String)>,
    body: Bytes,
) -> Response {
    if !valid_state_id(&item_id) {
        return json_error_response(
            "Invalid item id",
            "invalid_request_error",
            StatusCode::BAD_REQUEST,
        );
    }
    let target = OwnerTarget {
        kind: StateKind::Conversation,
        id: &id,
        rest: &["items", item_id.as_str()],
    };
    forward_to_state_owner(&app_state, &request_id, method, &uri, target, body).await
}

fn unknown_endpoint(method: &axum::http::Method, path: &str) -> Response {
    json_error_response(
        &format!("Unknown endpoint: {} {}", method, path),
        "invalid_request_error",
        StatusCode::NOT_FOUND,
    )
}

#[derive(Clone, Copy)]
struct OwnerTarget<'a> {
    kind: StateKind,
    id: &'a str,

    rest: &'a [&'a str],
}

async fn forward_to_state_owner(
    app_state: &AppState,
    request_id: &str,
    method: axum::http::Method,
    uri: &axum::http::Uri,
    target: OwnerTarget<'_>,
    body: Bytes,
) -> Response {
    let id = target.id;
    if !valid_state_id(id) {
        return json_error_response(
            "Invalid id",
            "invalid_request_error",
            StatusCode::BAD_REQUEST,
        );
    }
    if launch_shutting_down(app_state) {
        return shutdown_response(ApiFormat::Openai);
    }
    let excluded = |name: &str| app_state.server.excluded_sources.iter().any(|s| s == name);
    let owner_key = target.kind.owner_key(id);
    let provider_name = match app_state.response_affinity.pinned_provider(&owner_key) {
        Some(name) if !excluded(&name) => name,
        Some(_) => {
            return no_eligible_upstream_response(
                ApiFormat::Openai,
                NO_ELIGIBLE_UPSTREAM_EN,
                NO_ELIGIBLE_UPSTREAM_ZH_TW,
                StatusCode::BAD_GATEWAY,
            );
        }
        None => {
            let mut openai: Vec<&ProviderState> = app_state
                .providers
                .iter()
                .filter(|p| p.api == ApiFormat::Openai && !excluded(&p.name))
                .collect();
            // With cross-source failover off, an uncached id is looked up
            // on the first eligible source alone: discovery never contacts
            // a second source.
            if !app_state.server.cross_source_failover {
                openai.truncate(1);
            }
            let state = StateRef {
                id: id.to_string(),
                kind: target.kind,
            };
            // Discovery alone never spends more than one provider timeout:
            // the probes share a discovery budget. The forward
            // below keeps its own request timeout.
            let discovery_budget = openai
                .iter()
                .map(|p| {
                    p.upstream_timeout_secs
                        .unwrap_or(app_state.upstream_timeout_secs)
                })
                .max()
                .unwrap_or(app_state.upstream_timeout_secs)
                .max(1);
            let discovery_deadline = Instant::now() + Duration::from_secs(discovery_budget);
            match discover_state_owner(app_state, &state, &openai, discovery_deadline).await {
                OwnerLookup::Found(name) => name,
                OwnerLookup::Absent => {
                    return json_error_response(
                        &format!("No configured provider holds '{}'", id),
                        "invalid_request_error",
                        StatusCode::NOT_FOUND,
                    );
                }
                // An outage (or no eligible owner) is not absence: fail
                // closed instead of reporting a missing object.
                OwnerLookup::Unavailable => {
                    if launch_shutting_down(app_state) {
                        return shutdown_response(ApiFormat::Openai);
                    }
                    return no_eligible_upstream_response(
                        ApiFormat::Openai,
                        NO_ELIGIBLE_UPSTREAM_EN,
                        NO_ELIGIBLE_UPSTREAM_ZH_TW,
                        StatusCode::BAD_GATEWAY,
                    );
                }
            }
        }
    };
    let Some(provider) = app_state.providers.iter().find(|p| p.name == provider_name) else {
        return json_error_response(
            &format!(
                "Provider '{}' holding '{}' is no longer configured",
                provider_name, id
            ),
            "server_error",
            StatusCode::BAD_GATEWAY,
        );
    };
    if provider
        .manual_disabled
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return json_error_response(
            &format!("Provider '{}' holding '{}' is offline", provider_name, id),
            "server_error",
            StatusCode::SERVICE_UNAVAILABLE,
        );
    }

    let mut path = format!("{}/{}", target.kind.collection(), id);
    for segment in target.rest {
        path.push('/');
        path.push_str(segment);
    }
    let mut url = match provider.base_url.join(&path) {
        Ok(url) => url,
        Err(e) => {
            error!("Invalid base URL path join for {}: {}", provider.name, e);
            return json_error_response(
                "Invalid upstream URL",
                "server_error",
                StatusCode::BAD_GATEWAY,
            );
        }
    };
    url.set_query(uri.query());

    let start = Instant::now();
    let mut req = app_state
        .upstreams
        .to(&url)
        .request(method.clone(), url.as_str())
        .timeout(Duration::from_secs(
            provider
                .upstream_timeout_secs
                .unwrap_or(app_state.upstream_timeout_secs),
        ));
    req = with_provider_auth(
        req,
        provider.tuning.auth_header.as_ref(),
        provider.api_key.as_str(),
    );
    if !body.is_empty() {
        req = req.header("Content-Type", "application/json").body(body);
    }
    let mut operation = target.kind.collection().to_string();
    for segment in target.rest.iter().take(1) {
        operation.push('.');
        operation.push_str(segment);
    }
    operation.push('.');
    operation.push_str(&method.as_str().to_ascii_lowercase());
    if launch_shutting_down(app_state) {
        return shutdown_response(ApiFormat::Openai);
    }
    let (status, upstream_headers, res_body, error) = match req.send().await {
        Ok(res) => {
            let status = res.status();
            let headers = res.headers().clone();
            if status.is_success() {
                match res.bytes().await {
                    Ok(b) => {
                        // State answers pass through untouched except for
                        // the gateway's own held keys, like every other
                        // answer — but only when the body is an answer at
                        // all: a 2xx that holds no answer object becomes
                        // our fault, never the body.
                        let is_answer = b.is_empty()
                            || serde_json::from_slice::<Value>(&b)
                                .ok()
                                .is_some_and(|parsed| is_answer_body(AnswerShape::Other, &parsed));
                        let is_stream = headers
                            .get("content-type")
                            .and_then(|value| value.to_str().ok())
                            .is_some_and(|value| value.starts_with("text/event-stream"));
                        if is_stream {
                            // A stored response retrieved as a stream: the
                            // same gate as a live stream.
                            let mut gate = DirectStreamGate::new(
                                AnswerShape::Responses,
                                ApiFormat::Openai,
                                "",
                            );
                            let mut out = gate.feed(&b);
                            out.extend_from_slice(&gate.finish());
                            let masked =
                                Bytes::from(Masking::new(&app_state.providers).mask_bytes(&out));
                            (status, headers, masked, None)
                        } else if is_answer {
                            let masked =
                                Bytes::from(Masking::new(&app_state.providers).mask_bytes(&b));
                            (status, headers, masked, None)
                        } else {
                            let text = String::from_utf8_lossy(&b);
                            let fault = ProviderFault::of_frame(&text, "").for_state();
                            let body = Bytes::from(fault.openai().to_string());
                            let fault_status = StatusCode::from_u16(fault.status())
                                .unwrap_or(StatusCode::BAD_GATEWAY);
                            (fault_status, headers, body, Some(fault.sentence_en()))
                        }
                    }
                    Err(e) => (
                        StatusCode::BAD_GATEWAY,
                        HeaderMap::new(),
                        Bytes::new(),
                        Some(scrub(&cause(&e), &app_state.providers)),
                    ),
                }
            } else {
                // A refusal of a state lookup: read with a limit, like every
                // error body, and answer only the fault, never the body.
                let mut error_buf = Vec::new();
                let mut error_stream = res.bytes_stream();
                let mut error_complete = true;
                let mut error_cut = false;
                while let Some(item) = error_stream.next().await {
                    match item {
                        Ok(chunk) => {
                            let room = MAX_ERROR_BODY - error_buf.len();
                            error_buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
                            if chunk.len() > room {
                                error_complete = false;
                                error_cut = true;
                                break;
                            }
                        }
                        Err(e) => {
                            warn!(
                                request_id = %request_id,
                                "Failed to read state error body from {}: {}",
                                provider.name,
                                scrub(&cause(&e), &app_state.providers),
                            );
                            error_complete = false;
                            break;
                        }
                    }
                }
                let end = match (error_complete, error_cut) {
                    (true, _) => ErrorEnd::Whole,
                    (false, true) => ErrorEnd::Cut,
                    (false, false) => ErrorEnd::Broken,
                };
                let text = String::from_utf8_lossy(&error_buf);
                let fault = ProviderFault::of(
                    status.as_u16(),
                    &text,
                    "",
                    end,
                    extract_retry_after(&headers).map(|wait| wait.as_secs()),
                )
                .for_state();
                let body = Bytes::from(fault.openai().to_string());
                (status, headers, body, Some(fault.sentence_en()))
            }
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            HeaderMap::new(),
            Bytes::new(),
            Some(scrub(&cause(&e), &app_state.providers)),
        ),
    };
    app_state.request_log.record(RequestRecord {
        ts_ms: unix_millis(),
        endpoint: operation,
        route: String::new(),
        model: String::new(),
        provider: provider.name.clone(),
        status: status.as_u16(),
        attempts: 1,
        latency_ms: start.elapsed().as_millis() as u64,
        ttft_ms: None,
        streamed: false,
        error: error.clone(),
        request_id: request_id.to_string(),
        // State forwarding carries no turn traffic: never tagged, never
        // attributed.
        usage_input: None,
        usage_output: None,
        usage_cache_read: None,
        usage_cache_write: None,
        turn_tag: None,
    });
    if res_body.is_empty() && status == StatusCode::BAD_GATEWAY {
        return json_error_response(
            &format!(
                "Provider '{}' holding '{}' failed: {}",
                provider.name,
                id,
                error.unwrap_or_default()
            ),
            "server_error",
            StatusCode::BAD_GATEWAY,
        );
    }

    if method == axum::http::Method::DELETE && target.rest.is_empty() && status.is_success() {
        app_state.response_affinity.unpin(&owner_key);
    }
    let mut response = Response::new(Body::from(res_body));
    *response.status_mut() = status;
    copy_response_headers(
        &upstream_headers,
        response.headers_mut(),
        &app_state.providers,
    );
    if error.is_some() {
        // A refusal rendered by us is JSON, whatever the upstream said.
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
    }
    response
}

#[cfg(test)]
mod tests;

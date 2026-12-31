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

/// Response header, present only on translated responses, reporting how
/// many unknown/unmappable fields were dropped. Streaming responses carry
/// the request-translation count (the stream count is only known at the
/// end of the stream, after headers are sent); non-streaming responses
/// carry the request-plus-response total.
pub(crate) const DROPPED_FIELDS_HEADER: &str = "x-wefton-dropped-fields";

enum StreamTranslator {
    Direct(DirectStreamGate),
    AnthropicToOpenAi(AnthropicToOpenAiStream),
    OpenAiToAnthropic(OpenAiToAnthropicStream),
}

/// The answer shape a direct stream's frames must have: the responses
/// route speaks typed answer events, Anthropic speaks message events,
/// everything else speaks chat-completion chunks.
fn direct_shape(operation: &str, client_api: ApiFormat) -> AnswerShape {
    if operation == "responses" {
        AnswerShape::Responses
    } else if client_api == ApiFormat::Anthropic {
        AnswerShape::Anthropic
    } else {
        AnswerShape::Chat
    }
}

/// The answer shape a non-stream 200 body must have, judged in the
/// upstream's own format: chat routes expect chat chunks from OpenAI
/// upstreams and messages from Anthropic ones, and vice versa.
fn body_shape(spec: &EndpointSpec, upstream_api: ApiFormat) -> AnswerShape {
    match spec.path {
        "chat/completions" | "completions" => match upstream_api {
            ApiFormat::Openai => AnswerShape::Chat,
            ApiFormat::Anthropic => AnswerShape::Anthropic,
        },
        "messages" => match upstream_api {
            ApiFormat::Anthropic => AnswerShape::Anthropic,
            ApiFormat::Openai => AnswerShape::Chat,
        },
        "responses" => AnswerShape::Responses,
        _ => AnswerShape::Other,
    }
}

impl StreamTranslator {
    fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        match self {
            StreamTranslator::Direct(t) => t.feed(chunk),
            StreamTranslator::AnthropicToOpenAi(t) => t.feed(chunk),
            StreamTranslator::OpenAiToAnthropic(t) => t.feed(chunk),
        }
    }

    fn finish(&mut self) -> Vec<u8> {
        match self {
            StreamTranslator::Direct(t) => t.finish(),
            StreamTranslator::AnthropicToOpenAi(t) => t.finish(),
            StreamTranslator::OpenAiToAnthropic(t) => t.finish(),
        }
    }

    fn dropped_fields(&self) -> u64 {
        match self {
            StreamTranslator::Direct(t) => t.dropped_fields(),
            StreamTranslator::AnthropicToOpenAi(t) => t.dropped_fields(),
            StreamTranslator::OpenAiToAnthropic(t) => t.dropped_fields(),
        }
    }

    fn saw_error(&self) -> bool {
        match self {
            StreamTranslator::Direct(t) => t.saw_error(),
            StreamTranslator::AnthropicToOpenAi(t) => t.saw_error(),
            StreamTranslator::OpenAiToAnthropic(t) => t.saw_error(),
        }
    }

    fn local_busy(&self) -> bool {
        match self {
            StreamTranslator::Direct(t) => t.local_busy(),
            StreamTranslator::AnthropicToOpenAi(t) => t.local_busy(),
            StreamTranslator::OpenAiToAnthropic(t) => t.local_busy(),
        }
    }

    fn close_upstream(&self) -> bool {
        match self {
            StreamTranslator::Direct(t) => t.close_upstream(),
            StreamTranslator::AnthropicToOpenAi(t) => t.close_upstream(),
            StreamTranslator::OpenAiToAnthropic(t) => t.close_upstream(),
        }
    }
}

/// Channel send bounded by the shared request deadline: returns false when
/// the downstream stalled past the budget, so backpressure never parks the
/// worker past the request it serves.
async fn send_bounded(
    tx: &tokio::sync::mpsc::Sender<Result<Bytes, Box<dyn std::error::Error + Send + Sync>>>,
    item: Result<Bytes, Box<dyn std::error::Error + Send + Sync>>,
    deadline: Instant,
) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    matches!(
        tokio::time::timeout(remaining, tx.send(item)).await,
        Ok(Ok(()))
    )
}

#[allow(clippy::too_many_arguments)]
fn stream_upstream_body(
    res: reqwest::Response,
    upstream_headers: HeaderMap,
    status_code: u16,
    app_state: Arc<AppState>,
    provider_name: String,
    claim: ProbeClaim,
    operation: &'static str,
    route_name: String,
    model_name: String,
    request_id: String,
    start_time: Instant,
    attempt_start: Instant,
    deadline: Instant,
    attempts: u32,
    upstream_api: ApiFormat,
    client_api: ApiFormat,
    include_usage: bool,
    request_dropped: u64,
    turn_tag: Option<String>,
    session_key: Option<String>,
    attempt: Option<crate::budget::AttemptReservation>,
) -> Response {
    let translating = upstream_api != client_api;
    let mut shown_headers = HeaderMap::new();
    copy_response_headers(&upstream_headers, &mut shown_headers, &app_state.providers);

    let (tx, rx) =
        tokio::sync::mpsc::channel::<Result<Bytes, Box<dyn std::error::Error + Send + Sync>>>(32);

    tokio::spawn(async move {
        // Everything the provider sends goes through one masking stream
        // that keeps the tail between pieces.
        let mut masking = Masking::new(&app_state.providers);
        let mut reqwest_stream = res.bytes_stream();
        // The send went out before this worker was spawned; the status
        // arrived with the headers that chose this path.
        if let Some(attempt) = &attempt {
            attempt.status(status_code);
        }
        let mut stream_success = true;
        let mut upstream_read_failed = false;
        // Set when the downstream went away or stalled past the request
        // budget: the worker exits without charging any provider failure
        // (G11, G27).
        let mut abandoned = false;
        let mut first_forwarded_at: Option<Instant> = None;
        let mut usage_scan = SseUsageScanner::default();
        let mut received_bytes: u64 = 0;
        let mut translator = match (upstream_api, client_api) {
            (ApiFormat::Anthropic, ApiFormat::Openai) => {
                StreamTranslator::AnthropicToOpenAi(
                    AnthropicToOpenAiStream::new(include_usage).with_requested_model(&model_name),
                )
            }
            (ApiFormat::Openai, ApiFormat::Anthropic) => {
                StreamTranslator::OpenAiToAnthropic(
                    OpenAiToAnthropicStream::new().with_requested_model(&model_name),
                )
            }
            _ => StreamTranslator::Direct(DirectStreamGate::new(
                direct_shape(operation, client_api),
                client_api,
                &model_name,
            )),
        };

        loop {
            // A dropped downstream releases upstream resources promptly:
            // the worker exits instead of serving a gone client.
            let chunk_result = tokio::select! {
                next = reqwest_stream.next() => next,
                _ = tx.closed() => {
                    abandoned = true;
                    break;
                }
            };
            let Some(chunk_result) = chunk_result else {
                break;
            };
            match chunk_result {
                Ok(chunk) => {
                    received_bytes = received_bytes.saturating_add(chunk.len() as u64);
                    // Usage is scanned on the raw upstream bytes in the
                    // upstream format, before translation. Direct streams
                    // feed every chunk so terminal usage and error events
                    // are observed exactly like translated ones (G12, G13).
                    usage_scan.feed(&chunk);
                    // Every byte and every usage sighting is a fact, also
                    // on a stream that never ends properly afterwards.
                    if let Some(attempt) = &attempt {
                        attempt.answer_bytes(chunk.len() as u64);
                        if let Some(seen) = recorded_usage(&usage_scan.usage) {
                            attempt.usage(seen);
                        }
                    }
                    let outbound = masking.feed(&translator.feed(&chunk));
                    if outbound.is_empty() {
                        if translator.close_upstream() {
                            break;
                        }
                        continue;
                    }
                    if first_forwarded_at.is_none() {
                        first_forwarded_at = Some(Instant::now());
                    }
                    // Backpressure is bounded by the shared request
                    // deadline, never an unbounded wait: a stalled
                    // downstream ends the worker without charging the
                    // provider.
                    if !send_bounded(&tx, Ok(Bytes::from(outbound)), deadline).await {
                        abandoned = true;
                        break;
                    }
                    if translator.close_upstream() {
                        break;
                    }
                }
                Err(e) => {
                    upstream_read_failed = true;
                    stream_success = false;
                    let masked = scrub(&cause(&e), &app_state.providers);
                    let _ = tx
                        .send(Err(Box::new(std::io::Error::other(masked))
                            as Box<dyn std::error::Error + Send + Sync>))
                        .await;
                    break;
                }
            }
        }
        if stream_success && !abandoned {
            let mut tail = masking.feed(&translator.finish());
            tail.extend_from_slice(&masking.finish());
            if !tail.is_empty() {
                if first_forwarded_at.is_none() {
                    first_forwarded_at = Some(Instant::now());
                }
                if !send_bounded(&tx, Ok(Bytes::from(tail)), deadline).await {
                    abandoned = true;
                }
            }
        }
        usage_scan.finish();
        if usage_scan.skipped {
            warn!(
                request_id = %request_id,
                "{} stream from {} dropped an oversized SSE event after one usage look; skipped bytes stay Unknown",
                operation,
                provider_name,
            );
        }
        let stream_dropped = translator.dropped_fields();
        if translator.saw_error() || usage_scan.error_seen {
            stream_success = false;
        }
        // An empty answer, or one whose terminal event never came, did
        // not come whole: it is not a success.
        if stream_success && !abandoned && (received_bytes == 0 || !usage_scan.terminal) {
            stream_success = false;
        }

        for (kind, id) in [
            (StateKind::Response, &usage_scan.response_id),
            (StateKind::Conversation, &usage_scan.conversation_id),
        ] {
            if let Some(id) = id {
                app_state
                    .response_affinity
                    .pin(&kind.owner_key(id), &provider_name);
            }
        }

        info!(
            request_id = %request_id,
            "{} stream served by {} (stream dropped_fields {})",
            operation,
            served_summary(
                &provider_name,
                &model_name,
                translating.then_some((upstream_api, client_api)),
                request_dropped + stream_dropped,
            ),
            stream_dropped,
        );

        if let Some(provider_state) = app_state.providers.iter().find(|p| p.name == provider_name) {
            let strategy = AdaptivePriorityStrategy {
                circuit: app_state.circuit,
            };
            strategy
                .feedback_entry(
                    provider_state,
                    &model_name,
                    claim,
                    if abandoned || translator.local_busy() {
                        Outcome::Abandoned
                    } else if stream_success {
                        Outcome::Success
                    } else {
                        Outcome::ModelError
                    },
                    None,
                )
                .await;

            if stream_success && !abandoned {
                provider_state
                    .successes
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // A successful stream pins the session key so the next
                // request with the same key prefers this provider.
                if let Some(key) = &session_key {
                    app_state.session_affinity.pin(key, &provider_name);
                }
            }
            let stream_input = if usage_scan.usage.input != USAGE_MISSING {
                usage_scan.usage.input
            } else {
                0
            };
            let stream_output = if usage_scan.usage.output != USAGE_MISSING {
                usage_scan.usage.output
            } else {
                0
            };
            let stream_cached = if usage_scan.usage.cached != USAGE_MISSING {
                usage_scan.usage.cached
            } else {
                0
            };
            provider_state
                .tokens_input
                .fetch_add(stream_input, std::sync::atomic::Ordering::Relaxed);
            provider_state
                .tokens_output
                .fetch_add(stream_output, std::sync::atomic::Ordering::Relaxed);
            let model_counters = provider_state
                .model_stats
                .counters(&ModelStats::key(&provider_name, &model_name));
            let route_counters = app_state.route_stats.counters(&route_name);
            for counters in [&model_counters, &route_counters] {
                counters
                    .tokens_input
                    .fetch_add(stream_input, std::sync::atomic::Ordering::Relaxed);
                counters
                    .tokens_output
                    .fetch_add(stream_output, std::sync::atomic::Ordering::Relaxed);
                counters
                    .cached_tokens
                    .fetch_add(stream_cached, std::sync::atomic::Ordering::Relaxed);
            }
            // Per-attempt stream latencies: the serving model's TTFT and
            // end-to-end come from this attempt alone, while the route
            // latency covers the whole request including failed attempts
            // Only successful streams train the ranking.
            if stream_success && !abandoned {
                if let Some(first) = first_forwarded_at {
                    let ttft_us = first
                        .saturating_duration_since(attempt_start)
                        .as_micros()
                        .min(u128::from(u64::MAX)) as u64;
                    model_counters.record_ttft(ttft_us);
                }
                model_counters
                    .latency
                    .record(attempt_start.elapsed().as_millis() as u64);
                route_counters
                    .latency
                    .record(start_time.elapsed().as_millis() as u64);
            }
        }

        let scanned = |count: u64| (count != USAGE_MISSING).then_some(count);
        // The facts recorded on the way (sent, status, every byte,
        // every usage sighting) already decide the charge. What remains
        // is whether the body ended properly with its terminal event,
        // whether it could be read, and whether its answer went out. A
        // cut, abandoned, or never-terminal stream records no complete,
        // so the whole reservation stays.
        if let Some(attempt) = &attempt {
            if let Some(seen) = recorded_usage(&usage_scan.usage) {
                attempt.usage(seen);
            }
            if translator.saw_error() || usage_scan.error_seen {
                attempt.unreadable();
            }
            // Completion records the upstream body, independently of whether
            // its answer could be served to the client.
            if usage_scan.terminal && !abandoned && !upstream_read_failed && received_bytes > 0 {
                attempt.complete();
            }
            if stream_success && !abandoned {
                attempt.served();
            }
        }
        app_state.request_log.record(RequestRecord {
            ts_ms: unix_millis(),
            endpoint: operation.to_string(),
            route: route_name,
            model: model_name,
            provider: provider_name,
            status: if stream_success && !abandoned {
                status_code
            } else {
                0
            },
            attempts,
            latency_ms: start_time.elapsed().as_millis() as u64,
            ttft_ms: first_forwarded_at
                .map(|t| t.saturating_duration_since(attempt_start).as_millis() as u64),
            streamed: true,
            error: if abandoned {
                Some("downstream went away".to_string())
            } else if stream_success {
                None
            } else {
                Some("stream failed".to_string())
            },
            request_id,
            usage_input: scanned(usage_scan.usage.input),
            usage_output: scanned(usage_scan.usage.output),
            usage_cache_read: scanned(usage_scan.usage.cached),
            usage_cache_write: scanned(usage_scan.usage.cache_creation),
            turn_tag,
        });
    });

    let axum_stream = unfold(Some(rx), |state| async move {
        let mut rx = state?;
        rx.recv().await.map(|item| (item, Some(rx)))
    });

    let mut response = Response::new(Body::from_stream(axum_stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().extend(shown_headers);
    if translating {
        // Set after the copy so an upstream header of the same name can
        // never override the gateway's own count.
        if let Ok(value) = HeaderValue::from_str(&request_dropped.to_string()) {
            response.headers_mut().insert(DROPPED_FIELDS_HEADER, value);
        }
    }
    response
}

/// The provider's headers a client may see: a short allowlist, nothing else.
/// No `x-*`, no `anthropic-*`: beside the content type, only `retry-after`
/// and request-limit headers go on, and only as numbers: a `retry-after` date
/// becomes its seconds, and any other text is dropped, never passed on.
fn copy_response_headers(
    src: &HeaderMap,
    dest: &mut HeaderMap,
    providers: &[crate::state::ProviderState],
) {
    let mut masking = Masking::new(providers);
    for (key, value) in src.iter() {
        let name_str = key.as_str();
        // The gateway's own drop-count header is never inherited: a forged
        // upstream value must not reach the client on direct paths, and on
        // translated paths the header carries only the computed count, set
        // by the caller after this copy.
        if name_str == DROPPED_FIELDS_HEADER {
            continue;
        }
        let numbered = |value: &HeaderValue| {
            value
                .to_str()
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok())
                .and_then(|secs| HeaderValue::from_str(&secs.to_string()).ok())
        };
        let forwarded = if name_str == "content-type" {
            // These routes return JSON or SSE. Parameters can contain
            // arbitrary provider text and are not needed to decode either.
            value.to_str().ok().and_then(|value| {
                let media = value.split(';').next()?.trim();
                HeaderValue::from_bytes(&masking.mask_bytes(media.as_bytes())).ok()
            })
        } else if name_str == "retry-after" {
            extract_retry_after(src).map(|wait| HeaderValue::from(wait.as_secs()))
        } else if matches!(
            name_str,
            "ratelimit-limit" | "ratelimit-remaining" | "ratelimit-reset"
        ) {
            numbered(value)
        } else {
            None
        };
        if let (Some(forwarded), Ok(name)) =
            (forwarded, HeaderName::from_bytes(name_str.as_bytes()))
        {
            // Numeric headers cannot carry a redaction marker; omit any
            // value that would expose a held provider key.
            if name_str != "content-type"
                && masking.mask_bytes(forwarded.as_bytes()) != forwarded.as_bytes()
            {
                continue;
            }
            dest.insert(name, forwarded);
        }
    }
}

/// How long the provider asks to wait: seconds, or a date (RFC 9110).
fn extract_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let text = headers.get("retry-after")?.to_str().ok()?.trim();
    if let Ok(seconds) = text.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let until = httpdate::parse_http_date(text).ok()?;
    let wait = until
        .duration_since(std::time::SystemTime::now())
        .unwrap_or_default();
    // Whole seconds, never earlier than the date.
    Some(Duration::from_secs(wait.as_millis().div_ceil(1000) as u64))
}

#[cfg(test)]
#[test]
fn a_retry_after_is_seconds_or_a_date() {
    let wait = |text: &str| {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_str(text).unwrap());
        extract_retry_after(&headers).map(|wait| wait.as_secs())
    };
    let ahead = std::time::SystemTime::now() + Duration::from_secs(120);
    let seen = wait(&httpdate::fmt_http_date(ahead)).expect("a date is read");
    assert!((100..=120).contains(&seen), "{seen}");
    assert_eq!(wait(" 7 "), Some(7));
    assert_eq!(wait("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
    assert_eq!(wait("soon"), None);
}

const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Usage {
    input: u64,
    output: u64,

    cached: u64,

    cache_creation: u64,
    /// The input figure holds the cached part too.
    cached_in_input: bool,
    /// The cost the answer itself names, in billionths of its unit.
    cost: u64,
}

impl Default for Usage {
    fn default() -> Self {
        Self {
            input: USAGE_MISSING,
            output: USAGE_MISSING,
            cached: USAGE_MISSING,
            cache_creation: USAGE_MISSING,
            cached_in_input: false,
            cost: USAGE_MISSING,
        }
    }
}

impl Usage {
    /// Take over every figure a later sighting names; one it does not name
    /// keeps the earlier value.
    fn merge(&mut self, later: Usage) {
        for (kept, seen) in [
            (&mut self.input, later.input),
            (&mut self.output, later.output),
            (&mut self.cached, later.cached),
            (&mut self.cache_creation, later.cache_creation),
            (&mut self.cost, later.cost),
        ] {
            if seen != USAGE_MISSING {
                *kept = seen;
            }
        }
        self.cached_in_input = later.cached_in_input;
    }
}

/// The usage an Anthropic stream opens with. Its output figure is only a
/// first token or two, never what the answer will have cost.
fn start_usage(message: &Value) -> Usage {
    Usage {
        output: USAGE_MISSING,
        ..parse_usage(message, ApiFormat::Anthropic)
    }
}

fn parse_usage(v: &Value, api: ApiFormat) -> Usage {
    let usage = v.get("usage");
    // A response with no usage counts as not reported, never 0: missing
    // counts use USAGE_MISSING so per-turn attribution stays unknown.
    let field = |name: &str| -> u64 {
        usage
            .and_then(|u| u.get(name))
            .and_then(|t| t.as_u64())
            .unwrap_or(USAGE_MISSING)
    };
    // Only a plain, sane number is a cost; anything else is not reported.
    let cost = usage
        .and_then(|u| u.get("cost"))
        .and_then(Value::as_f64)
        .filter(|cost| (0.0..=1_000_000.0).contains(cost))
        .map_or(USAGE_MISSING, |cost| (cost * 1e9).round() as u64);
    match api {
        ApiFormat::Openai => Usage {
            cached_in_input: true,
            cost,
            input: usage
                .and_then(|u| u.get("prompt_tokens").or_else(|| u.get("input_tokens")))
                .and_then(|t| t.as_u64())
                .unwrap_or(USAGE_MISSING),
            output: usage
                .and_then(|u| {
                    u.get("completion_tokens")
                        .or_else(|| u.get("output_tokens"))
                })
                .and_then(|t| t.as_u64())
                .unwrap_or(USAGE_MISSING),
            cached: usage
                .and_then(|u| {
                    u.get("prompt_tokens_details")
                        .or_else(|| u.get("input_tokens_details"))
                })
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|t| t.as_u64())
                .unwrap_or(USAGE_MISSING),
            cache_creation: USAGE_MISSING,
        },
        ApiFormat::Anthropic => {
            // Every field is its own number: one the answer does not
            // report stays Unknown, never 0 and never the sum of other
            // fields; settle substitutes the estimate for it. In
            // particular a cache-only report leaves the input Unknown.
            Usage {
                cached_in_input: false,
                cost,
                input: field("input_tokens"),
                output: field("output_tokens"),
                cached: field("cache_read_input_tokens"),
                cache_creation: field("cache_creation_input_tokens"),
            }
        }
    }
}

#[derive(Default)]
struct SseUsageScanner {
    pending: Vec<u8>,
    pending_reservation: crate::translate_stream::EventReservation,
    scan_at: usize,
    line_start: usize,
    data: Vec<String>,
    usage: Usage,

    response_id: Option<String>,
    conversation_id: Option<String>,

    /// A direct-stream error event was observed: the worker must fail the
    /// attempt even though the bytes forwarded identically.
    error_seen: bool,

    /// A terminal event was observed (`[DONE]`, `message_stop`,
    /// `response.completed`, a finish reason): the answer came whole.
    terminal: bool,

    /// An unfinished event outgrew the buffer and was dropped after one
    /// usage look: the drop is never silent, and what it may have held
    /// stays Unknown, never a zero.
    skipped: bool,
    skipping: bool,
    skip_line_non_cr: bool,
}

/// Bytes of one unfinished SSE event the scanner holds: past this the
/// event is looked at once for a complete usage object, then dropped.
const MAX_SSE_PENDING_BYTES: usize = crate::translate_stream::MAX_PENDING_BYTES;

impl SseUsageScanner {
    /// Feed raw upstream bytes. An SSE event may span several `data:`
    /// lines, which join with `\n` before parsing, so a JSON object split
    /// across data lines still parses; a final unterminated event is
    /// parsed at `finish`.
    fn feed(&mut self, chunk: &[u8]) -> bool {
        for part in chunk.chunks(65536) {
            self.feed_part(part);
        }
        true
    }

    fn feed_part(&mut self, mut chunk: &[u8]) {
        loop {
            if self.skipping {
                let mut end = 0;
                for &byte in chunk {
                    end += 1;
                    if byte == b'\n' {
                        if !self.skip_line_non_cr {
                            self.skipping = false;
                            break;
                        }
                        self.skip_line_non_cr = false;
                    } else if byte != b'\r' {
                        self.skip_line_non_cr = true;
                    }
                }
                chunk = &chunk[end..];
                if self.skipping || chunk.is_empty() {
                    return;
                }
            }
            if !self.pending_reservation.extend(&mut self.pending, chunk) {
                self.scan_oversized_pending();
                self.skip_line_non_cr = self.pending[self.line_start..].iter().any(|b| *b != b'\r');
                self.pending = Vec::new();
                self.pending_reservation.release();
                self.data.clear();
                self.scan_at = 0;
                self.line_start = 0;
                self.skipping = true;
                continue;
            }
            break;
        }
        while self.scan_at < self.pending.len() {
            let at = self.scan_at;
            self.scan_at += 1;
            if self.pending[at] != b'\n' {
                continue;
            }
            let mut line = &self.pending[self.line_start..at];
            if line.ends_with(b"\r") {
                line = &line[..line.len() - 1];
            }
            self.line_start = self.scan_at;
            if line.is_empty() {
                let event: Vec<u8> = self.pending.drain(..self.scan_at).collect();
                self.scan_at = 0;
                self.line_start = 0;
                self.scan_event(&event);
            }
        }
        if self.pending.is_empty() {
            self.pending = Vec::new();
            self.pending_reservation.release();
        } else if self.pending.len() > MAX_SSE_PENDING_BYTES {
            self.scan_oversized_pending();
            self.skip_line_non_cr = self.pending[self.line_start..].iter().any(|b| *b != b'\r');
            self.pending = Vec::new();
            self.pending_reservation.release();
            self.scan_at = 0;
            self.line_start = 0;
            self.data.clear();
            self.skipping = true;
        }
    }

    /// One look at an overgrown unfinished event before it is dropped:
    /// a complete usage object in it counts, anything else stays
    /// Unknown. Marks `skipped` so the drop is never silent.
    fn scan_oversized_pending(&mut self) {
        self.skipped = true;
        let mut payloads: Vec<String> = Vec::new();
        for line in self.pending.split(|b| *b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(rest) = line.strip_prefix(b"data:") else {
                continue;
            };
            let rest = rest.strip_prefix(b" ").unwrap_or(rest);
            payloads.push(String::from_utf8_lossy(rest).into_owned());
        }
        if payloads.is_empty() {
            return;
        }
        // A usage object split across data lines counts when the
        // buffered lines already hold it whole; otherwise each buffered
        // line counts alone.
        let joined = payloads.join("\n");
        if let Ok(event) = serde_json::from_str::<Value>(joined.trim_start()) {
            self.merge_event_usage(&event);
        } else {
            for payload in &payloads {
                if let Ok(event) = serde_json::from_str::<Value>(payload.trim_start()) {
                    self.merge_event_usage(&event);
                }
            }
        }
    }

    /// Fold one parsed event's usage in, known fields only: never
    /// clobber an earlier sighting with Unknown. Same sources as
    /// `scan_data` (Anthropic typed events, OpenAI typeless chunks and
    /// responses), without its terminal and error signals: an
    /// unfinished event proves no ending.
    fn merge_event_usage(&mut self, event: &Value) {
        let (source, api) = match event.get("type").and_then(|t| t.as_str()) {
            Some("message_start") => match event.get("message") {
                Some(message) => (message, ApiFormat::Anthropic),
                None => return,
            },
            Some("message_delta") => (event, ApiFormat::Anthropic),
            Some("response.completed" | "response.incomplete" | "response.failed") => {
                match event.get("response") {
                    Some(response) => (response, ApiFormat::Openai),
                    None => return,
                }
            }
            None => (event, ApiFormat::Openai),
            _ => return,
        };
        let found = parse_usage(source, api);
        self.usage.merge(found);
    }

    /// Parse any trailing unterminated event at stream end.
    fn finish(&mut self) {
        if self.pending.is_empty() && self.data.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        self.pending_reservation.release();
        if self.skipping {
            return;
        }
        for line in pending.split(|b| *b == b'\n') {
            self.push_data_line(line);
        }
        self.flush_data();
    }

    fn scan_event(&mut self, event: &[u8]) {
        for line in event.split(|b| *b == b'\n') {
            self.push_data_line(line);
        }
        self.flush_data();
    }

    fn push_data_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(rest) = line.strip_prefix(b"data:") else {
            return;
        };
        let rest = rest.strip_prefix(b" ").unwrap_or(rest);
        self.data.push(String::from_utf8_lossy(rest).into_owned());
    }

    fn flush_data(&mut self) {
        if self.data.is_empty() {
            return;
        }
        let payloads = std::mem::take(&mut self.data);
        let joined = payloads.join("\n");
        self.scan_data(&joined, &payloads);
    }

    fn scan_data(&mut self, text: &str, payloads: &[String]) {
        if text.trim() == "[DONE]" {
            self.terminal = true;
            return;
        }
        let Ok(event) = serde_json::from_str::<Value>(text.trim_start()) else {
            // Not one object: look at what was read line by line
            // instead; a complete usage object on one line still
            // counts, anything else stays Unknown.
            for payload in payloads {
                if let Ok(event) = serde_json::from_str::<Value>(payload.trim_start()) {
                    self.merge_event_usage(&event);
                }
            }
            return;
        };
        if event.get("type").and_then(|t| t.as_str()) == Some("message_stop") {
            self.terminal = true;
        }
        if event
            .get("choices")
            .and_then(|c| c.as_array())
            .is_some_and(|choices| {
                choices
                    .iter()
                    .any(|c| c.get("finish_reason").is_some_and(|f| !f.is_null()))
            })
        {
            self.terminal = true;
        }
        // A direct error event fails the attempt even though its bytes
        // forward identically. A null `error` beside an answer is an
        // ordinary event, not an error.
        if event.get("type").and_then(|t| t.as_str()) == Some("error")
            || event.get("error").is_some_and(|error| !error.is_null())
        {
            self.error_seen = true;
        }
        match event.get("type").and_then(|t| t.as_str()) {
            Some("message_start") => {
                if let Some(message) = event.get("message") {
                    self.usage = start_usage(message);
                }
            }
            Some("message_delta") => {
                // Every present correction applies: an output-only
                // correction keeps the earlier input and cache counts, and
                // an input correction replaces a stale value.
                let delta = parse_usage(&event, ApiFormat::Anthropic);
                self.usage.merge(delta);
            }

            Some("response.completed" | "response.incomplete") => {
                self.terminal = true;
                if let Some(response) = event.get("response") {
                    self.usage = parse_usage(response, ApiFormat::Openai);
                }
            }
            Some("response.created") => {
                if let Some(response) = event.get("response") {
                    for created in created_state_ids(response, StateKind::Response) {
                        match created.kind {
                            StateKind::Response => self.response_id = Some(created.id),
                            StateKind::Conversation => self.conversation_id = Some(created.id),
                        }
                    }
                }
            }
            Some("response.failed") => {
                if let Some(response) = event.get("response") {
                    self.usage = parse_usage(response, ApiFormat::Openai);
                }
            }
            // Typeless chunks are OpenAI style: capture trailing usage when
            // present (translated OpenAI-upstream streams).
            None => {
                let chunk_usage = parse_usage(&event, ApiFormat::Openai);
                self.usage.merge(chunk_usage);
            }
            _ => {}
        }
    }
}

fn error_response(api: ApiFormat, message: &str, error_type: &str, status: StatusCode) -> Response {
    match api {
        ApiFormat::Openai => json_error_response(message, error_type, status),
        ApiFormat::Anthropic => anthropic_error_response(message, error_type, status),
    }
}

pub(crate) fn anthropic_error_response(
    message: &str,
    error_type: &str,
    status: StatusCode,
) -> Response {
    let error_type = match error_type {
        "server_error" => "api_error",
        other => other,
    };
    let body = serde_json::json!({
        "type": "error",
        "error": {"type": error_type, "message": message}
    });
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return (status, message.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

pub(crate) fn anthropic_bilingual_error_response(
    message: &str,
    message_zh_tw: &str,
    reason: &str,
    error_type: &str,
    status: StatusCode,
) -> Response {
    let error_type = match error_type {
        "server_error" => "api_error",
        other => other,
    };
    let body = serde_json::json!({
        "type": "error",
        "error": {
            "type": error_type,
            "reason": reason,
            "message": message,
            "message_zh_tw": message_zh_tw,
        }
    });
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return (status, message.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn json_error_response(message: &str, error_type: &str, status: StatusCode) -> Response {
    let body = serde_json::json!({
        "error": {
            "message": message,
            "type": error_type,
            "code": status.as_u16()
        }
    });
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(_) => return (status, message.to_string()).into_response(),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// Stable reason code when no eligible upstream remains:
/// every candidate is excluded by the launch config, or every eligible
/// upstream failed or is rate-limited.
pub(crate) const NO_ELIGIBLE_UPSTREAM_REASON: &str = "gateway_no_eligible_upstream";

/// Every candidate is out for now, and at least one only by a rate limit.
pub(crate) const ROUTE_BUSY_REASON: &str = "gateway_route_busy";

pub(crate) const NO_ELIGIBLE_UPSTREAM_EN: &str = "No eligible upstream available for this request";
pub(crate) const NO_ELIGIBLE_UPSTREAM_ZH_TW: &str = "此要求沒有可用的上游";
pub(crate) const ALL_UPSTREAMS_FAILED_ZH_TW: &str = "所有上游提供者均失敗或受到限制";

fn no_eligible_upstream_response(
    api: ApiFormat,
    message_en: &str,
    message_zh_tw: &str,
    status: StatusCode,
) -> Response {
    // 429: an entry comes back by itself. Everything else is a failure.
    let (reason, kind) = if status == StatusCode::TOO_MANY_REQUESTS {
        (ROUTE_BUSY_REASON, "rate_limit_error")
    } else {
        (NO_ELIGIBLE_UPSTREAM_REASON, "server_error")
    };
    match api {
        ApiFormat::Openai => {
            let body = serde_json::json!({
                "error": {
                    "reason": reason,
                    "message": message_en,
                    "message_zh_tw": message_zh_tw,
                    "type": kind,
                    "code": status.as_u16()
                }
            });
            let bytes = match serde_json::to_vec(&body) {
                Ok(b) => b,
                Err(_) => return (status, message_en.to_string()).into_response(),
            };
            let mut response = Response::new(Body::from(bytes));
            *response.status_mut() = status;
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            response
        }
        ApiFormat::Anthropic => {
            anthropic_bilingual_error_response(message_en, message_zh_tw, reason, kind, status)
        }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateKind {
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
    fn owner_key(self, id: &str) -> String {
        format!("{}/{}", self.collection(), id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StateRef {
    id: String,
    kind: StateKind,
}

fn referenced_state_ids(payload: &Value) -> Vec<StateRef> {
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
fn created_state_ids(response: &Value, bare: StateKind) -> Vec<StateRef> {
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
enum OwnerLookup {
    Found(String),
    Absent,
    Unavailable,
}

async fn discover_state_owner(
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

/// True once the launch stopped accepting work: proxy paths must start no
/// new upstream attempt after this flips.
fn launch_shutting_down(app_state: &AppState) -> bool {
    app_state.shutdown.load(std::sync::atomic::Ordering::SeqCst)
}

fn shutdown_response(api: ApiFormat) -> Response {
    error_response(
        api,
        "Gateway is shutting down",
        "server_error",
        StatusCode::SERVICE_UNAVAILABLE,
    )
}

fn with_provider_auth(
    req: reqwest::RequestBuilder,
    auth_header: Option<&reqwest::header::HeaderName>,
    api_key: &str,
) -> reqwest::RequestBuilder {
    match auth_header {
        Some(name) => req.header(name, api_key),
        None => req.header("Authorization", format!("Bearer {api_key}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routebig_usage_scanner_pending_budget_is_released() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let total = Arc::new(AtomicUsize::new(0));
        let mut first = SseUsageScanner::default();
        let mut second = SseUsageScanner::default();
        first.pending_reservation =
            crate::translate_stream::EventReservation::new(total.clone(), 30);
        second.pending_reservation =
            crate::translate_stream::EventReservation::new(total.clone(), 30);
        assert!(first.feed(b"data: partial-event"));
        assert!(second.feed(b"data: partial-event"));
        assert!(second.skipping);
        assert!(first.feed(b"\n\n"));
        first.finish();
        drop(first);
        drop(second);
        assert_eq!(total.load(Ordering::Acquire), 0);
    }

    #[test]
    fn rvq_probe_busy_scanner_many_keepalives() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let mut scan = SseUsageScanner {
                    pending_reservation: crate::translate_stream::EventReservation::new(
                        Arc::new(AtomicUsize::new(0)),
                        0,
                    ),
                    ..Default::default()
                };
                let chunk = b":\n\n".repeat(21800);
                scan.feed(&chunk);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn routebig_scanner_recovers_after_busy_event() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;
        let mut scan = SseUsageScanner {
            pending_reservation: crate::translate_stream::EventReservation::new(
                Arc::new(AtomicUsize::new(0)),
                80,
            ),
            ..Default::default()
        };
        scan.feed(b"data: ");
        scan.feed(&[b'x'; 100]);
        scan.feed(
            b"\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\n\n",
        );
        scan.feed(b"data: [DONE]\n\n");
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
        assert!(scan.terminal);
    }

    #[test]
    fn test_parse_usage_openai_shapes() {
        let chat = serde_json::json!({"usage": {"prompt_tokens": 3, "completion_tokens": 4}});
        assert_eq!(
            parse_usage(&chat, ApiFormat::Openai),
            Usage {
                input: 3,
                output: 4,
                cached: USAGE_MISSING,
                cache_creation: USAGE_MISSING,
                cached_in_input: true,
                cost: USAGE_MISSING,
            }
        );
        let systemone = serde_json::json!({"usage": {"input_tokens": 5, "output_tokens": 6}});
        let u = parse_usage(&systemone, ApiFormat::Openai);
        assert_eq!((u.input, u.output), (5, 6));
        assert_eq!(
            parse_usage(&serde_json::json!({}), ApiFormat::Openai),
            Usage {
                cached_in_input: true,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn test_parse_usage_anthropic_keeps_each_field() {
        let v = serde_json::json!({"usage": {
            "input_tokens": 10, "output_tokens": 5,
            "cache_read_input_tokens": 100, "cache_creation_input_tokens": 20
        }});
        assert_eq!(
            parse_usage(&v, ApiFormat::Anthropic),
            Usage {
                input: 10,
                output: 5,
                cached: 100,
                cache_creation: 20,
                cached_in_input: false,
                cost: USAGE_MISSING,
            }
        );
        // A cache-only report leaves the input Unknown: never 0 and
        // never the sum of the cache fields.
        let cache_only = serde_json::json!({"usage": {"cache_read_input_tokens": 1}});
        assert_eq!(
            parse_usage(&cache_only, ApiFormat::Anthropic),
            Usage {
                input: USAGE_MISSING,
                output: USAGE_MISSING,
                cached: 1,
                cache_creation: USAGE_MISSING,
                cached_in_input: false,
                cost: USAGE_MISSING,
            }
        );
    }

    #[test]
    fn test_gateway_usage_for_turn_cap_at_and_over() {
        // Bounded parsing: past the cap counts as not reported, at the cap parses.
        let big = "x".repeat(MAX_GATEWAY_USAGE_BYTES + 1);
        let over = serde_json::json!({"usage": {"prompt_tokens": 1}, "note": big});
        assert_eq!(parse_gateway_usage_for_turn(&over, ApiFormat::Openai), None);
        let mut pad_len = MAX_GATEWAY_USAGE_BYTES.saturating_sub(200);
        let at_cap = loop {
            let candidate = serde_json::json!({
                "usage": {"prompt_tokens": 2, "completion_tokens": 3},
                "note": "x".repeat(pad_len),
            });
            let len = serde_json::to_vec(&candidate)
                .map(|body| body.len())
                .unwrap_or(usize::MAX);
            if len <= MAX_GATEWAY_USAGE_BYTES {
                break candidate;
            }
            pad_len = pad_len.saturating_sub(512);
        };
        let usage =
            parse_gateway_usage_for_turn(&at_cap, ApiFormat::Openai).expect("at cap parses");
        assert_eq!((usage.input, usage.output), (Some(2), Some(3)));
    }

    #[test]
    fn test_sse_scanner_handles_events_split_across_chunks() {
        let mut scan = SseUsageScanner::default();
        let stream = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":42}}\n\n";

        for piece in stream.as_bytes().chunks(5) {
            scan.feed(piece);
        }
        assert_eq!(scan.usage.input, 7);
        assert_eq!(scan.usage.output, 42);
    }

    #[test]
    fn test_responses_state_id_extraction() {
        let req =
            serde_json::json!({"previous_response_id": "resp_1", "conversation": {"id": "conv_1"}});
        let refs = |v: &Value| -> Vec<(String, StateKind)> {
            referenced_state_ids(v)
                .into_iter()
                .map(|r| (r.id, r.kind))
                .collect()
        };
        assert_eq!(
            refs(&req),
            [
                ("resp_1".to_string(), StateKind::Response),
                ("conv_1".to_string(), StateKind::Conversation)
            ]
        );
        let req = serde_json::json!({"conversation": "conv_2"});
        assert_eq!(
            refs(&req),
            [("conv_2".to_string(), StateKind::Conversation)]
        );
        assert!(referenced_state_ids(&serde_json::json!({"input": "x"})).is_empty());
        let res = serde_json::json!({"id": "resp_9", "conversation": {"id": "conv_9"}});
        let ids: Vec<(String, StateKind)> = created_state_ids(&res, StateKind::Response)
            .into_iter()
            .map(|r| (r.id, r.kind))
            .collect();
        assert_eq!(
            ids,
            [
                ("resp_9".to_string(), StateKind::Response),
                ("conv_9".to_string(), StateKind::Conversation)
            ]
        );
    }

    #[test]
    fn test_valid_state_id_rejects_path_tricks() {
        assert!(valid_state_id("resp_abc-123"));
        for bad in ["", "resp/..", "..", "resp?x=1", "resp%2F", "a b"] {
            assert!(!valid_state_id(bad), "{bad}");
        }
    }

    #[test]
    fn test_decision_table_status_and_text() {
        use crate::provider_error::{ErrorEnd, ProviderFault};
        use crate::router::Outcome;
        use crate::routes::{Decision, decide};
        let decide_of = |status: u16, body: &str| {
            let fault = ProviderFault::of(status, body, "m", ErrorEnd::Whole, None);
            decide(status, &fault)
        };
        // Rate limits wait and go on, never a fault.
        assert_eq!(decide_of(429, ""), Decision::Failover(Outcome::RateLimited));
        assert_eq!(
            decide_of(429, r#"{"error":{"message":"slow down"}}"#),
            Decision::Failover(Outcome::RateLimited)
        );
        // A spent account ends the entry: 402 always, 429 that says so.
        assert_eq!(decide_of(402, ""), Decision::Failover(Outcome::Spent));
        assert_eq!(
            decide_of(402, r#"{"error":{"message":"slow down"}}"#),
            Decision::Failover(Outcome::Spent)
        );
        assert_eq!(
            decide_of(
                429,
                r#"{"error":{"message":"slow","code":"insufficient_quota"}}"#
            ),
            Decision::Failover(Outcome::Spent)
        );
        assert_eq!(
            decide_of(
                429,
                r#"{"error":{"message":"You exceeded your current quota, check billing"}}"#
            ),
            Decision::Failover(Outcome::RateLimited)
        );
        for status in [408, 500, 502, 529] {
            assert!(
                matches!(decide_of(status, ""), Decision::Failover(_)),
                "{status}"
            );
        }
        // A form error every provider would give passes back as-is.
        assert_eq!(
            decide_of(400, "Unknown name \"store\": cannot bind"),
            Decision::Passthrough
        );
        assert_eq!(
            decide_of(400, "something else entirely"),
            Decision::Passthrough
        );
        assert_eq!(decide_of(413, ""), Decision::Passthrough);
        assert_eq!(decide_of(422, ""), Decision::Passthrough);
        // An unknown model fails over, entry-scoped.
        assert_eq!(
            decide_of(404, "model not found"),
            Decision::Failover(Outcome::ModelError)
        );
        assert_eq!(
            decide_of(400, "model_not_found"),
            Decision::Failover(Outcome::ModelError)
        );
        assert_eq!(
            decide_of(
                400,
                r#"{"error":{"message":"no","code":"model_not_found"}}"#
            ),
            Decision::Failover(Outcome::ModelError)
        );
        // Words like "not allowed" alone are not a form error.
        assert_eq!(
            decide_of(400, "this model is not allowed on your plan"),
            Decision::Passthrough
        );
        // Every class of status is named, with no wildcard arm: 3xx is
        // never followed and never passed on, and neither is anything
        // outside 2xx/4xx-passthrough.
        for status in [300, 301, 302, 303, 307, 308, 399] {
            assert_eq!(
                decide_of(status, ""),
                Decision::Failover(Outcome::ModelError),
                "{status}"
            );
        }
        for status in [100, 101, 199] {
            assert!(
                matches!(decide_of(status, ""), Decision::Failover(_)),
                "{status}"
            );
        }
        for status in [200, 201, 299] {
            assert_eq!(decide_of(status, ""), Decision::Passthrough, "{status}");
        }
        for status in [0, 99, 600, 999] {
            assert!(
                matches!(decide_of(status, ""), Decision::Failover(_)),
                "{status}"
            );
        }
        for status in [400, 405, 406, 407, 409, 413, 422, 499] {
            assert_eq!(decide_of(status, ""), Decision::Passthrough, "{status}");
        }
        for status in [401, 403, 404] {
            assert_eq!(
                decide_of(status, ""),
                Decision::Failover(Outcome::ModelError),
                "{status}"
            );
        }
    }

    /// With several busy entries the shortest wait counts, and the unnamed
    /// pause doubles only when it was used: saturating, capped at the whole
    /// in-turn budget, so no wait arithmetic can panic.
    #[test]
    fn test_busy_wait_takes_the_shortest_and_doubles_only_what_was_used() {
        use crate::budget::RouteBusy;
        use crate::routes::{busy_wait, next_unnamed};
        use std::time::Duration;
        let busy = |named: Option<u64>, unnamed: bool| RouteBusy {
            named,
            unnamed,
            others: String::new(),
            others_zh: String::new(),
        };
        let secs = |wait: Duration| wait.as_secs();
        // Named alone: the provider's time, at least a second.
        assert_eq!(
            busy_wait(&busy(Some(1), false), Duration::from_secs(10)),
            Some((Duration::from_secs(1), false))
        );
        assert_eq!(
            busy_wait(&busy(Some(0), false), Duration::from_secs(10)),
            Some((Duration::from_secs(1), false))
        );
        // Unnamed alone: the doubling pause, used.
        assert_eq!(
            busy_wait(&busy(None, true), Duration::from_secs(40)),
            Some((Duration::from_secs(40), true))
        );
        // Both: the shortest counts, and only the used one doubles next.
        assert_eq!(
            busy_wait(&busy(Some(300), true), Duration::from_secs(10)),
            Some((Duration::from_secs(10), true))
        );
        assert_eq!(
            busy_wait(&busy(Some(1), true), Duration::from_secs(10)),
            Some((Duration::from_secs(1), false))
        );
        assert_eq!(
            busy_wait(&busy(Some(30), true), Duration::from_secs(30)),
            Some((Duration::from_secs(30), true))
        );
        // Nothing waits at all: no wait.
        assert_eq!(busy_wait(&busy(None, false), Duration::from_secs(10)), None);
        // The doubling saturates at the whole budget, however long it runs.
        assert_eq!(secs(next_unnamed(Duration::from_secs(10))), 20);
        assert_eq!(secs(next_unnamed(Duration::from_secs(200))), 300);
        assert_eq!(secs(next_unnamed(Duration::from_secs(300))), 300);
        let mut unnamed = Duration::from_secs(10);
        for _ in 0..1_000 {
            unnamed = next_unnamed(unnamed);
        }
        assert_eq!(unnamed, Duration::from_secs(300), "capped, never panics");
    }

    /// The full answer table: every row states its rule.
    #[test]
    fn test_answer_loop_table_states_its_rule_on_every_row() {
        use crate::budget::AdmitFail;
        use crate::routes::{CandidateOutcome, answer_loop};
        let now = Instant::now();
        let limit = |provider: &str, fail: AdmitFail| CandidateOutcome::LimitReached {
            provider: provider.to_string(),
            model: "m".to_string(),
            fail,
        };
        let failed = |provider: &str, status: u16, text: &str| CandidateOutcome::Failed {
            provider: provider.to_string(),
            model: "m".to_string(),
            status,
            text: text.to_string(),
            text_zh: text.to_string(),
        };
        let cooling = |provider: &str, secs: u64| CandidateOutcome::Cooling {
            provider: provider.to_string(),
            model: "m".to_string(),
            until: now + Duration::from_secs(secs),
            busy: false,
            after: String::new(),
            after_zh: String::new(),
        };
        let busy = |provider: &str, secs: u64| CandidateOutcome::Busy {
            provider: provider.to_string(),
            model: "m".to_string(),
            status: 429,
            text: "slow down".to_string(),
            text_zh: "slow down".to_string(),
            until: now + Duration::from_secs(secs),
        };
        let held = |provider: &str, secs: u64| CandidateOutcome::Cooling {
            provider: provider.to_string(),
            model: "m".to_string(),
            until: now + Duration::from_secs(secs),
            busy: true,
            after: String::new(),
            after_zh: String::new(),
        };
        let unusable = |provider: &str, reason: &str| CandidateOutcome::NotUsable {
            provider: provider.to_string(),
            model: "m".to_string(),
            reason: reason.to_string(),
        };
        let spent = |provider: &str, status: u16, text: &str| CandidateOutcome::Spent {
            provider: provider.to_string(),
            model: "m".to_string(),
            status,
            text: text.to_string(),
            text_zh: text.to_string(),
        };
        let turn = AdmitFail::Turn { limit: 100 };
        let provider_day = AdmitFail::ProviderDay {
            provider: "p0".to_string(),
            limit: 2000,
        };
        struct Row {
            rule: &'static str,
            outcomes: Vec<CandidateOutcome>,
            refused: bool,
            retry: Option<u64>,
            busy: Option<&'static str>,
            names: &'static [&'static str],
        }
        let rows = [
            Row {
                rule: "empty: no candidate was ever touched",
                outcomes: vec![],
                refused: false,
                retry: None,
                busy: None,
                names: &["No upstream", "was tried"],
            },
            Row {
                rule: "all-limit: one limit is the 403",
                outcomes: vec![limit("p0", turn.clone())],
                refused: true,
                retry: None,
                busy: None,
                names: &["turn's token limit (100)", "turn-tokens"],
            },
            Row {
                rule: "all-limit: every entry out by a provider day",
                outcomes: vec![
                    limit("p0", provider_day.clone()),
                    limit(
                        "p1",
                        AdmitFail::ProviderDay {
                            provider: "p1".to_string(),
                            limit: 3000,
                        },
                    ),
                ],
                refused: true,
                retry: None,
                busy: None,
                names: &["provider p0", "(2000)", "route-limits --route p0", "上限"],
            },
            Row {
                rule: "mixed: a limit beside a failure is a 502",
                outcomes: vec![limit("p0", provider_day.clone()), failed("p1", 500, "boom")],
                refused: false,
                retry: None,
                busy: None,
                names: &[
                    "All upstream",
                    "p0/m out by limit",
                    "p1/m failed with status 500",
                    "boom",
                ],
            },
            Row {
                rule: "mixed: an empty failure text is still a failure",
                outcomes: vec![limit("p0", provider_day.clone()), failed("p1", 500, "")],
                refused: false,
                retry: None,
                busy: None,
                names: &["p1/m failed with status 500 and no error text"],
            },
            Row {
                rule: "mixed: a limit beside a cooling entry is a 502 with Retry-After",
                outcomes: vec![limit("p0", provider_day.clone()), cooling("p1", 30)],
                refused: false,
                retry: Some(30),
                busy: None,
                names: &["p0/m out by limit", "p1/m cooling, retry in 30s"],
            },
            Row {
                rule: "cooling: Retry-After is the earliest",
                outcomes: vec![cooling("p0", 30), cooling("p1", 10)],
                refused: false,
                retry: Some(10),
                busy: None,
                names: &["p0/m cooling", "p1/m cooling"],
            },
            Row {
                rule: "cooling: a lone cooling entry is a 502",
                outcomes: vec![cooling("p0", 5)],
                refused: false,
                retry: Some(5),
                busy: None,
                names: &["All upstream", "p0/m cooling, retry in 5s"],
            },
            Row {
                rule: "failed: a lone 307 is a 502",
                outcomes: vec![failed("p0", 307, "")],
                refused: false,
                retry: None,
                busy: None,
                names: &["p0/m failed with status 307"],
            },
            Row {
                rule: "failed: status 0 means no status ever arrived",
                outcomes: vec![failed("p0", 0, "connection refused")],
                refused: false,
                retry: None,
                busy: None,
                names: &["p0/m failed with status 0", "connection refused"],
            },
            Row {
                rule: "not-usable: an unusable candidate is a 502",
                outcomes: vec![unusable(
                    "p0",
                    "request cannot be translated for it: bad field",
                )],
                refused: false,
                retry: None,
                busy: None,
                names: &["p0/m not usable", "cannot be translated"],
            },
            Row {
                rule: "mixed: every candidate is named with its why",
                outcomes: vec![
                    limit("p0", turn.clone()),
                    failed("p1", 429, "slow down"),
                    cooling("p2", 12),
                    unusable("p3", "disabled by operator"),
                ],
                refused: false,
                retry: Some(12),
                busy: None,
                names: &[
                    "p0/m out by limit",
                    "p1/m failed with status 429: slow down",
                    "p2/m cooling, retry in 12s",
                    "p3/m not usable: disabled by operator",
                ],
            },
            Row {
                rule: "busy: every entry waits for its rate limit",
                outcomes: vec![busy("p0", 30), held("p1", 12)],
                refused: false,
                retry: Some(12),
                busy: Some(""),
                names: &[
                    "p0/m is busy (status 429: slow down), retry in 30s",
                    "p1/m cooling",
                ],
            },
            Row {
                rule: "busy: one entry comes back, the others are named beside it",
                outcomes: vec![
                    failed("p0", 404, "no such model"),
                    limit("p1", turn.clone()),
                    busy("p2", 7),
                ],
                refused: false,
                retry: Some(7),
                busy: Some("p0/m failed with status 404: no such model; p1/m out by limit"),
                names: &["p0/m failed with status 404", "p2/m is busy"],
            },
            Row {
                rule: "spent: a spent account ends its entry with its own sentence",
                outcomes: vec![spent("p0", 402, "quota spent")],
                refused: false,
                retry: None,
                busy: None,
                names: &[
                    "p0/m account spent (status 402: quota spent)",
                    "add credit to the account or store a new key",
                    "wefton api-route set --provider p0",
                    "then ask again",
                ],
            },
            Row {
                rule: "spent: beside a busy entry it joins the others, never the wait",
                outcomes: vec![spent("p0", 429, "insufficient_quota"), busy("p1", 7)],
                refused: false,
                retry: Some(7),
                busy: Some("p0/m account spent (status 429: insufficient_quota)"),
                names: &["p0/m account spent", "p1/m is busy"],
            },
        ];
        assert!(!rows.is_empty());
        for row in &rows {
            let answer = answer_loop(&row.outcomes, "chat completions", "route", now, None);
            assert_eq!(answer.refused.is_some(), row.refused, "rule {}", row.rule);
            assert_eq!(answer.retry_after_secs, row.retry, "rule {}", row.rule);
            match (answer.busy.as_ref().map(|(en, _)| en.as_str()), row.busy) {
                (None, None) => {}
                (Some(others), Some("")) => assert_eq!(others, "", "rule {}", row.rule),
                (Some(others), Some(wanted)) => {
                    assert!(others.starts_with(wanted), "rule {}: {others}", row.rule);
                }
                (seen, wanted) => panic!("rule {}: {seen:?}, not {wanted:?}", row.rule),
            }
            for name in row.names {
                assert!(
                    answer.message_en.contains(name),
                    "rule {}: {name:?} missing from {:?}",
                    row.rule,
                    answer.message_en
                );
            }
        }
        // The refusal carries the raising command in both languages.
        let answer = answer_loop(
            &[limit("p0", provider_day.clone())],
            "chat completions",
            "route",
            now,
            None,
        );
        assert!(answer.refused.is_some());
        assert!(
            answer.message_en.contains("token_limit_reached")
                || answer.message_en.contains("limit reached")
        );
        assert!(answer.message_zh.contains("上限"));
        // A mixed answer without limits keeps the plain Chinese refusal.
        let answer = answer_loop(
            &[failed("p0", 503, "down")],
            "chat completions",
            "route",
            now,
            None,
        );
        assert_eq!(answer.message_zh, ALL_UPSTREAMS_FAILED_ZH_TW);
        // A pinned follow-up keeps its lead sentence and still names
        // every candidate; a pinned all-limit refusal stays a 403.
        let answer = answer_loop(
            &[failed("p0", 500, "boom")],
            "responses",
            "route",
            now,
            Some(("resp_1", "p0")),
        );
        assert!(answer.refused.is_none());
        assert!(
            answer.message_en.contains("holds the state for 'resp_1'"),
            "{}",
            answer.message_en
        );
        assert!(
            answer.message_en.contains("Last error (500): boom"),
            "{}",
            answer.message_en
        );
        assert!(
            answer.message_en.contains("p0/m failed with status 500"),
            "{}",
            answer.message_en
        );
        let answer = answer_loop(
            &[limit("p0", turn.clone())],
            "responses",
            "route",
            now,
            Some(("resp_1", "p0")),
        );
        assert!(answer.refused.is_some());
    }

    /// The wait's `others` come in both languages, each capped: a route with
    /// many entries must not grow the turn reason without end.
    #[test]
    fn test_answer_loop_others_are_bilingual_and_capped() {
        use crate::routes::{CandidateOutcome, answer_loop};
        let now = Instant::now();
        let failed = CandidateOutcome::Failed {
            provider: "p0".to_string(),
            model: "m".to_string(),
            status: 500,
            text: "the provider had an internal server error; ask again later".to_string(),
            text_zh: "供應商發生內部伺服器錯誤；請稍後再試".to_string(),
        };
        let busy = CandidateOutcome::Busy {
            provider: "p1".to_string(),
            model: "m".to_string(),
            status: 429,
            text: "slow".to_string(),
            text_zh: "slow".to_string(),
            until: now + Duration::from_secs(7),
        };
        let answer = answer_loop(
            &[failed.clone(), busy],
            "chat completions",
            "route",
            now,
            None,
        );
        let (others, others_zh) = answer.busy.unwrap();
        assert!(others.contains("p0/m failed with status 500"), "{others}");
        assert!(
            others_zh.contains("p0/m 失敗，狀態 500：供應商發生內部伺服器錯誤"),
            "{others_zh}"
        );
        let many = vec![failed; 100];
        let answer = answer_loop(
            &many
                .iter()
                .cloned()
                .chain([CandidateOutcome::Busy {
                    provider: "p9".to_string(),
                    model: "m".to_string(),
                    status: 429,
                    text: String::new(),
                    text_zh: String::new(),
                    until: now + Duration::from_secs(7),
                }])
                .collect::<Vec<_>>(),
            "chat completions",
            "route",
            now,
            None,
        );
        let (others, others_zh) = answer.busy.unwrap();
        assert!(others.chars().count() <= 2001, "{}", others.len());
        assert!(others_zh.chars().count() <= 2001, "{}", others_zh.len());
        assert!(others.ends_with('…'), "{others}");
        assert!(others_zh.ends_with('…'), "{others_zh}");
    }

    #[test]
    fn test_anthropic_error_shape() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let res = anthropic_error_response("boom", "server_error", StatusCode::BAD_GATEWAY);
            let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v["type"], "error");
            assert_eq!(v["error"]["type"], "api_error");
            assert_eq!(v["error"]["message"], "boom");
        });
    }

    fn keyed_test_provider(name: &str, key: &str) -> ProviderState {
        let mut provider = order_test_provider(name);
        provider.api_key = key.to_string().into();
        provider
    }

    fn next_random(rng: &mut u64) -> u64 {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        *rng
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        needle.is_empty()
            || haystack
                .windows(needle.len())
                .any(|window| window == needle)
    }

    /// A random character boundary of `s` at or after `floor`.
    fn char_boundary_near(s: &str, r: u64, floor: usize) -> usize {
        let mut bounds: Vec<usize> = s
            .char_indices()
            .map(|(i, _)| i)
            .filter(|&i| i >= floor)
            .collect();
        bounds.push(s.len());
        bounds[r as usize % bounds.len()]
    }

    /// Hundreds of random texts (code words, Chinese, emoji, long lines)
    /// cut at every byte: with no key inside, the masking changes nothing,
    /// byte for byte.
    #[test]
    fn test_masking_random_texts_cut_at_every_byte_are_identical() {
        let providers = vec![
            keyed_test_provider("a", "sk-test-key-Alpha-1999"),
            keyed_test_provider("b", "BETA-xyz-789-secret"),
        ];
        let parts: &[&str] = &[
            "let token = \"abc\"; ",
            "password = \"hunter2\"; ",
            "secret = \"s\"; api_key = \"k\"; ",
            "authorization: Bearer none; ",
            "繁體中文測試文字；",
            "emoji 🎉🦀🚀 mixed; ",
            "plain words without anything special; ",
            "{\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}; ",
            "data: [DONE]\n\n",
            "aaaaaaaabbbbbbbbccccccccddddddddeeeeeeeeffffffff",
            "\n",
            "x",
        ];
        let mut rng: u64 = 0x5eed_c0de;
        for round in 0..300 {
            let mut text = Vec::new();
            for _ in 0..=next_random(&mut rng) % 6 {
                text.extend_from_slice(
                    parts[next_random(&mut rng) as usize % parts.len()].as_bytes(),
                );
            }
            if round % 10 == 0 {
                text.extend_from_slice(&vec![b'y'; 4000]);
            }
            for key in ["sk-test-key-Alpha-1999", "BETA-xyz-789-secret"] {
                assert!(
                    !contains_bytes(&text, key.as_bytes()),
                    "round={round}: test text holds a key"
                );
            }
            for cut in 0..=text.len() {
                let mut masking = Masking::new(&providers);
                let mut out = masking.feed(&text[..cut]);
                out.extend_from_slice(&masking.feed(&text[cut..]));
                out.extend_from_slice(&masking.finish());
                assert_eq!(out, text, "round={round} cut={cut}");
            }
        }
    }

    /// The same texts with a key inside, cut at every byte: no key byte
    /// reaches the output, and every other byte is unchanged.
    #[test]
    fn test_masking_key_inside_cut_at_every_byte_masks_only_the_key() {
        let keys = ["sk-test-key-Alpha-1999", "BETA-xyz-789-secret"];
        let providers = vec![
            keyed_test_provider("a", keys[0]),
            keyed_test_provider("b", keys[1]),
        ];
        let parts: &[&str] = &[
            "let token = \"abc\"; ",
            "password = \"hunter2\"; ",
            "繁體中文測試；",
            "emoji 🎉 mixed; ",
            "plain words; ",
            "{\"delta\":{\"content\":\"hi\"}}; ",
            "data: [DONE]\n\n",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ];
        let mut rng: u64 = 0xc0de_5eed;
        for round in 0..200 {
            let mut text_str = String::new();
            for _ in 0..=next_random(&mut rng) % 5 {
                text_str.push_str(parts[next_random(&mut rng) as usize % parts.len()]);
            }
            // One key per round, at a random character boundary (never
            // inside the other key: the oracle below replaces
            // sequentially). The cuts below still range over every byte.
            let key = keys[round % keys.len()];
            let at = char_boundary_near(&text_str, next_random(&mut rng), 0);
            text_str.insert_str(at, key);
            if round % 3 == 0 {
                let other = keys[(round + 1) % keys.len()];
                let at2 = char_boundary_near(&text_str, next_random(&mut rng), at + key.len());
                text_str.insert_str(at2, other);
            }
            let text = text_str.as_bytes().to_vec();
            let expected = text_str.replace(keys[0], "***").replace(keys[1], "***");
            for cut in 0..=text.len() {
                let mut masking = Masking::new(&providers);
                let mut out = masking.feed(&text[..cut]);
                out.extend_from_slice(&masking.feed(&text[cut..]));
                out.extend_from_slice(&masking.finish());
                assert_eq!(out, expected.as_bytes(), "round={round} cut={cut}");
                for key in keys {
                    assert!(
                        !contains_bytes(&out, key.as_bytes()),
                        "round={round} cut={cut}: key leaked"
                    );
                }
            }
        }
    }

    fn order_test_provider(name: &str) -> ProviderState {
        ProviderState {
            name: name.to_string(),
            base_url: reqwest::Url::parse("http://127.0.0.1:9/v1/").unwrap(),
            api_key: "test-key".to_string().into(),
            models: vec!["m".to_string()],
            upstream_timeout_secs: None,
            cost_per_mtok: None,
            api: ApiFormat::Openai,
            compat_supports_store: true,
            health_sink: std::sync::Mutex::new(None),
            tuning: Default::default(),
            circuit: Arc::new(tokio::sync::RwLock::new(CircuitState::Closed)),
            consecutive_failures: Arc::new(tokio::sync::RwLock::new(0)),
            rate_limited_until: Arc::new(tokio::sync::RwLock::new(None)),
            last_attempt_time: Arc::new(tokio::sync::RwLock::new(None)),
            probe_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            probe_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            manual_disabled: std::sync::atomic::AtomicBool::new(false),
            requests: std::sync::atomic::AtomicU64::new(0),
            successes: std::sync::atomic::AtomicU64::new(0),
            tokens_input: std::sync::atomic::AtomicU64::new(0),
            tokens_output: std::sync::atomic::AtomicU64::new(0),
            model_stats: Arc::new(ModelStats::default()),
            model_health: Default::default(),
        }
    }

    #[test]
    fn test_same_source_first_grouping_is_stable() {
        let a1 = order_test_provider("a");
        let b = order_test_provider("b");
        let a2 = order_test_provider("a");
        fn candidate<'a>(p: &'a ProviderState, model: &str) -> RouteCandidate<'a> {
            RouteCandidate {
                provider: p,
                model: model.to_string(),
                priority: None,
                weight: None,
            }
        }
        let mut ordered = vec![
            candidate(&a1, "m1"),
            candidate(&b, "m3"),
            candidate(&a2, "m2"),
        ];
        order_same_source_first(&mut ordered);
        let names: Vec<(&str, &str)> = ordered
            .iter()
            .map(|c| (c.provider.name.as_str(), c.model.as_str()))
            .collect();
        assert_eq!(names, [("a", "m1"), ("a", "m2"), ("b", "m3")]);

        let mut single = vec![candidate(&b, "m3")];
        order_same_source_first(&mut single);
        assert_eq!(single.len(), 1);
    }

    #[test]
    fn test_served_summary_names_upstream_without_key_material() {
        let direct = served_summary("groq", "openai/gpt-oss-20b", None, 0);
        assert_eq!(direct, "provider 'groq' model 'openai/gpt-oss-20b' direct");
        let translated = served_summary(
            "claude-stub",
            "claude-haiku-5-5",
            Some((ApiFormat::Anthropic, ApiFormat::Openai)),
            3,
        );
        assert_eq!(
            translated,
            "provider 'claude-stub' model 'claude-haiku-5-5' translated anthropic->openai dropped_fields 3"
        );
        // The summary takes no key input, so none of these shapes can leak
        // one; the assertion pins the exact vocabulary instead.
        for summary in [&direct, &translated] {
            assert!(!summary.contains("Bearer"));
            assert!(!summary.contains("api_key"));
            assert!(!summary.contains("sk-"));
        }
    }

    #[test]
    fn test_remaining_timeout_shares_one_deadline() {
        let future = Instant::now() + Duration::from_secs(60);
        let capped = remaining_timeout(future, Some(5), 60).unwrap();
        assert_eq!(capped, Duration::from_secs(5));
        let uncapped = remaining_timeout(future, None, 60).unwrap();
        assert!(uncapped <= Duration::from_secs(60));
        assert!(uncapped > Duration::from_secs(59));

        let past = Instant::now() - Duration::from_secs(1);
        assert_eq!(remaining_timeout(past, None, 60), None);
        assert_eq!(remaining_timeout(past, Some(5), 60), None);

        let provider = order_test_provider("a");
        let candidate = RouteCandidate {
            provider: &provider,
            model: "m".to_string(),
            priority: None,
            weight: None,
        };
        assert_eq!(attempt_budget_secs(&[candidate], 7), 7);
        assert_eq!(attempt_budget_secs(&[], 7), 7);
    }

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

    #[test]
    fn test_no_eligible_refusal_is_bilingual_with_stable_code() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let res = no_eligible_upstream_response(
                ApiFormat::Openai,
                NO_ELIGIBLE_UPSTREAM_EN,
                NO_ELIGIBLE_UPSTREAM_ZH_TW,
                StatusCode::BAD_GATEWAY,
            );
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
            let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v["error"]["reason"], NO_ELIGIBLE_UPSTREAM_REASON);
            assert_eq!(v["error"]["message"], NO_ELIGIBLE_UPSTREAM_EN);
            assert_eq!(v["error"]["message_zh_tw"], NO_ELIGIBLE_UPSTREAM_ZH_TW);
            let zh = v["error"]["message_zh_tw"].as_str().unwrap();
            assert!(!zh.bytes().any(|b| b.is_ascii_alphabetic()));

            let res = no_eligible_upstream_response(
                ApiFormat::Anthropic,
                "All upstream messages providers failed or are rate-limited",
                ALL_UPSTREAMS_FAILED_ZH_TW,
                StatusCode::BAD_GATEWAY,
            );
            assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
            let bytes = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v["type"], "error");
            assert_eq!(v["error"]["reason"], NO_ELIGIBLE_UPSTREAM_REASON);
            assert_eq!(v["error"]["type"], "api_error");
            let zh = v["error"]["message_zh_tw"].as_str().unwrap();
            assert_eq!(zh, ALL_UPSTREAMS_FAILED_ZH_TW);
            assert!(!zh.bytes().any(|b| b.is_ascii_alphabetic()));
        });
    }

    #[test]
    fn test_sse_scanner_captures_openai_chunk_usage() {
        let mut scan = SseUsageScanner::default();
        scan.feed(b"data: {\"id\":\"c\",\"choices\":[{\"delta\":{}}]}\n\n");
        assert_eq!(
            (scan.usage.input, scan.usage.output),
            (USAGE_MISSING, USAGE_MISSING)
        );
        scan.feed(
            b"data: {\"id\":\"c\",\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":6}}\n\n",
        );
        assert_eq!((scan.usage.input, scan.usage.output), (8, 6));
    }

    #[test]
    fn test_sse_scanner_oversized_event_keeps_complete_usage_and_reports_skip() {
        let mut scan = SseUsageScanner::default();
        // A usage event split over chunks, overgrowing the buffer
        // without its closing blank line: what was read is looked at
        // first, and the complete usage object in it counts.
        let usage_line =
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\n";
        let padding = format!("data: {}", "p".repeat(MAX_SSE_PENDING_BYTES));
        for piece in usage_line
            .chunks(7)
            .chain(padding.as_bytes().chunks(65_537))
        {
            scan.feed(piece);
        }
        assert!(scan.skipped, "the drop must never be silent");
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
        // The rest of the stream still scans: the terminal event ends
        // it, and the recovered usage is kept, not clobbered.
        scan.feed(b"\n\ndata: [DONE]\n\n");
        assert!(scan.terminal);
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
    }

    #[test]
    fn test_sse_scanner_unparsable_event_still_counts_line_usage() {
        let mut scan = SseUsageScanner::default();
        // One event whose lines do not read as one object: the complete
        // usage object on the first line still counts.
        scan.feed(
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"output_tokens\":42}}\ndata: not-json{{{trailing\n\n",
        );
        assert!(!scan.skipped);
        assert_eq!((scan.usage.input, scan.usage.output), (7, 42));
        assert!(!scan.terminal);
    }

    #[test]
    fn test_sse_scanner_oversized_event_without_usage_stays_unknown() {
        let mut scan = SseUsageScanner::default();
        let padding = format!("data: {}", "q".repeat(MAX_SSE_PENDING_BYTES + 8));
        scan.feed(padding.as_bytes());
        assert!(scan.skipped, "the drop must never be silent");
        assert_eq!(
            (scan.usage.input, scan.usage.output),
            (USAGE_MISSING, USAGE_MISSING)
        );
        // No terminal event arrived whole: an unfinished event proves
        // no ending.
        assert!(!scan.terminal);
    }
}

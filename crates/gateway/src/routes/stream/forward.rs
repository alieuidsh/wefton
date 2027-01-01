#[allow(clippy::too_many_arguments)]
pub(super) fn stream_upstream_body(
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

{
    let status_code = res.status().as_u16();
    let upstream_headers = res.headers().clone();
    if let Some(attempt) = &attempt {
        attempt.status(status_code);
    }

    if spec.streaming
        && is_streaming
        && upstream_headers
            .get("content-length")
            .is_some_and(|v| v.as_bytes() == b"0")
    {
        // An explicitly empty 200 stream is not a usable reply
        // (same rule as the buffered empty body below): fail
        // over instead of streaming a truncated body.
        warn!(
            request_id = %request_id,
            "{} request upstream {} returned 200 with an explicitly empty stream; failing over",
            spec.operation,
            selected.name,
        );
        // An explicitly empty stream is unreadable: it
        // lacks its terminal event, so the whole
        // reservation stays.
        if let Some(attempt) = &attempt {
            attempt.complete();
            attempt.unreadable();
        }
        outcomes.push(CandidateOutcome::failed_ours(
            selected.name.clone(),
            target_model.clone(),
            status_code,
            format!("upstream {} returned an empty body", selected.name),
        ));
        let target_provider_state = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .unwrap();
        strategy
            .feedback_entry(
                target_provider_state,
                &target_model,
                claim,
                Outcome::ModelError,
                None,
            )
            .await;
        continue;
    }

    if spec.streaming && is_streaming {
        if let Some(budget) = &budget {
            budget.set_answered();
        }
        info!(
            request_id = %request_id,
            "{} stream served by {}",
            spec.operation,
            served_summary(
                &selected.name,
                &target_model,
                need_translate.then_some((upstream_api, spec.api)),
                request_dropped,
            ),
        );
        // The worker owns the probe claims from here: disarm the
        // attempt guard so its drop cannot release them early,
        // and let the worker release at stream end.
        probe_guard.disarm();
        return stream_upstream_body(
            res,
            upstream_headers,
            status_code,
            app_state.clone(),
            selected.name.clone(),
            claim,
            spec.operation,
            route_name.clone(),
            target_model,
            request_id.clone(),
            start_time,
            attempt_start,
            deadline,
            attempts,
            upstream_api,
            spec.api,
            include_usage,
            request_dropped,
            turn_tag.clone(),
            session_key(&app_state, &headers, &payload),
            attempt,
        )
        .into_response();
    }

    // Read through the stream so a cut keeps what arrived:
    // what was read is looked at first, and a complete usage
    // object in it counts. The request timeout still bounds
    // this read: reqwest wraps the body stream in it.
    let mut body_buf = Vec::new();
    let mut body_stream = res.bytes_stream();
    let mut body_error: Option<reqwest::Error> = None;
    while let Some(item) = body_stream.next().await {
        match item {
            Ok(chunk) => body_buf.extend_from_slice(&chunk),
            Err(e) => {
                body_error = Some(e);
                break;
            }
        }
    }
    let res_body = Bytes::from(body_buf);
    if let Some(e) = body_error {
        warn!(
            request_id = %request_id,
            "Failed to read success response body from {}: {}",
            selected.name,
            scrub(&cause(&e), &app_state.providers)
        );
        // What was read is looked at first: a complete usage
        // object in the partial body counts; anything else
        // stays Unknown. Every byte counts, but no complete
        // is recorded: a cut keeps the whole reservation
        // unless a report was seen.
        if let Some(attempt) = &attempt {
            attempt.answer_bytes(res_body.len() as u64);
            if let Some(seen) = serde_json::from_slice::<Value>(&res_body)
                .ok()
                .map(|parsed| parse_usage(&parsed, upstream_api))
                .as_ref()
                .and_then(recorded_usage)
            {
                attempt.usage(seen);
            }
        }
        // The body broke on THIS attempt: attribute the
        // failure to the current provider and its own read
        // error, never to an earlier attempt's status.
        outcomes.push(CandidateOutcome::failed_ours(
            selected.name.clone(),
            target_model.clone(),
            status_code,
            scrub(
                &format!(
                    "upstream {} response body could not be read: {}",
                    selected.name,
                    cause(&e)
                ),
                &app_state.providers,
            ),
        ));
        let target_provider_state = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .unwrap();
        strategy
            .feedback_entry(
                target_provider_state,
                &target_model,
                claim,
                Outcome::ModelError,
                None,
            )
            .await;
        continue;
    }

    // A 200 with an empty body is
    // not a usable reply (seen from Groq at tiny max_tokens);
    // fail over to the next upstream instead of passing the
    // empty body to the client.
    if is_empty_body(&res_body) {
        warn!(
            request_id = %request_id,
            "{} request upstream {} returned 200 with an empty body; failing over",
            spec.operation,
            selected.name,
        );
        // An empty body is unreadable: nothing to read,
        // so the whole reservation stays.
        if let Some(attempt) = &attempt {
            attempt.complete();
            attempt.unreadable();
        }
        outcomes.push(CandidateOutcome::failed_ours(
            selected.name.clone(),
            target_model.clone(),
            status_code,
            format!("upstream {} returned an empty body", selected.name),
        ));
        let target_provider_state = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .unwrap();
        strategy
            .feedback_entry(
                target_provider_state,
                &target_model,
                claim,
                Outcome::ModelError,
                None,
            )
            .await;
        continue;
    }

    let res_body_len = res_body.len() as u64;
    let parsed_body = serde_json::from_slice::<Value>(&res_body).ok();
    // The shared bounded usage core is the single production
    // reader of response usage: the per-turn record below takes
    // exactly what it parsed (declining the body when it is
    // oversized or carries no usage), while proxy accounting
    // falls back to the direct parse when the core declines so
    // process-wide counters keep their historical totals.
    let turn_usage = parsed_body
        .as_ref()
        .and_then(|v| parse_gateway_usage_for_turn(v, upstream_api));
    let usage = turn_usage
        .as_ref()
        .map(|turn| Usage {
            input: turn.input.unwrap_or(USAGE_MISSING),
            output: turn.output.unwrap_or(USAGE_MISSING),
            cached: turn.cache_read.unwrap_or(USAGE_MISSING),
            cache_creation: turn.cache_write.unwrap_or(USAGE_MISSING),
            ..Usage::default()
        })
        .or_else(|| parsed_body.as_ref().map(|v| parse_usage(v, upstream_api)))
        .unwrap_or_default();
    // The books see the full body at any size: every byte and
    // every usage report is a fact, also on an answer that is
    // refused or cannot be translated afterwards.
    if let Some(attempt) = &attempt {
        attempt.answer_bytes(res_body_len);
        attempt.complete();
        if let Some(seen) = parsed_body
            .as_ref()
            .map(|v| parse_usage(v, upstream_api))
            .as_ref()
            .and_then(recorded_usage)
        {
            attempt.usage(seen);
        }
    }
    // A 200 that is no answer of the upstream's API is handled
    // as a refusal with the body's own fault: only the fault
    // goes on, never the body. A fault the client owns is
    // served at once in the client's form; anything else tries
    // the next entry, like every refusal.
    let body_is_answer = parsed_body
        .as_ref()
        .is_some_and(|parsed| is_answer_body(body_shape(spec, upstream_api), parsed));
    if !body_is_answer {
        warn!(
            request_id = %request_id,
            "{} request upstream {} returned 200 with no answer; treating it as a refusal",
            spec.operation,
            selected.name,
        );
        let fault =
            ProviderFault::of_frame(&String::from_utf8_lossy(&res_body), &target_model);
        let fault_status = fault.status();
        if decide(fault_status, &fault) == Decision::Passthrough {
            strategy.release_probes(candidates[entry].provider, &target_model, claim);
            app_state.request_log.record(RequestRecord {
                ts_ms: unix_millis(),
                endpoint: spec.operation.to_string(),
                route: route_name.clone(),
                model: target_model.clone(),
                provider: selected.name.clone(),
                status: fault_status,
                attempts,
                latency_ms: start_time.elapsed().as_millis() as u64,
                ttft_ms: None,
                streamed: false,
                error: Some(fault.sentence_en()),
                request_id: request_id.clone(),
                usage_input: None,
                usage_output: None,
                usage_cache_read: None,
                usage_cache_write: None,
                turn_tag: turn_tag.clone(),
            });
            // Only the fault goes on, in the client's form, with
            // the status the body itself names: no word of it.
            let own = match spec.api {
                ApiFormat::Openai => fault.openai(),
                ApiFormat::Anthropic => fault.anthropic(),
            };
            let client_body = Bytes::from(own.to_string());
            let client_body = scrub_bytes(&client_body, &app_state.providers);
            let mut response = Response::new(Body::from(client_body));
            *response.status_mut() =
                StatusCode::from_u16(fault_status).unwrap_or(StatusCode::BAD_REQUEST);
            copy_response_headers(
                &upstream_headers,
                response.headers_mut(),
                &app_state.providers,
            );
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            return response;
        }

        let target_provider_state = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .unwrap();
        let Decision::Failover(outcome) = decide(fault_status, &fault) else {
            unreachable!("passthrough was handled above")
        };
        if let Some(attempt) = &attempt {
            attempt.unreadable();
        }
        let retry_after = extract_retry_after(&upstream_headers);
        strategy
            .feedback_entry(
                target_provider_state,
                &target_model,
                claim,
                outcome,
                retry_after,
            )
            .await;
        let (provider, model) = (selected.name.clone(), target_model.clone());
        outcomes.push(if outcome == Outcome::RateLimited {
            if let Some(budget) = &budget {
                budget.rate_limited(&provider, &model, retry_after.is_some());
            }
            let until = match skipped_outcome(target_provider_state, &model).await {
                CandidateOutcome::Cooling { until, .. } => until,
                _ => Instant::now(),
            };
            CandidateOutcome::busy_fault(provider, model, &fault, until)
        } else if outcome == Outcome::Spent {
            CandidateOutcome::spent_fault(provider, model, &fault)
        } else {
            CandidateOutcome::failed_fault(provider, model, &fault)
        });
        continue;
    }
    // Translate the upstream-shaped response back
    // to the client format. Garbage from this upstream fails
    // over; same-format bodies still pass through untouched.
    let mut response_dropped = 0u64;
    let client_body = if need_translate {
        let parsed = match parsed_body.as_ref() {
            Some(parsed) => parsed,
            None => {
                warn!(
                    request_id = %request_id,
                    "{} request upstream {} returned invalid JSON; failing over",
                    spec.operation,
                    selected.name,
                );
                // Garbage after the provider had the request:
                // complete but not readable keeps the whole
                // reservation.
                if let Some(attempt) = &attempt {
                    attempt.unreadable();
                }
                outcomes.push(CandidateOutcome::failed_ours(
                    selected.name.clone(),
                    target_model.clone(),
                    status_code,
                    format!("upstream {} returned invalid JSON", selected.name),
                ));
                let target_provider_state = app_state
                    .providers
                    .iter()
                    .find(|p| p.name == selected.name)
                    .unwrap();
                strategy
                    .feedback_entry(
                        target_provider_state,
                        &target_model,
                        claim,
                        Outcome::ModelError,
                        None,
                    )
                    .await;
                continue;
            }
        };
        match translate_response(parsed, upstream_api, spec.api) {
            Ok(translated) => {
                response_dropped = translated.dropped_fields;
                Bytes::from(serde_json::to_vec(&translated.value).unwrap())
            }
            Err(error) => {
                warn!(
                    request_id = %request_id,
                    "{} request upstream {} response cannot be translated: {}; failing over",
                    spec.operation,
                    selected.name,
                    error,
                );
                // A local translation failure belongs to this
                // attempt: never label it with an earlier
                // attempt's HTTP status. The usage recorded
                // above still wins; without a report the whole
                // reservation stays.
                if let Some(attempt) = &attempt {
                    attempt.unreadable();
                }
                outcomes.push(CandidateOutcome::failed_ours(
                    selected.name.clone(),
                    target_model.clone(),
                    status_code,
                    format!(
                        "upstream {} response cannot be translated: {}",
                        selected.name, error
                    ),
                ));
                let target_provider_state = app_state
                    .providers
                    .iter()
                    .find(|p| p.name == selected.name)
                    .unwrap();
                strategy
                    .feedback_entry(
                        target_provider_state,
                        &target_model,
                        claim,
                        Outcome::ModelError,
                        None,
                    )
                    .await;
                continue;
            }
        }
    } else {
        // Same-format bodies pass through untouched, but one
        // that cannot be read as the JSON it claims is still
        // unreadable: the whole reservation stays, and the
        // answer never counts a request.
        if parsed_body.is_none() {
            if let Some(attempt) = &attempt {
                attempt.unreadable();
            }
        }
        res_body
    };
    if spec.stateful {
        if let Some(v) = &parsed_body {
            // A bare created id belongs to the created
            // collection.
            let bare = if spec.path == "conversations" {
                StateKind::Conversation
            } else {
                StateKind::Response
            };
            for created in created_state_ids(v, bare) {
                app_state
                    .response_affinity
                    .pin(&created.kind.owner_key(&created.id), &selected.name);
            }
        }
    }
    let input_tokens = if usage.input != USAGE_MISSING {
        usage.input
    } else {
        0
    };
    let output_tokens = if usage.output != USAGE_MISSING {
        usage.output
    } else {
        0
    };
    let cached_tokens = if usage.cached != USAGE_MISSING {
        usage.cached
    } else {
        0
    };

    let target_provider_state = app_state
        .providers
        .iter()
        .find(|p| p.name == selected.name)
        .unwrap();
    strategy
        .feedback_entry(
            target_provider_state,
            &target_model,
            claim,
            Outcome::Success,
            None,
        )
        .await;

    target_provider_state
        .successes
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    target_provider_state
        .tokens_input
        .fetch_add(input_tokens, std::sync::atomic::Ordering::Relaxed);
    target_provider_state
        .tokens_output
        .fetch_add(output_tokens, std::sync::atomic::Ordering::Relaxed);
    let attempt_ms = attempt_start.elapsed().as_millis() as u64;
    let route_ms = start_time.elapsed().as_millis() as u64;
    {
        let model_counters = target_provider_state
            .model_stats
            .counters(&ModelStats::key(&selected.name, &target_model));
        if let Some(key) = session_key(&app_state, &headers, &payload).as_deref() {
            app_state.session_affinity.pin(key, &selected.name);
        }
        for counters in [&model_counters, &route_counters] {
            counters
                .successes
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            counters
                .tokens_input
                .fetch_add(input_tokens, std::sync::atomic::Ordering::Relaxed);
            counters
                .tokens_output
                .fetch_add(output_tokens, std::sync::atomic::Ordering::Relaxed);
            counters
                .cached_tokens
                .fetch_add(cached_tokens, std::sync::atomic::Ordering::Relaxed);
        }
        // Serving model learns only this attempt's latency; route
        // latency covers the whole request including failed attempts
        //
        model_counters.latency.record(attempt_ms);
        model_counters.record_ttft(attempt_ms * 1000);
        route_counters.latency.record(route_ms);
        route_counters.record_ttft(route_ms * 1000);
    }

    // This attempt's answer goes to the client. The facts
    // above (bytes, usage at any size, complete) already
    // decide the charge: the report when it came, else the
    // estimate from the bytes received.
    if let Some(attempt) = &attempt {
        attempt.served();
    }
    if let Some(budget) = &budget {
        budget.set_answered();
    }
    app_state.request_log.record(RequestRecord {
        ts_ms: unix_millis(),
        endpoint: spec.operation.to_string(),
        route: route_name.clone(),
        model: target_model.clone(),
        provider: selected.name.clone(),
        status: status_code,
        attempts,
        latency_ms: route_ms,

        ttft_ms: Some(attempt_ms),
        streamed: false,
        error: None,
        request_id: request_id.clone(),
        usage_input: turn_usage.as_ref().and_then(|turn| turn.input),
        usage_output: turn_usage.as_ref().and_then(|turn| turn.output),
        usage_cache_read: turn_usage.as_ref().and_then(|turn| turn.cache_read),
        usage_cache_write: turn_usage.as_ref().and_then(|turn| turn.cache_write),
        turn_tag: turn_tag.clone(),
    });

    info!(
        request_id = %request_id,
        "{} request served by {}",
        spec.operation,
        served_summary(
            &selected.name,
            &target_model,
            need_translate.then_some((upstream_api, spec.api)),
            request_dropped + response_dropped,
        ),
    );
    let client_body = scrub_bytes(&client_body, &app_state.providers);
    let mut response = Response::new(Body::from(client_body));
    *response.status_mut() = StatusCode::OK;
    copy_response_headers(
        &upstream_headers,
        response.headers_mut(),
        &app_state.providers,
    );
    if need_translate {
        if let Ok(value) =
            HeaderValue::from_str(&(request_dropped + response_dropped).to_string())
        {
            response.headers_mut().insert(DROPPED_FIELDS_HEADER, value);
        }
    }
    return response.into_response();
}

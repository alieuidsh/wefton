match res {
    Ok(res) if res.status().is_success() => {
        include!("success.rs")
    }
    Ok(res) => {
        let status_code = res.status().as_u16();
        warn!(
            request_id = %request_id,
            "{} request upstream {} failed with status {}",
            spec.operation,
            selected.name, status_code
        );

        let retry_after = extract_retry_after(res.headers());
        let upstream_headers = res.headers().clone();
        if let Some(attempt) = &attempt {
            attempt.status(status_code);
        }
        // A read error of an error body is not an empty body: no
        // complete is recorded, so the settle keeps the input
        // estimate instead of counting an empty refusal. What
        // arrived before the cut is kept and looked at below: a
        // complete usage object in it still counts.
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
                        "Failed to read error response body from {}: {}",
                        selected.name,
                        scrub(&cause(&e), &app_state.providers),
                    );
                    error_complete = false;
                    break;
                }
            }
        }
        let error_bytes = Bytes::from(error_buf);
        let error_text = String::from_utf8_lossy(&error_bytes);
        // The one classification of this refusal, for the client, the
        // log, and the leader's notices: only the kind goes on, never
        // a word of the body; the raw text stays in this block.
        let end = match (error_complete, error_cut) {
            (true, _) => ErrorEnd::Whole,
            (false, true) => ErrorEnd::Cut,
            (false, false) => ErrorEnd::Broken,
        };
        let fault = ProviderFault::of(
            status_code,
            &error_text,
            &target_model,
            end,
            // The route cannot hold an entry longer than this;
            // give the client the same time the router will use.
            retry_after.map(|wait| wait.as_secs().min(crate::router::MAX_BACKOFF_SECS)),
        );
        // A failed attempt's reported tokens are kept against its
        // entry at any size of the body; the request still counts
        // once, at the end.
        if let Some(attempt) = &attempt {
            attempt.answer_bytes(error_bytes.len() as u64);
            if error_complete {
                attempt.complete();
            }
            if let Some(seen) = serde_json::from_slice::<Value>(&error_bytes)
                .ok()
                .map(|parsed| parse_usage(&parsed, upstream_api))
                .as_ref()
                .and_then(recorded_usage)
            {
                attempt.usage(seen);
            }
        }
        // The one decision for every format: a form error is
        // the client's fault, never the provider's, and passes
        // back as-is with no circuit charge and no failover.
        if decide(status_code, &fault) == Decision::Passthrough {
            strategy.release_probes(candidates[entry].provider, &target_model, claim);
            app_state.request_log.record(RequestRecord {
                ts_ms: unix_millis(),
                endpoint: spec.operation.to_string(),
                route: route_name.clone(),
                model: target_model.clone(),
                provider: selected.name.clone(),
                status: status_code,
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
            // The facts above already decide the charge: a
            // complete refusal without usage costs nothing, and a
            // report on the way still wins.
            // Only the fault goes on, in the client's form, with the
            // status seen: no word of the provider's body.
            let own = match spec.api {
                ApiFormat::Openai => fault.openai(),
                ApiFormat::Anthropic => fault.anthropic(),
            };
            let client_body = Bytes::from(own.to_string());
            let client_body = scrub_bytes(&client_body, &app_state.providers);
            let mut response = Response::new(Body::from(client_body));
            *response.status_mut() =
                StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_REQUEST);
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
        // A spent account (402, like a 429 that says so) ends the
        // use of this entry, with its own sentence; then the request
        // moves on. Never waited for.
        let Decision::Failover(outcome) = decide(status_code, &fault) else {
            unreachable!("passthrough was handled above")
        };
        // The facts above already decide the charge: a complete
        // 3xx or 4xx costs nothing, a 5xx keeps the input
        // estimate, and a report on the way still wins.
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
    }
    Err(e) => {
        warn!(
            request_id = %request_id,
            "{} request upstream {} connection failed: {}",
            spec.operation,
            selected.name,
            scrub(&cause(&e), &app_state.providers)
        );
        // Never connected: take the send back, so the settle
        // finds nothing. Lost after that: sent with no status,
        // so the settle keeps the whole reservation.
        if e.is_connect() {
            if let Some(attempt) = &attempt {
                attempt.unsent();
            }
        }
        outcomes.push(CandidateOutcome::failed_ours(
            selected.name.clone(),
            target_model.clone(),
            0,
            scrub(&cause(&e), &app_state.providers),
        ));
        let target_provider_state = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .unwrap();
        let outcome = if e.is_timeout() {
            Outcome::ModelTimeout
        } else {
            Outcome::Unreachable
        };
        strategy
            .feedback_entry(target_provider_state, &target_model, claim, outcome, None)
            .await;
    }
}

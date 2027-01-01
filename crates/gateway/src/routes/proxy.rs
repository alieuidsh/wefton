use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) async fn proxy_inner(
    spec: &EndpointSpec,
    app_state: Arc<AppState>,
    request_id: String,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let turn_tag = read_turn_tag(&headers);
    let mut payload: Value = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                spec.api,
                &format!("Invalid JSON payload: {}", e),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            )
        }
    };

    // The request that goes out is built new from typed fields: for the
    // three counted formats, anything not on the format's allowed list
    // is refused by name here, in the handler, before any reservation.
    let typed = match crate::budget::RequestKind::of_path(spec.path) {
        Some(kind) => match crate::budget::TypedRequest::parse(kind, &payload) {
            Ok(typed) => Some(typed),
            Err(message) => {
                return error_response(
                    spec.api,
                    &message,
                    "invalid_request_error",
                    StatusCode::BAD_REQUEST,
                )
            }
        },
        None => None,
    };
    let budget = app_state.request_log.budget.get().cloned();
    // Provider-held context is safe only when the selected attempt has no limit.
    let hidden_context = typed.as_ref().is_some_and(|request| {
        request.kind == crate::budget::RequestKind::Responses
            && ["previous_response_id", "conversation"].iter().any(|name| {
                request
                    .fields
                    .get(*name)
                    .is_some_and(|value| !value.is_null())
            })
    });
    let input_est = body.len() as u64 / 3;

    if spec.model != ModelField::Required && !payload.is_object() {
        return error_response(
            spec.api,
            "Request body must be a JSON object",
            "invalid_request_error",
            StatusCode::BAD_REQUEST,
        );
    }
    let body_model = payload
        .get("model")
        .and_then(|m| m.as_str())
        .map(String::from);
    let header_model = || {
        headers
            .get(MODEL_HEADER)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let requested_model = match spec.model {
        ModelField::Required => match body_model {
            Some(m) => m,
            None => {
                return error_response(
                    spec.api,
                    "Missing required 'model' field",
                    "invalid_request_error",
                    StatusCode::BAD_REQUEST,
                )
            }
        },
        ModelField::Optional => body_model.or_else(header_model).unwrap_or_default(),
        ModelField::Absent => header_model().unwrap_or_default(),
    };

    let route_name = match app_state.resolve_route(&requested_model) {
        Some(route) => route.to_string(),
        None if requested_model.is_empty() => {
            return error_response(
                spec.api,
                &format!(
                    "No model for this request: name a virtual model in the {} header, \
                     or configure server.default_model",
                    MODEL_HEADER
                ),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            )
        }
        None => {
            return error_response(
                spec.api,
                &format!("Invalid or unmapped virtual model: {}", requested_model),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            )
        }
    };

    // Translated endpoints (chat, messages) serve from any-format
    // upstream; every other endpoint keeps its historical same-format
    // filter. Excluded sources are removed inside selection either way.
    let candidates = if spec.translate {
        app_state.resolve_candidates(&route_name)
    } else {
        app_state.resolve_candidates_for(&route_name, Some(spec.api))
    };
    if candidates.is_empty() {
        return empty_candidates_response(&app_state, spec, &route_name, &requested_model);
    }

    let is_streaming = payload
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    // Read from the client-shaped body: translation drops stream_options
    // (Anthropic streams always carry usage), but the Anthropic->OpenAI
    // stream translator needs the flag to know whether to emit a usage
    // chunk at all.
    let include_usage = payload
        .get("stream_options")
        .and_then(|o| o.get("include_usage"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let strategy = AdaptivePriorityStrategy {
        circuit: app_state.circuit,
    };
    let mut attempts = 0;
    let mut hidden_refused = false;
    let start_time = Instant::now();

    let mut candidates = ordered_candidates(
        &app_state,
        &route_name,
        session_key(&app_state, &headers, &payload).as_deref(),
        &candidates,
    );

    // One monotonic deadline spans selection and every attempt: slow
    // candidates share the budget instead of each spending a fresh
    // timeout (no multiples of the configured budget). Discovery
    // below is inside the budget, never before it.
    let deadline = start_time
        + Duration::from_secs(attempt_budget_secs(
            &candidates,
            app_state.upstream_timeout_secs,
        ));

    let refs = if spec.stateful {
        referenced_state_ids(&payload)
    } else {
        Vec::new()
    };
    let mut pinned = refs.iter().find_map(|r| {
        app_state
            .response_affinity
            .pinned_provider(&r.kind.owner_key(&r.id))
            .map(|provider| (r.id.clone(), provider))
    });
    if pinned.is_none() {
        if let Some(r) = refs.first() {
            let mut providers: Vec<&ProviderState> = Vec::new();
            for c in &candidates {
                if !providers.iter().any(|p| p.name == c.provider.name) {
                    providers.push(c.provider);
                }
            }
            if hidden_context {
                if let (Some(budget), Some(tp)) = (&budget, &typed) {
                    let asked = tp.output_limit.unwrap_or(crate::budget::DEFAULT_OUTPUT);
                    let allowed: std::collections::HashSet<&str> = candidates
                        .iter()
                        .filter(|c| {
                            let free = c.provider.cost_per_mtok == Some(0.0)
                                || budget.is_free(&c.provider.name, &c.model);
                            if free {
                                return true;
                            }
                            match budget.begin_attempt(
                                &c.provider.name,
                                &c.model,
                                input_est,
                                asked,
                                false,
                            ) {
                                Ok((attempt, _, limited)) => {
                                    drop(attempt);
                                    !limited
                                }
                                Err(_) => false,
                            }
                        })
                        .map(|c| c.provider.name.as_str())
                        .collect();
                    providers.retain(|p| allowed.contains(p.name.as_str()));
                    if providers.is_empty() {
                        return error_response(
                            spec.api,
                            "a token limit cannot count stored context; send the full input without previous_response_id or conversation / 用量上限無法計算儲存的上下文；請不帶 previous_response_id 或 conversation，改送完整輸入",
                            "invalid_request_error",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                }
            }
            match discover_state_owner(&app_state, r, &providers, deadline).await {
                OwnerLookup::Found(owner) => pinned = Some((r.id.clone(), owner)),
                // A confirmed-absent reference is a client error: fail
                // without a stateless upstream retry.
                OwnerLookup::Absent => {
                    return error_response(
                        spec.api,
                        &format!("No configured provider holds '{}'", r.id),
                        "invalid_request_error",
                        StatusCode::NOT_FOUND,
                    )
                }
                // A failed owner lookup never authorizes a stateless
                // retry: fail closed with no follow-up POST.
                OwnerLookup::Unavailable => {
                    if launch_shutting_down(&app_state) {
                        return shutdown_response(spec.api);
                    }
                    return no_eligible_upstream_response(
                        spec.api,
                        NO_ELIGIBLE_UPSTREAM_EN,
                        NO_ELIGIBLE_UPSTREAM_ZH_TW,
                        StatusCode::BAD_GATEWAY,
                    );
                }
            }
        }
    }
    if let Some((id, provider)) = &pinned {
        candidates.retain(|c| &c.provider.name == provider);
        if candidates.is_empty() {
            return error_response(
                spec.api,
                &format!(
                    "'{}' is held by provider '{}', which does not serve model '{}'",
                    id, provider, route_name
                ),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            );
        }
    }

    let route_counters = app_state.route_stats.counters(&route_name);
    route_counters
        .requests
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    if let Some(budget) = &budget {
        budget.set_busy(None);
    }
    let mut tried = vec![false; candidates.len()];
    // What every touched candidate came to, in touch order. The answer
    // at the end of the loop is made from this list alone.
    let mut outcomes = Outcomes {
        list: Vec::new(),
        budget: budget.clone(),
    };
    loop {
        if deadline.saturating_duration_since(Instant::now()).is_zero() {
            // Shared budget exhausted before selecting the next candidate.
            break;
        }
        if launch_shutting_down(&app_state) {
            // The launch stopped: an in-flight request starts no new
            // upstream attempt after shutdown returns.
            break;
        }
        let remaining: Vec<usize> = (0..candidates.len()).filter(|i| !tried[*i]).collect();
        let entries: Vec<(&ProviderState, &str)> = remaining
            .iter()
            .map(|&i| (candidates[i].provider, candidates[i].model.as_str()))
            .collect();
        let Some((picked, selected, mut probe_guard)) = strategy.select_entry(&entries).await
        else {
            // Selection found nothing: every untouched candidate was
            // skipped on a cooldown or cannot be used at all. Each
            // leaves its outcome here, and only here.
            for &untried in &remaining {
                outcomes.push(
                    skipped_outcome(candidates[untried].provider, &candidates[untried].model).await,
                );
            }
            break;
        };
        attempts += 1;
        let entry = remaining[picked];
        tried[entry] = true;
        let target_model = candidates[entry].model.clone();
        // Abort-safe probe ownership: `select_entry` built this guard
        // around its admissions, so a cancelled attempt frees the claims
        // it would otherwise wedge half-open. The stream handoff
        // disarms it and the worker releases instead.
        let claim = probe_guard.claim();
        let upstream_api = candidates[entry].provider.api;
        let need_translate = spec.translate && upstream_api != spec.api;

        if spec.model != ModelField::Absent {
            payload["model"] = Value::String(target_model.clone());
        }
        // Translate the client-shaped request to the upstream
        // wire format. An untranslatable request skips this candidate
        // without punishing its circuit: the provider is not at fault.
        // One attempt is one reservation, made here after the caller
        // and this entry are known. A free entry has no reservation of
        // cost and never touches a paid one's.
        let free_entry = candidates[entry].provider.cost_per_mtok == Some(0.0)
            || budget
                .as_ref()
                .is_some_and(|budget| budget.is_free(&selected.name, &target_model));
        let (attempt, capped_output) = match (&budget, &typed) {
            (Some(budget), Some(tp)) => {
                let asked = tp.output_limit.unwrap_or(crate::budget::DEFAULT_OUTPUT);
                match budget.begin_attempt(
                    &selected.name,
                    &target_model,
                    input_est,
                    asked,
                    free_entry,
                ) {
                    Ok((attempt, allowed, limited)) => {
                        if hidden_context && limited {
                            drop(attempt);
                            hidden_refused = true;
                            outcomes.push(CandidateOutcome::NotUsable {
                                provider: selected.name.clone(),
                                model: target_model.clone(),
                                reason: "stored context cannot be counted under a token limit"
                                    .to_owned(),
                            });
                            strategy.release_probes(
                                candidates[entry].provider,
                                &target_model,
                                claim,
                            );
                            continue;
                        }
                        (Some(attempt), Some(allowed))
                    }
                    Err(NotAdmitted::NoBooks) => {
                        outcomes.push(CandidateOutcome::NotUsable {
                            provider: selected.name.clone(),
                            model: target_model.clone(),
                            reason:
                                "the token account cannot be written, so nothing is sent uncounted"
                                    .to_owned(),
                        });
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        continue;
                    }
                    Err(NotAdmitted::Limit(fail)) => {
                        // Out by a limit on the way is one outcome, never
                        // an answer: the refusal is decided once, at the
                        // end of the loop. A free entry still gets its turn.
                        outcomes.push(CandidateOutcome::LimitReached {
                            provider: selected.name.clone(),
                            model: target_model.clone(),
                            fail,
                        });
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        continue;
                    }
                }
            }
            _ => (None, typed.as_ref().and_then(|tp| tp.output_limit)),
        };
        let mut request_dropped = 0u64;
        // Compat as data: never send `store` to an upstream that refuses
        // it (Gemini answers 400). The strip is per attempt, from the
        // provider's own flag.
        let strip_store = !candidates[entry].provider.compat_supports_store;
        let outbound_body = if let Some(tp) = &typed {
            let client_value = tp.client_value(&target_model);
            let base = if need_translate {
                match translate_request(&client_value, spec.api, upstream_api) {
                    Ok(translated) => {
                        request_dropped = translated.dropped_fields;
                        translated.value
                    }
                    Err(error) => {
                        // Untranslatable: nothing was ever sent, so no
                        // fact is recorded and the settle finds nothing.
                        outcomes.push(CandidateOutcome::NotUsable {
                            provider: selected.name.clone(),
                            model: target_model.clone(),
                            reason: format!("request cannot be translated for it: {error}"),
                        });
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        continue;
                    }
                }
            } else {
                client_value
            };
            let mut value = base;
            if strip_store && drop_store(&mut value) {
                request_dropped += 1;
            }
            let final_limit = capped_output
                .or(tp.output_limit)
                .or_else(|| (upstream_api == ApiFormat::Anthropic).then_some(1024));
            crate::budget::TypedRequest::set_output(
                &mut value,
                upstream_api,
                upstream_path(spec, upstream_api),
                final_limit,
                is_streaming,
            );
            Bytes::from(serde_json::to_vec(&value).unwrap())
        } else if need_translate {
            match translate_request(&payload, spec.api, upstream_api) {
                Ok(translated) => {
                    request_dropped = translated.dropped_fields;
                    let mut value = translated.value;
                    if strip_store && drop_store(&mut value) {
                        request_dropped += 1;
                    }
                    Bytes::from(serde_json::to_vec(&value).unwrap())
                }
                Err(error) => {
                    outcomes.push(CandidateOutcome::NotUsable {
                        provider: selected.name.clone(),
                        model: target_model.clone(),
                        reason: format!("request cannot be translated for it: {error}"),
                    });
                    strategy.release_probes(candidates[entry].provider, &target_model, claim);
                    continue;
                }
            }
        } else if strip_store {
            let mut value = payload.clone();
            if drop_store(&mut value) {
                request_dropped += 1;
            }
            Bytes::from(serde_json::to_vec(&value).unwrap())
        } else {
            Bytes::from(serde_json::to_vec(&payload).unwrap())
        };

        let endpoint_url = match selected.base_url.join(upstream_path(spec, upstream_api)) {
            Ok(url) => url,
            Err(e) => {
                error!("Invalid base URL path join for {}: {}", selected.name, e);
                // A local failure before sending: no fact is recorded
                // and the settle finds nothing.
                outcomes.push(CandidateOutcome::NotUsable {
                    provider: selected.name.clone(),
                    model: target_model.clone(),
                    reason: format!("invalid upstream URL: {e}"),
                });
                strategy.release_probes(candidates[entry].provider, &target_model, claim);
                continue;
            }
        };

        let Some(attempt_timeout) = remaining_timeout(
            deadline,
            selected.upstream_timeout_secs,
            app_state.upstream_timeout_secs,
        ) else {
            // Shared budget exhausted: release any half-open probe slot
            // claimed by select_entry before stopping. Nothing was sent,
            // so no fact is recorded and the settle finds nothing.
            outcomes.push(CandidateOutcome::NotUsable {
                provider: selected.name.clone(),
                model: target_model.clone(),
                reason: "no time left before sending".to_string(),
            });
            strategy.release_probes(candidates[entry].provider, &target_model, claim);
            break;
        };

        let mut req = app_state
            .upstreams
            .to(&endpoint_url)
            .post(endpoint_url.as_str())
            .body(outbound_body)
            .timeout(attempt_timeout)
            .header("Content-Type", "application/json");
        req = match upstream_api {
            ApiFormat::Openai => with_provider_auth(
                req,
                selected.auth_header.as_ref(),
                selected.api_key.as_str(),
            ),
            ApiFormat::Anthropic => {
                let version = headers
                    .get("anthropic-version")
                    .cloned()
                    .unwrap_or_else(|| HeaderValue::from_static(DEFAULT_ANTHROPIC_VERSION));
                let mut r = req
                    .header("x-api-key", selected.api_key.as_str())
                    .header("anthropic-version", version);

                for (key, value) in headers.iter() {
                    let name = key.as_str();
                    if name.starts_with("anthropic-") && name != "anthropic-version" {
                        r = r.header(key.clone(), value.clone());
                    }
                }
                r
            }
        };

        for name in &["traceparent", "tracestate", "accept"] {
            if let Some(value) = headers.get(*name) {
                req = req.header(*name, value.clone());
            }
        }
        for (key, value) in headers.iter() {
            if key.as_str().starts_with("x-") && key.as_str() != "x-api-key" {
                req = req.header(key.clone(), value.clone());
            }
        }

        debug!(
            "{} request routing to {} (attempt {})",
            spec.operation, selected.name, attempts
        );

        if let Some(target) = app_state.providers.iter().find(|p| p.name == selected.name) {
            target
                .requests
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            target
                .model_stats
                .counters(&ModelStats::key(&selected.name, &target_model))
                .requests
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        let first_byte = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .and_then(|p| p.tuning.first_byte_timeout_secs)
            .filter(|_| is_streaming && spec.streaming)
            .map(Duration::from_secs);
        // Attempt send starts here: per-attempt stream latencies are
        // measured from this instant. The send is recorded before it
        // goes out, so a request cut by a gone client still counts as
        // sent: it was lost, not unsent.
        let attempt_start = Instant::now();
        if let Some(attempt) = &attempt {
            attempt.sent();
        }
        let res = match first_byte {
            Some(limit) => match tokio::time::timeout(limit, req.send()).await {
                Ok(r) => r,
                Err(_) => {
                    warn!(
                        request_id = %request_id,
                        "{} request upstream {} sent no response headers within {}s",
                        spec.operation,
                        selected.name,
                        limit.as_secs()
                    );
                    // No first byte of an answer: sent with no status,
                    // so the settle keeps the whole reservation.
                    outcomes.push(CandidateOutcome::failed_ours(
                        selected.name.clone(),
                        target_model.clone(),
                        0,
                        format!(
                            "no response headers within first_byte_timeout_secs ({}s)",
                            limit.as_secs()
                        ),
                    ));
                    if let Some(state) =
                        app_state.providers.iter().find(|p| p.name == selected.name)
                    {
                        strategy
                            .feedback_entry(
                                state,
                                &target_model,
                                claim,
                                Outcome::ModelTimeout,
                                None,
                            )
                            .await;
                    }
                    continue;
                }
            },
            None => req.send().await,
        };

        include!("proxy/response.rs")
    }

    if hidden_refused {
        return error_response(
            spec.api,
            "a token limit cannot count stored context; send the full input without previous_response_id or conversation / 用量上限無法計算儲存的上下文；請不帶 previous_response_id 或 conversation，改送完整輸入",
            "invalid_request_error",
            StatusCode::BAD_REQUEST,
        );
    }
    let outcomes = outcomes.list;
    // The answer at the end of the loop is made from the outcomes
    // alone: every entry out by a limit is the one 403 refusal, and
    // only then is the limit marked reached. A served request never
    // lands here, so a free entry served is nothing reached.
    let answer = answer_loop(
        &outcomes,
        spec.failure_noun,
        &route_name,
        Instant::now(),
        pinned
            .as_ref()
            .map(|(id, provider)| (id.as_str(), provider.as_str())),
    );
    if answer.refused.is_some() {
        if let (Some(budget), Some(refused)) = (&budget, &answer.refused) {
            let fails: Vec<&AdmitFail> = outcomes
                .iter()
                .filter_map(|outcome| match outcome {
                    CandidateOutcome::LimitReached { fail, .. } => Some(fail),
                    _ => None,
                })
                .collect();
            budget.mark_refused(refused, &fails);
        }
        let refusal = answer.message_en.clone();
        let (provider, model) = outcomes
            .first()
            .map(|o| (o.provider().to_string(), o.model().to_string()))
            .unwrap_or_default();
        app_state.request_log.record(RequestRecord {
            ts_ms: unix_millis(),
            endpoint: spec.operation.to_string(),
            route: route_name.clone(),
            model,
            provider,
            status: StatusCode::FORBIDDEN.as_u16(),
            attempts,
            latency_ms: start_time.elapsed().as_millis() as u64,
            ttft_ms: None,
            streamed: false,
            error: Some(refusal.clone()),
            request_id: request_id.clone(),
            usage_input: None,
            usage_output: None,
            usage_cache_read: None,
            usage_cache_write: None,
            turn_tag,
        });
        return error_response(
            spec.api,
            &refusal,
            crate::budget::LIMIT_REACHED,
            StatusCode::FORBIDDEN,
        );
    }
    // The route is only busy: the turn's owner learns until when, and what
    // the entries that do not come back by themselves failed with.
    let status = match &answer.busy {
        Some((others, others_zh)) => {
            if let Some(budget) = &budget {
                let now = Instant::now();
                let waits: Vec<(&str, &str, u64)> = outcomes
                    .iter()
                    .filter_map(|outcome| match outcome {
                        CandidateOutcome::Busy {
                            provider,
                            model,
                            until,
                            ..
                        }
                        | CandidateOutcome::Cooling {
                            provider,
                            model,
                            until,
                            busy: true,
                            ..
                        } => Some((
                            provider.as_str(),
                            model.as_str(),
                            seconds_until(*until, now),
                        )),
                        _ => None,
                    })
                    .collect();
                budget.set_busy(Some(budget.busy_route(&waits, others, others_zh)));
            }
            StatusCode::TOO_MANY_REQUESTS
        }
        None => StatusCode::BAD_GATEWAY,
    };
    route_counters
        .failures
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(key) = session_key(&app_state, &headers, &payload).as_deref() {
        app_state.session_affinity.unpin(key);
    }

    // The record names the last failure, else the last outcome.
    let (provider, model) = outcomes
        .iter()
        .rev()
        .find(|o| {
            matches!(
                o,
                CandidateOutcome::Failed { .. } | CandidateOutcome::Spent { .. }
            )
        })
        .or(outcomes.last())
        .map(|o| (o.provider().to_string(), o.model().to_string()))
        .unwrap_or_default();
    app_state.request_log.record(RequestRecord {
        ts_ms: unix_millis(),
        endpoint: spec.operation.to_string(),
        route: route_name.clone(),
        model,
        provider,
        status: status.as_u16(),
        attempts,
        latency_ms: start_time.elapsed().as_millis() as u64,
        ttft_ms: None,
        streamed: false,
        error: Some(answer.message_en.clone()),
        request_id: request_id.clone(),
        usage_input: None,
        usage_output: None,
        usage_cache_read: None,
        usage_cache_write: None,
        turn_tag,
    });
    // Every exhaustion is the stable bilingual refusal; a stateful
    // follow-up pinned to a failed owner keeps its specific lead
    // sentence inside it. A cooldown anywhere sets Retry-After to the
    // earliest time a candidate cools down to.
    let mut response =
        no_eligible_upstream_response(spec.api, &answer.message_en, &answer.message_zh, status);
    if let Some(secs) = answer.retry_after_secs {
        if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

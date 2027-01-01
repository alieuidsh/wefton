use super::*;

const LATENCY_EXPLORE_EVERY: u64 = 20;

#[derive(Serialize)]
struct ModelObject {
    id: String,
    object: &'static str,
    created: u64,
    owned_by: &'static str,

    #[serde(rename = "type")]
    kind: &'static str,
    display_name: String,
    created_at: &'static str,
}

#[derive(Serialize)]
struct ModelsResponse {
    object: &'static str,
    data: Vec<ModelObject>,

    has_more: bool,
    first_id: Option<String>,
    last_id: Option<String>,
}

const MODEL_CREATED_AT: &str = "2024-05-30T12:00:00Z";

pub async fn list_models(State(app_state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut data = Vec::new();
    let now = Instant::now();

    for (vm_name, targets) in &app_state.virtual_models {
        let mut is_healthy = false;

        for target in targets {
            if let Some(provider) = app_state
                .providers
                .iter()
                .find(|p| p.name == target.provider)
            {
                let circuit = *provider.circuit.read().await;
                let is_tripped = match circuit {
                    CircuitState::Closed | CircuitState::HalfOpen => false,
                    CircuitState::Open { until } => now < until,
                };

                let rl = *provider.rate_limited_until.read().await;
                let is_rate_limited = match rl {
                    Some(until) => now < until,
                    None => false,
                };

                if !is_tripped && !is_rate_limited {
                    is_healthy = true;
                    break;
                }
            }
        }

        if is_healthy {
            data.push(ModelObject {
                id: vm_name.clone(),
                object: "model",
                created: 1717070400,
                owned_by: "wefton-virtual",
                kind: "model",
                display_name: vm_name.clone(),
                created_at: MODEL_CREATED_AT,
            });
        }
    }

    let mut aliases: Vec<(&String, &String)> = app_state.aliases.iter().collect();
    aliases.sort();
    for (alias, vm) in aliases {
        if data.iter().any(|m| m.id == *vm) {
            data.push(ModelObject {
                id: alias.clone(),
                object: "model",
                created: 1717070400,
                owned_by: "wefton-alias",
                kind: "model",
                display_name: alias.clone(),
                created_at: MODEL_CREATED_AT,
            });
        }
    }

    Json(ModelsResponse {
        object: "list",
        has_more: false,
        first_id: data.first().map(|m| m.id.clone()),
        last_id: data.last().map(|m| m.id.clone()),
        data,
    })
}

pub(super) fn ordered_candidates<'a>(
    app_state: &AppState,
    route_name: &str,
    session_key: Option<&str>,
    candidates: &[RouteCandidate<'a>],
) -> Vec<RouteCandidate<'a>> {
    let mut ordered: Vec<RouteCandidate<'a>> = candidates.to_vec();
    if ordered.len() >= 2 {
        let mut pinned_hit = false;
        if let Some(key) = session_key {
            if let Some(pinned) = app_state.session_affinity.pinned_provider(key) {
                if let Some(pos) = ordered.iter().position(|c| {
                    c.provider.name == pinned
                        && !c
                            .provider
                            .manual_disabled
                            .load(std::sync::atomic::Ordering::Relaxed)
                }) {
                    let chosen = ordered.remove(pos);
                    ordered.insert(0, chosen);
                    pinned_hit = true;
                }
            }
        }

        if !pinned_hit {
            let policy = app_state.policies.get(route_name).copied();
            if matches!(policy, None | Some(RoutingPolicy::Priority)) {
                apply_weighted_sharing(&mut ordered);
            } else {
                let call_index = app_state
                    .routing_calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

                let described: Vec<LatencyCandidate> = ordered
                    .iter()
                    .map(|c| LatencyCandidate {
                        provider: c.provider.name.clone(),
                        model: c.model.clone(),
                        ewma_ttft_ms: c
                            .provider
                            .model_stats
                            .ewma_ttft_ms(&c.provider.name, &c.model),
                        cost_per_mtok: c.provider.cost_per_mtok,
                    })
                    .collect();

                let order = match policy {
                    Some(RoutingPolicy::Cheapest) => order_by_cost(&described, call_index),
                    _ => {
                        let bands: Vec<u32> = described
                            .iter()
                            .map(|c| latency_band(c.ewma_ttft_ms))
                            .collect();
                        let base = order_by_latency(&described, call_index, LATENCY_EXPLORE_EVERY);

                        rotate_within_band(base, &bands, call_index / LATENCY_EXPLORE_EVERY)
                    }
                };
                ordered = order.into_iter().map(|i| ordered[i].clone()).collect();
            }
        }
    }

    // The same source (provider) as the head
    // candidate is tried before any other source; other sources are only
    // reached when the launch config allows cross-source failover.
    order_same_source_first(&mut ordered);
    if !app_state.server.cross_source_failover {
        if let Some(first) = ordered.first().map(|c| c.provider.name.clone()) {
            ordered.retain(|c| c.provider.name == first);
        }
    }
    ordered
}

/// Stable same-source-first grouping: every candidate of the head
/// candidate's source moves up behind it in order; the rest follow in
/// order. A single candidate or an empty list is unchanged.
fn order_same_source_first(ordered: &mut Vec<RouteCandidate<'_>>) {
    if ordered.len() < 2 {
        return;
    }
    let first = ordered[0].provider.name.clone();
    let mut same = Vec::with_capacity(ordered.len());
    let mut rest = Vec::new();
    for candidate in ordered.drain(..) {
        if candidate.provider.name == first {
            same.push(candidate);
        } else {
            rest.push(candidate);
        }
    }
    ordered.extend(same);
    ordered.extend(rest);
}

fn apply_weighted_sharing(ordered: &mut [RouteCandidate<'_>]) {
    if !ordered.iter().any(|c| c.weight.is_some()) {
        return;
    }
    let mut rng = rand::rng();
    let mut result: Vec<usize> = Vec::with_capacity(ordered.len());

    let mut start = 0;
    while start < ordered.len() {
        let tier_priority = ordered[start].priority;
        let mut end = start + 1;
        while end < ordered.len() && ordered[end].priority == tier_priority {
            end += 1;
        }
        if ordered[start..end].iter().any(|c| c.weight.is_some()) {
            let weights: Vec<u64> = ordered[start..end]
                .iter()
                .map(|c| c.weight.unwrap_or(0) as u64)
                .collect();
            result.extend(
                weighted_lottery(&weights, &mut rng)
                    .into_iter()
                    .map(|i| start + i),
            );
        } else {
            result.extend(start..end);
        }
        start = end;
    }

    let source: Vec<RouteCandidate<'_>> = ordered.to_vec();
    for (dest, src) in result.into_iter().enumerate() {
        ordered[dest] = source[src].clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

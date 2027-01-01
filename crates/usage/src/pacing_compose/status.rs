use super::{PacingCompose, quota};
impl PacingCompose {
    pub(super) fn status(
        &self,
        project_id: &str,
        actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_feature_ports::agents::AgentService;
        use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
        if let Some(agent) = actor.strip_prefix("agent:") {
            let leader = self._services.current_leader(project_id)?;
            if agent.is_empty() || leader.as_deref() != Some(agent) {
                return Err(WeftonError {
                    code: ErrorCode::Forbidden,
                    message: "only the leader of the project or a human may run usage (reason: usage_actor_refused) / 只有專案領導者或人類可以執行用量查詢（原因：usage_actor_refused）".into(),
                    details: std::collections::BTreeMap::from([
                        ("reason".into(), JsonValue::String("usage_actor_refused".into())),
                        ("message_zh_tw".into(), JsonValue::String("只有專案領導者或人類可以執行用量查詢".into())),
                    ]),
                });
            }
        }
        let bindings = super::defaults::bindings(self, project_id)?;
        let mut snapshots = Vec::new();
        let mut failed_bindings = Vec::new();
        for binding in &bindings {
            super::defaults::refresh(self, binding);
            let runtime = &binding.runtime_or_route_id;
            if binding.configured
                && binding.current_turn.is_none()
                && wefton_usage_rules::read_parse::read_between_turns(runtime)
                && !(wefton_usage_rules::default_pools::has_defaults(runtime)
                    && binding.statuses.contains_key("executable"))
                && let Some(now) = self.clock.as_ref().map(|clock| clock.now())
            {
                let needs_read = self._reads.snapshot(binding).map_or(true, |snap| {
                    snap.readings.is_empty()
                        || snap.health.latest_attempt.status
                            == wefton_contracts::usage_records::ReadAttemptStatus::Failed
                        || snap.readings.iter().any(|row| {
                            crate::read_state::reading_validity(
                                row,
                                &snap.health,
                                snap.effective_check_minutes,
                                now,
                            ) != wefton_contracts::usage_records::ReadingValidity::Valid
                        })
                });
                if needs_read
                    && let Ok(families) = wefton_usage_rules::read_parse::source_families()
                    && let Some(family) = wefton_usage_rules::read_parse::select_family(
                        &families,
                        &binding.runtime_or_route_id,
                    )
                    && super::quota::fallback::read_due(&self._state, binding, now)
                {
                    let _ = crate::read_now::read_now(
                        self._report.query(),
                        binding,
                        &family,
                        std::time::Duration::from_secs(crate::read_query::query_timeout_seconds()),
                        now,
                    );
                }
            }
            match self._reads.snapshot(binding) {
                Ok(snapshot) => snapshots.push(snapshot),
                Err(_) => failed_bindings.push(binding.clone()),
            }
        }
        let now = self
            .clock
            .as_ref()
            .map(|clock| clock.now())
            .or_else(|| snapshots.iter().map(|s| s.observed_at_utc).max())
            .unwrap_or(std::time::UNIX_EPOCH);
        let holds = crate::runtime_holds::peek_all(self._state.store(), quota::millis(now))?;
        let catalog = self
            ._state
            .store()
            .get("model-policy", "policy")
            .ok()
            .flatten()
            .and_then(|row| row.fields.get("catalog").cloned())
            .map(|catalog| wefton_contracts::model_ids::catalog_from_json(&catalog))
            .unwrap_or_default();
        for binding in failed_bindings {
            snapshots.push(wefton_contracts::usage_records::UsageReadSnapshot {
                binding,
                readings: Vec::new(),
                last_good_readings: Vec::new(),
                attempts: Vec::new(),
                health: wefton_contracts::usage_records::UsageBindingHealth {
                    project_id: project_id.to_string(),
                    opaque_source_binding: String::new(),
                    latest_attempt: wefton_contracts::usage_records::ReadAttempt {
                        attempt_id: String::new(),
                        observed_at_utc: now,
                        status: wefton_contracts::usage_records::ReadAttemptStatus::Failed,
                        reason: Some("usage_read_failed".into()),
                    },
                    last_success_at: None,
                    failure_episode_id: None,
                },
                history: Vec::new(),
                unknown_blocking_windows: Vec::new(),
                applicability_known: false,
                effective_check_minutes: 30,
                observed_at_utc: now,
            });
        }
        let rows = crate::status_tokens::status_rows(&snapshots, now);
        let number = |value: Option<f64>| match value.filter(|v| v.is_finite()) {
            Some(v) => JsonValue::Number(JsonNumber::Float(v)),
            None => JsonValue::Null,
        };
        // Turns come from the project turn ledger (read-only: no lock, no
        // write). Wall time and token counters come from the same host run
        // turn records the scorecard reads: a turn-end record carries token
        // counters only where the runtime reported them, so every token
        // field without a reported counter stays null with the per-field
        // reason naming what is missing.
        let turn_counts = crate::budget::turn_counts(self._report.budget(), project_id);
        let recorded = match self._state.project_store(project_id) {
            Ok(store) => {
                crate::scorecard::turn_totals(store, project_id, None, None).map_err(|_| ())
            }
            Err(_) => Err(()),
        };
        let mut row_values = Vec::new();
        let now_ms = now
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64;
        let limits = wefton_feature_ports::projects::ProjectService::effective_project_limits(
            self._services.as_ref(),
            project_id,
        )
        .ok();
        let usage_settings = limits
            .as_ref()
            .and_then(|value| match value {
                JsonValue::Object(map) => map.get("usage"),
                _ => None,
            })
            .and_then(|u| wefton_usage_rules::pacing_settings::resolve_usage_settings(Some(u)).ok())
            .unwrap_or_else(wefton_usage_rules::pacing_settings::usage_defaults);
        let source_families = wefton_usage_rules::read_parse::source_families().unwrap_or_default();
        for row in &rows {
            let reading = &row.reading;
            let unknown_field = reading.used_percent.is_none()
                || reading.remaining_percent.is_none()
                || reading.reset_at_utc.is_none();
            let reason = match row.source {
                crate::status_tokens::StatusRowSource::Cache if !unknown_field => {
                    JsonValue::String("usage_reading_from_cache".into())
                }
                crate::status_tokens::StatusRowSource::Live if !unknown_field => JsonValue::Null,
                _ => JsonValue::String("usage_field_not_known".into()),
            };
            let (turns, turns_reason) = match &turn_counts {
                Ok(counts) => (
                    JsonValue::Number(JsonNumber::Unsigned(
                        counts
                            .get(&reading.quota.runtime_or_route_id)
                            .copied()
                            .unwrap_or(0),
                    )),
                    None,
                ),
                Err(_) => (
                    JsonValue::Null,
                    Some(JsonValue::String("usage_turns_ledger_unreadable".into())),
                ),
            };
            // A quota reading carries no token counters itself; the counters
            // below come from the recorded turn ends for the same runtime.
            // A runtime whose turn ends are recorded but carry no counters
            // did not report tokens; with neither a reading nor a recorded
            // turn Wefton itself has captured nothing yet.
            let recorded_turns = recorded.as_ref().ok().and_then(|rows| {
                rows.iter()
                    .find(|row| row.runtime == reading.quota.runtime_or_route_id)
            });
            let token_reason = match recorded_turns {
                Some(totals) if totals.turns > 0 => "runtime_did_not_report_tokens",
                _ if row.source == crate::status_tokens::StatusRowSource::Unknown => {
                    "wefton_does_not_capture_tokens_yet"
                }
                _ => "runtime_did_not_report_tokens",
            };
            let (wall_secs, wall_reason) = match recorded_turns {
                Some(totals) if totals.turns > 0 && totals.wall_reported => (
                    JsonValue::Number(JsonNumber::Unsigned(totals.wall_ms / 1_000)),
                    None,
                ),
                Some(totals) if totals.turns > 0 => (
                    JsonValue::String("unknown".into()),
                    Some(JsonValue::String(
                        crate::scorecard::REASON_WALL_UNKNOWN.into(),
                    )),
                ),
                _ => {
                    let reason = match &recorded {
                        Err(_) => crate::scorecard::REASON_TURNS_UNREADABLE.into(),
                        Ok(_) => crate::scorecard::REASON_NO_TURNS.into(),
                    };
                    (
                        JsonValue::String("unknown".into()),
                        Some(JsonValue::String(reason)),
                    )
                }
            };
            // Each token side is known only when every recorded turn for
            // this runtime carried that counter; a missing side stays
            // null with the reason, never a zero standing in for it.
            let (input_tokens, input_reason) = match recorded_turns
                .filter(|totals| totals.turns > 0 && totals.tokens_in_reported)
            {
                Some(totals) => (
                    JsonValue::Number(JsonNumber::Unsigned(totals.tokens_in)),
                    JsonValue::String("none".into()),
                ),
                None => (JsonValue::Null, JsonValue::String(token_reason.into())),
            };
            let (output_tokens, output_reason) = match recorded_turns
                .filter(|totals| totals.turns > 0 && totals.tokens_out_reported)
            {
                Some(totals) => (
                    JsonValue::Number(JsonNumber::Unsigned(totals.tokens_out)),
                    JsonValue::String("none".into()),
                ),
                None => (JsonValue::Null, JsonValue::String(token_reason.into())),
            };
            let total_tokens = match (&input_tokens, &output_tokens) {
                (
                    JsonValue::Number(JsonNumber::Unsigned(input)),
                    JsonValue::Number(JsonNumber::Unsigned(output)),
                ) => JsonValue::Number(JsonNumber::Unsigned(input.saturating_add(*output))),
                _ => JsonValue::Null,
            };
            let total_reason = if total_tokens == JsonValue::Null {
                JsonValue::String(token_reason.into())
            } else {
                JsonValue::String("none".into())
            };
            let reserve_pct = f64::from(wefton_usage_rules::pacing_settings::reserve_percent_for(
                &usage_settings.pacing,
                &reading.quota.runtime_or_route_id,
            ));
            let mut pace_value = JsonValue::Null;
            if row.source != crate::status_tokens::StatusRowSource::Unknown
                && reading.quota.model_scope.as_deref() != Some("")
                && !wefton_usage_rules::default_pools::unknown_codex_window(
                    &reading.quota.runtime_or_route_id,
                    &reading.quota.window,
                )
                && let Some(remaining) = reading.remaining_percent
            {
                let matching_snap = snapshots.iter().find(|s| {
                    s.binding.runtime_or_route_id == reading.quota.runtime_or_route_id
                        && s.binding.opaque_source_binding == reading.quota.opaque_source_id
                });
                let history: Vec<wefton_usage_rules::pace_line::PaceReading> = matching_snap
                    .map(|snap| {
                        snap.history
                            .iter()
                            .filter(|h| {
                                h.quota == reading.quota
                                    && h.quota_episode_id == reading.quota_episode_id
                            })
                            .filter_map(|h| {
                                h.used_percent.map(|used| {
                                    wefton_usage_rules::pace_line::PaceReading {
                                        observed_at: h.observed_at_utc,
                                        used_percent: used,
                                    }
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let pace_win = wefton_usage_rules::pace_line::PaceWindow {
                    window: reading.quota.window.clone(),
                    remaining_percent: remaining,
                    reserve_percent: reserve_pct,
                    reset_at: reading.reset_at_utc,
                };
                let line = wefton_usage_rules::pace_line::window_line(&pace_win, &history, now);
                let status_str = match line.status {
                    wefton_usage_rules::pace_line::PaceStatus::OverPace => "over_pace",
                    wefton_usage_rules::pace_line::PaceStatus::OnPace => "on_pace",
                    wefton_usage_rules::pace_line::PaceStatus::UnderPace => "under_pace",
                    wefton_usage_rules::pace_line::PaceStatus::Unknown => "unknown",
                };
                pace_value = JsonValue::Object(
                    [
                        ("status".into(), JsonValue::String(status_str.into())),
                        ("allowance_per_hour".into(), number(line.allowance_per_hour)),
                        ("burn_per_hour".into(), number(line.burn_per_hour)),
                        ("hours_left".into(), number(line.hours_left)),
                    ]
                    .into_iter()
                    .collect(),
                );
            }
            let reset_value = reading.reset_at_utc.map_or(JsonValue::Null, |t| {
                JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(t))
            });
            // An unlimited account holds no limited pool: shown as "no
            // limit", never counted as unreadable fallback.
            let no_limit = snapshots.iter().any(|s| {
                s.binding.configured
                    && s.binding.runtime_or_route_id == reading.quota.runtime_or_route_id
                    && s.binding.opaque_source_binding == reading.quota.opaque_source_id
                    && crate::read_state::unlimited_answer(&self._state, &s.binding, now)
                        .unwrap_or(false)
            });
            let mut fields: std::collections::BTreeMap<String, JsonValue> =
                std::collections::BTreeMap::from([
                    (
                        "runtime".to_string(),
                        JsonValue::String(reading.quota.runtime_or_route_id.clone()),
                    ),
                    (
                        "pool".to_string(),
                        JsonValue::String(reading.quota.pool.clone()),
                    ),
                    (
                        "window".to_string(),
                        JsonValue::String(reading.quota.window.clone()),
                    ),
                    ("used_percent".to_string(), number(reading.used_percent)),
                    (
                        "remaining_percent".to_string(),
                        number(reading.remaining_percent),
                    ),
                    ("remaining".to_string(), number(reading.remaining_percent)),
                    (
                        "reserve".to_string(),
                        JsonValue::Number(JsonNumber::Float(reserve_pct)),
                    ),
                    ("reset_at_utc".to_string(), reset_value.clone()),
                    ("reset".to_string(), reset_value),
                    ("pace".to_string(), pace_value),
                    (
                        "measured_at".to_string(),
                        JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(
                            reading.observed_at_utc,
                        )),
                    ),
                    (
                        "cache_age_secs".to_string(),
                        row.cache_age_secs.map_or(JsonValue::Null, |secs| {
                            JsonValue::Number(JsonNumber::Unsigned(secs))
                        }),
                    ),
                    (
                        "source".to_string(),
                        JsonValue::String(
                            match row.source {
                                crate::status_tokens::StatusRowSource::Live => "live",
                                crate::status_tokens::StatusRowSource::Cache => "cache",
                                crate::status_tokens::StatusRowSource::Unknown => "unknown",
                            }
                            .into(),
                        ),
                    ),
                    (
                        "mode".to_string(),
                        JsonValue::String(
                            if row.source == crate::status_tokens::StatusRowSource::Live {
                                "live"
                            } else if !no_limit
                                && usage_settings.fallback_turns_per_day.is_some()
                                && snapshots.iter().any(|s| {
                                    s.binding.configured
                                        && s.binding.runtime_or_route_id
                                            == reading.quota.runtime_or_route_id
                                        && crate::read_state::good_readings(s, now).is_empty()
                                })
                            {
                                "fallback"
                            } else {
                                "unknown"
                            }
                            .into(),
                        ),
                    ),
                    ("reason".to_string(), reason),
                    ("turns".to_string(), turns),
                    ("wall_secs".to_string(), wall_secs),
                    ("input_tokens".to_string(), input_tokens),
                    ("input_tokens_reason".to_string(), input_reason),
                    ("output_tokens".to_string(), output_tokens),
                    ("output_tokens_reason".to_string(), output_reason),
                    ("total_tokens".to_string(), total_tokens),
                    ("total_tokens_reason".to_string(), total_reason),
                ]);
            if let Some(reason) = turns_reason {
                fields.insert("turns_reason".to_string(), reason);
            }
            if let Some(reason) = wall_reason {
                fields.insert("wall_secs_reason".to_string(), reason);
            }
            if no_limit && row.source == crate::status_tokens::StatusRowSource::Unknown {
                fields.insert(
                    "reason".to_string(),
                    JsonValue::String("usage_no_limit".into()),
                );
                fields.insert("no_limit".to_string(), JsonValue::Bool(true));
            }
            let unreadable_uncapped = !no_limit
                && usage_settings.fallback_turns_per_day.is_none()
                && row.source == crate::status_tokens::StatusRowSource::Unknown
                && snapshots.iter().any(|s| {
                    s.binding.runtime_or_route_id == reading.quota.runtime_or_route_id
                        && s.binding.opaque_source_binding == reading.quota.opaque_source_id
                        && s.health.latest_attempt.status
                            == wefton_contracts::usage_records::ReadAttemptStatus::Failed
                        && crate::read_state::good_readings(s, now).is_empty()
                });
            if unreadable_uncapped {
                fields.insert("mode".into(), JsonValue::String("uncapped".into()));
            }
            if let Some(limit) = usage_settings.fallback_turns_per_day {
                let is_fallback_row = !no_limit
                    && snapshots.iter().any(|s| {
                        s.binding.configured
                            && s.binding.runtime_or_route_id == reading.quota.runtime_or_route_id
                            && crate::read_state::good_readings(s, now).is_empty()
                    });
                if is_fallback_row {
                    let runtime = &reading.quota.runtime_or_route_id;
                    let seat =
                        wefton_contracts::model_ids::SeatPool::new(runtime, None, None, None);
                    let accounts = crate::vendor_accounts::ordered(self._state.store(), runtime)
                        .unwrap_or_default();
                    let account_pool = accounts
                        .iter()
                        .map(|account| seat.on_account(&account.label))
                        .find(|pool| {
                            !holds.iter().any(|hold| {
                                pool.covers_hold(&catalog, hold.pool(), hold.quota_group())
                            })
                        })
                        .or_else(|| {
                            accounts
                                .first()
                                .map(|account| seat.on_account(&account.label))
                        });
                    let snapshot = snapshots
                        .iter()
                        .find(|snapshot| snapshot.binding.runtime_or_route_id == *runtime);
                    let pool_key = quota::authoritative_pool_key(
                        snapshot.map(|snapshot| &snapshot.binding),
                        snapshot,
                        account_pool.as_ref().unwrap_or(&seat),
                    );
                    let (day_start, day_end) = quota::fallback::day_bounds(
                        self,
                        usage_settings.display_zone.as_deref(),
                        now,
                    );
                    let used_today = crate::budget::count_pool_turns_since(
                        self._report.budget(),
                        project_id,
                        &reading.quota.runtime_or_route_id,
                        &pool_key,
                        day_start,
                    )
                    .unwrap_or(0);
                    let retry_at = wefton_usage_rules::present::quota_utc_timestamp(
                        std::time::UNIX_EPOCH + std::time::Duration::from_millis(day_end),
                    );
                    if used_today >= limit {
                        let hold = quota::fallback::cap_hold(
                            project_id,
                            &reading.quota.runtime_or_route_id,
                            &pool_key,
                            used_today,
                            limit,
                            day_end,
                        );
                        fields.insert("hint".into(), JsonValue::String(hold.hint));
                    }
                    let state = if used_today >= limit {
                        "held"
                    } else {
                        "active"
                    };
                    fields.insert("mode".to_string(), JsonValue::String("fallback".into()));
                    fields.insert("pool_id".into(), JsonValue::String(pool_key.clone()));
                    fields.insert("pool".to_string(), JsonValue::String(pool_key));
                    fields.insert(
                        "reason".to_string(),
                        JsonValue::String("usage_unreadable".into()),
                    );
                    fields.insert(
                        "used".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(used_today)),
                    );
                    fields.insert(
                        "limit".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(limit)),
                    );
                    fields.insert("state".to_string(), JsonValue::String(state.into()));
                    fields.insert("retryAt".to_string(), JsonValue::String(retry_at));
                }
            }
            use wefton_usage_rules::default_pools;
            let runtime = &reading.quota.runtime_or_route_id;
            let lifted = super::pacing_lifted(self._state.as_ref(), project_id, runtime, now)?;
            let automatic = default_pools::automatic_pacing(runtime, &usage_settings) && !lifted;
            let line = automatic
                .then(|| {
                    default_pools::line(runtime, &reading.quota.window, reading.reset_at_utc, now)
                })
                .flatten();
            let no_reading = row.source == crate::status_tokens::StatusRowSource::Unknown;
            // Whether any account of this program has been read: an empty row
            // of a program that was read says nothing of its own.
            let read_once = snapshots.iter().any(|s| {
                s.binding.runtime_or_route_id == *runtime && !s.last_good_readings.is_empty()
            });
            let age = now
                .duration_since(reading.observed_at_utc)
                .ok()
                .filter(|_| !no_reading);
            fields.insert(
                "age_secs".into(),
                age.map_or(JsonValue::Null, |v| {
                    JsonValue::Number(JsonNumber::Unsigned(v.as_secs()))
                }),
            );
            if no_reading {
                fields.insert("measured_at".into(), JsonValue::Null);
                if let Some(binding) = bindings.iter().find(|b| {
                    b.opaque_source_binding == reading.quota.opaque_source_id
                        && b.runtime_or_route_id == *runtime
                        && b.selected_at != std::time::UNIX_EPOCH
                }) {
                    fields.insert(
                        "selected_at".into(),
                        JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(
                            binding.selected_at,
                        )),
                    );
                }
                let is_fallback = fields.get("mode") == Some(&JsonValue::String("fallback".into()));
                let has_reader = source_families.iter().any(|f| f.runtime == *runtime);
                if !is_fallback && !has_reader {
                    fields.insert(
                        "reason".into(),
                        JsonValue::String("usage_error_text_only".into()),
                    );
                }
            }
            fields.insert(
                "line_used_percent".into(),
                number(
                    if reserve_pct > 0.0
                        && !default_pools::unknown_codex_window(runtime, &reading.quota.window)
                    {
                        Some(100.0 - reserve_pct)
                    } else {
                        line
                    },
                ),
            );
            let rule = match line {
                Some(70.0) if default_pools::short_window(&reading.quota.window) => {
                    "min_remaining_30"
                }
                Some(_) if reading.quota.window == "weekly" => "weekly_even_pace_plus_10",
                Some(_) => "even_pace_plus_10",
                None if reserve_pct > 0.0
                    && !default_pools::unknown_codex_window(runtime, &reading.quota.window) =>
                {
                    "configured_reserve"
                }
                None => "exhaustion",
            };
            fields.insert("line".into(), JsonValue::String(rule.into()));
            fields
                .entry("pool_id".to_owned())
                .or_insert_with(|| JsonValue::String(format!("{runtime}#{}", reading.quota.pool)));
            let snapshot = snapshots.iter().find(|s| {
                s.binding.runtime_or_route_id == *runtime
                    && s.binding.opaque_source_binding == reading.quota.opaque_source_id
            });
            let verdict = snapshot
                .filter(|_| usage_settings.block_on_exhausted)
                .and_then(|s| {
                    quota::saved_window_hold(
                        reading,
                        s,
                        &s.binding,
                        reserve_pct,
                        automatic,
                        lifted,
                        now,
                    )
                });
            let held_by_read = verdict.is_some();
            if let Some(hold) = verdict {
                fields.insert(
                    "hold_until".into(),
                    hold.until.map_or(JsonValue::Null, |at| {
                        JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(at))
                    }),
                );
            }
            use crate::runtime_holds::HoldKind;
            let active = holds
                .iter()
                .filter(|h| {
                    wefton_contracts::model_ids::SeatPool::reading_covers_hold(
                        runtime,
                        reading.quota.model_scope.as_deref(),
                        &catalog,
                        h.pool(),
                        h.quota_group(),
                    )
                })
                .min_by_key(|h| (matches!(h.kind, HoldKind::Rate { .. }), h.quota_group()));
            if let Some(hold) = active {
                let (reason, until) = match hold.kind {
                    HoldKind::Quota { reset_at } => ("runtime_quota_held", reset_at),
                    HoldKind::Rate {
                        next_eligible,
                        retry_after,
                        ..
                    } => (
                        "runtime_rate_held",
                        Some(next_eligible.max(retry_after.unwrap_or(0))),
                    ),
                };
                fields.insert("hold_reason".into(), JsonValue::String(reason.into()));
                fields.insert(
                    "quota_group".into(),
                    JsonValue::String(hold.quota_group().into()),
                );
                let reset = until
                    .and_then(|ms| {
                        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))
                    })
                    .map_or(JsonValue::Null, |at| {
                        JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(at))
                    });
                fields.insert("hold_until".into(), reset.clone());
                if reading.reset_at_utc.is_none() {
                    fields.insert("reset_at_utc".into(), reset.clone());
                    fields.insert("reset".into(), reset);
                }
                if no_reading {
                    fields.insert(
                        "age_secs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(
                            now_ms.saturating_sub(hold.set_at) / 1000,
                        )),
                    );
                }
            }
            let held = active.is_some()
                || held_by_read
                || fields.get("state") == Some(&JsonValue::String("held".into()));
            // A source that only its turns report has not failed when its last
            // report is old.
            if !held
                && cfg!(target_os = "linux")
                && !wefton_usage_rules::read_parse::probe_beside_turns(runtime).0
                && !wefton_usage_rules::read_parse::read_between_turns(runtime)
                && source_families.iter().any(|f| f.runtime == *runtime)
                && reading.used_percent.is_some()
                && now
                    .duration_since(reading.observed_at_utc)
                    .is_ok_and(|age| age.as_secs() > crate::read_state::GOOD_READING_SECS)
            {
                let at = wefton_usage_rules::present::quota_utc_timestamp(reading.observed_at_utc);
                // A failure saved from an earlier probe is not what is wrong.
                if matches!(fields.get("reason"), Some(JsonValue::String(reason)) if !reason.starts_with("usage_"))
                {
                    fields.insert(
                        "reason".into(),
                        JsonValue::String("usage_last_reported_by_turn".into()),
                    );
                }
                fields.insert(
                    "hint".into(),
                    JsonValue::String(format!(
                        "{runtime}: last reported by a turn at {at} / {runtime}：最後一次由回合回報於 {at}"
                    )),
                );
            }
            let binding = snapshots.iter().map(|s| &s.binding).find(|b| {
                b.runtime_or_route_id == *runtime
                    && b.opaque_source_binding == reading.quota.opaque_source_id
            });
            let mut notes = Vec::new();
            if let Some(binding) = binding
                && let Some((mode, used_cents)) =
                    crate::read_state::pay_as_you_go_setting(&self._state, binding)?
            {
                fields.insert("pay_as_you_go".into(), JsonValue::String(mode.clone()));
                if let Some(cents) = used_cents {
                    fields.insert(
                        "pay_as_you_go_used_cents".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            cents,
                        )),
                    );
                }
                add_billing_notes(&mut notes, runtime, &mode);
            }
            let has_reader = source_families.iter().any(|f| f.runtime == *runtime);
            let failed = snapshots.iter().find(|s| {
                s.binding.runtime_or_route_id == *runtime
                    && s.binding.opaque_source_binding == reading.quota.opaque_source_id
                    && s.health.latest_attempt.status
                        == wefton_contracts::usage_records::ReadAttemptStatus::Failed
            });
            if wefton_usage_rules::read_parse::read_between_turns(runtime) {
                if let Some(snapshot) = failed {
                    let code = snapshot
                        .health
                        .latest_attempt
                        .reason
                        .as_deref()
                        .unwrap_or("usage_read_failed");
                    let (en, zh) = wefton_usage_rules::answers::failure_text(runtime, code);
                    let since = crate::read_state::unreadable_since(snapshot)
                        .map(|(at, _)| wefton_usage_rules::present::quota_utc_timestamp(at));
                    match since {
                        Some(at) => notes.push(format!(
                            "{runtime}: not readable since {at} ({en}) / {runtime}：自 {at} 起讀不到（{zh}）"
                        )),
                        None => notes.push(format!("{runtime}: {en} / {runtime}：{zh}")),
                    }
                } else if no_reading && !read_once && !no_limit {
                    notes.push(format!(
                        "{runtime}: not read yet. Its usage is read between turns and before the first turn. / {runtime}：尚未讀取。用量會在第一回合之前與回合之間讀取。"
                    ));
                }
            } else if no_reading && !has_reader {
                notes.push(format!(
                    "{runtime}: this program does not tell wefton its usage; work goes on. / {runtime}：這個程式不向 wefton 提供用量；工作照常進行。"
                ));
            }
            if let Some(snapshot) = snapshots.iter().find(|s| {
                s.binding.runtime_or_route_id == *runtime
                    && s.binding.opaque_source_binding == reading.quota.opaque_source_id
            }) {
                for pool in crate::read_state::unreadable_pools(&self._state, &snapshot.binding)? {
                    notes.push(format!(
                        "{runtime}: not readable, holds nothing: {pool} / {runtime}：讀不懂、不會暫停任何工作：{pool}"
                    ));
                }
                for model in
                    quota::model_group::models_without_group(self, project_id, runtime, snapshot)
                {
                    notes.push(format!(
                        "{runtime}: group not known for this model: {model}; nothing holds it / {runtime}：不知道這個模型屬於哪一組：{model}；不會暫停它"
                    ));
                }
            }
            if !notes.is_empty() {
                if let Some(JsonValue::String(hint)) = fields.get("hint") {
                    notes.insert(0, hint.clone());
                }
                fields.insert("hint".into(), JsonValue::String(notes.join(" | ")));
            }
            if held && !fields.contains_key("hint") {
                let used = reading
                    .used_percent
                    .map_or_else(|| "?".into(), wefton_usage_rules::present::shown_percent);
                let until = match fields
                    .get("hold_until")
                    .or_else(|| fields.get("reset_at_utc"))
                {
                    Some(JsonValue::String(at)) => at.clone(),
                    _ => "unknown / 未知".into(),
                };
                let why = match fields.get("hold_reason") {
                    Some(JsonValue::String(reason)) => reason.clone(),
                    _ if reading.used_percent.is_some_and(|v| v >= 100.0) => "used_up".into(),
                    _ if reserve_pct > 0.0 => "configured_reserve".into(),
                    _ => "usage_pacing".into(),
                };
                let mut command = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "runtime-hold",
                    "clear",
                ])
                .flag("pool", runtime);
                if why == "usage_pacing" {
                    command = command.flag("project", project_id).flag("for", "6h");
                }
                let window = &reading.quota.window;
                let command = command.flag_raw("actor", "human:<name>").to_string();
                fields.insert(
                    "hint".into(),
                    JsonValue::String(format!(
                        "Pool {runtime} is held ({why}): {window} {used} used, until {until}. To go on now: {command} / 配額池 {runtime} 暫停（{why}）：{window} 已用 {used}，到 {until}。現在就繼續：{command}"
                    )),
                );
            }
            if has_reader
                && (held
                    || failed.is_some()
                    || age.is_some_and(|d| d.as_secs() > crate::read_state::GOOD_READING_SECS))
            {
                let hint = crate::quota_note::hint(
                    project_id,
                    runtime,
                    (!no_reading).then_some(reading),
                    now,
                );
                if let Some(JsonValue::String(text)) = fields.get_mut("hint") {
                    text.push(' ');
                    text.push_str(&hint);
                } else {
                    fields.insert("hint".into(), JsonValue::String(hint));
                }
            }
            fields.insert("held".into(), JsonValue::Bool(held));
            fields.insert(
                "state".into(),
                JsonValue::String(if held { "held" } else { "active" }.into()),
            );
            row_values.push(JsonValue::Object(fields));
        }
        let reminder_kinds = crate::pacing_compose::reminder_kinds()
            .into_iter()
            .map(|entry| {
                let thresholds = entry
                    .thresholds
                    .into_iter()
                    .map(|(key, value)| (key, JsonValue::Number(JsonNumber::Float(value))))
                    .collect();
                JsonValue::Object(
                    [
                        ("kind".to_owned(), JsonValue::String(entry.kind)),
                        ("thresholds".to_owned(), JsonValue::Object(thresholds)),
                    ]
                    .into(),
                )
            })
            .collect::<Vec<_>>();
        let mut status_map: std::collections::BTreeMap<String, JsonValue> = [
            (
                "project_id".to_string(),
                JsonValue::String(project_id.to_string()),
            ),
            (
                "checked_at".to_string(),
                JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(now)),
            ),
            ("rows".to_string(), JsonValue::Array(row_values.clone())),
            (
                "reminder_kinds".to_string(),
                JsonValue::Array(reminder_kinds),
            ),
        ]
        .into_iter()
        .collect();
        if let Some(JsonValue::Object(fallback_row)) = row_values
            .iter()
            .find(|v| matches!(v, JsonValue::Object(m) if m.get("mode") == Some(&JsonValue::String("fallback".into()))))
        {
            for key in ["mode", "pool", "reason", "used", "limit", "state", "retryAt"] {
                if let Some(val) = fallback_row.get(key) {
                    status_map.insert(key.to_string(), val.clone());
                }
            }
        } else if let Some(JsonValue::Object(live_row)) = row_values
            .iter()
            .find(|v| matches!(v, JsonValue::Object(m) if m.get("mode") == Some(&JsonValue::String("live".into()))))
        {
            for key in ["mode", "pool", "remaining", "reserve", "pace", "reset"] {
                if let Some(val) = live_row.get(key) {
                    status_map.insert(key.to_string(), val.clone());
                }
            }
        }
        Ok(JsonValue::Object(status_map))
    }
}

fn add_billing_notes(notes: &mut Vec<String>, runtime: &str, mode: &str) {
    if wefton_usage_rules::answers::pay_as_you_go_is_on(mode)
        || wefton_usage_rules::answers::grok_reports_no_monthly_cap(runtime, mode)
    {
        notes.push(quota::paid_beyond_plan_text(runtime, mode));
    }
}

#[cfg(test)]
mod round8_review_tests {
    #[test]
    fn grok_no_monthly_cap_hint_is_appended_once() {
        let mut notes = Vec::new();
        super::add_billing_notes(&mut notes, "xai.grok", "unlimited");
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains(wefton_usage_rules::answers::GROK_NO_MONTHLY_CAP_EN));
    }
}

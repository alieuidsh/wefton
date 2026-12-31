use super::{max_quota_rows_per_evaluation, max_rendered_candidates};
fn pace_percent_text(value: Option<f64>) -> String {
    match value.filter(|v| v.is_finite()) {
        Some(v) => wefton_usage_rules::present::shown_percent(v),
        None => "not known".to_string(),
    }
}

fn pace_percent_text_zh(value: Option<f64>) -> String {
    match value.filter(|v| v.is_finite()) {
        Some(v) => wefton_usage_rules::present::shown_percent(v),
        None => "不知道".to_string(),
    }
}

fn pace_body_text(
    pool: &str,
    window: &str,
    used: Option<f64>,
    remaining: Option<f64>,
    reset_at: Option<std::time::SystemTime>,
) -> String {
    let pool = wefton_usage_rules::digest_view::escape_value(pool);
    let window = wefton_usage_rules::digest_view::escape_value(window);
    let reset = reset_at.map_or_else(
        || "not known".to_string(),
        wefton_usage_rules::present::quota_utc_timestamp,
    );
    let reset_zh = if reset_at.is_some() {
        reset.clone()
    } else {
        "不知道".to_string()
    };
    let past_line = used.filter(|v| v.is_finite()).is_some_and(|v| v > 70.0);
    let raw = format!(
        "Usage pace reminder: pool {pool} window {window} is burning faster than its adaptive allowance (used {}, remaining {}); resets at {reset} (reason: usage_pace_over_allowance){} / 用量步調提醒：配額池 {pool} 窗口 {window} 的消耗速度高於自適應額度（已用 {}，剩餘 {}）；重設時間為 {reset_zh}（原因：usage_pace_over_allowance）{}",
        pace_percent_text(used),
        pace_percent_text(remaining),
        if past_line {
            "; pacing setting: usage.pacing.enabled"
        } else {
            ""
        },
        pace_percent_text_zh(used),
        pace_percent_text_zh(remaining),
        if past_line {
            "；步調設定：usage.pacing.enabled"
        } else {
            ""
        },
    );
    wefton_usage_rules::present::usage_notice_line(&raw).unwrap_or(raw)
}

pub(super) fn render_pace_body(
    candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
) -> Option<String> {
    let is_pacing = matches!(
        candidate.key,
        wefton_contracts::usage_outcome_records::UsageNoticeKey::Pacing { .. }
    );
    if !is_pacing
        && candidate.kind != wefton_contracts::usage_outcome_records::UsageNoticeKind::Fast
    {
        return None;
    }
    let latest = candidate
        .evidence_snapshot
        .readings
        .iter()
        .max_by_key(|r| (r.observed_at_utc, r.sequence))?;
    Some(pace_body_text(
        &latest.quota.pool,
        &latest.quota.window,
        latest.used_percent,
        latest.remaining_percent,
        candidate.reset_at.or(latest.reset_at_utc),
    ))
}

fn fnv_hex(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn notice_key_text(key: &wefton_contracts::usage_outcome_records::UsageNoticeKey) -> String {
    use std::fmt::Write;
    use wefton_contracts::usage_outcome_records::UsageNoticeKey;
    let mut identity = String::new();
    let mut push = |part: &str| {
        let _ = write!(&mut identity, "{}:{}", part.len(), part);
    };
    match key {
        UsageNoticeKey::ReadHealth {
            project_id,
            source_binding,
            normalized_reason,
            failure_episode_id,
        } => {
            for part in [
                "read-health",
                project_id.as_str(),
                source_binding.as_str(),
                normalized_reason.as_str(),
                failure_episode_id.as_str(),
            ] {
                push(part);
            }
        }
        UsageNoticeKey::Pacing {
            kind,
            quota,
            quota_episode_id,
        } => {
            for part in [
                "pacing",
                match kind {
                    wefton_contracts::usage_outcome_records::PacingKind::Fast => "fast",
                    wefton_contracts::usage_outcome_records::PacingKind::Slow => "slow",
                    wefton_contracts::usage_outcome_records::PacingKind::Unused => "unused",
                },
                quota.project_id.as_str(),
                quota.runtime_or_route_id.as_str(),
                quota.opaque_source_id.as_str(),
                quota.pool.as_str(),
                quota.window.as_str(),
                quota.model_scope.as_deref().unwrap_or(""),
                quota_episode_id.as_str(),
            ] {
                push(part);
            }
        }
        UsageNoticeKey::Digest {
            project_id,
            digest_id,
        } => {
            for part in ["digest", project_id.as_str(), digest_id.as_str()] {
                push(part);
            }
        }
        UsageNoticeKey::Legacy { identity: value } => {
            for part in ["legacy", value.as_str()] {
                push(part);
            }
        }
        UsageNoticeKey::Composite { identity: value } => {
            for part in ["composite", value.as_str()] {
                push(part);
            }
        }
        UsageNoticeKey::Routing {
            project_id,
            identity: value,
        } => {
            for part in ["routing", project_id.as_str(), value.as_str()] {
                push(part);
            }
        }
    }
    identity
}

fn notice_project(key: &wefton_contracts::usage_outcome_records::UsageNoticeKey) -> Option<String> {
    use wefton_contracts::usage_outcome_records::UsageNoticeKey;
    match key {
        UsageNoticeKey::ReadHealth { project_id, .. } => Some(project_id.clone()),
        UsageNoticeKey::Pacing { quota, .. } => Some(quota.project_id.clone()),
        UsageNoticeKey::Digest { project_id, .. } => Some(project_id.clone()),
        UsageNoticeKey::Routing { project_id, .. } => Some(project_id.clone()),
        UsageNoticeKey::Legacy { .. } | UsageNoticeKey::Composite { .. } => None,
    }
}

fn pacing_settings_for(
    compose: &crate::pacing_compose::PacingCompose,
    project_id: &str,
) -> wefton_usage_rules::pacing_settings::PacingSettings {
    use wefton_feature_ports::projects::ProjectService;
    use wefton_foundation::core_error::JsonValue;
    let defaults = wefton_usage_rules::pacing_settings::usage_defaults().pacing;
    let Ok(limits) = compose._services.effective_project_limits(project_id) else {
        return defaults;
    };
    let JsonValue::Object(map) = &limits else {
        return defaults;
    };
    match wefton_usage_rules::pacing_settings::resolve_usage_settings(map.get("usage")) {
        Ok(settings) => settings.pacing,
        Err(_) => defaults,
    }
}

pub fn evaluate_pacing(
    compose: &crate::pacing_compose::PacingCompose,
    project_id: &str,
    evaluation_id: &str,
    now: std::time::SystemTime,
) -> Result<
    Vec<wefton_contracts::usage_outcome_records::PacingCandidate>,
    wefton_foundation::core_error::WeftonError,
> {
    use std::collections::{BTreeMap, BTreeSet};
    use wefton_contracts::usage_outcome_records::{
        CandidateEvidence, NoticeDestinationRole, PacingCandidate, PacingKind, UsageNoticeKey,
        UsageNoticeKind,
    };
    use wefton_feature_ports::agents::AgentService;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if project_id.is_empty() || evaluation_id.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "project and evaluation id are required / 專案與評估編號為必填".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("usage_pacing_evaluation_invalid".into()),
            )]),
        });
    }
    let bindings = compose._services.bindings(project_id)?;
    let settings = pacing_settings_for(compose, project_id);
    let mut groups: BTreeMap<
        String,
        (
            wefton_contracts::usage_records::QuotaIdentity,
            Vec<wefton_contracts::usage_records::QuotaReading>,
        ),
    > = BTreeMap::new();
    let mut scanned: u64 = 0;
    let cap = max_quota_rows_per_evaluation();
    'outer: for binding in &bindings {
        let Ok(snapshot) = compose._reads.snapshot(binding) else {
            continue;
        };
        let mut seen: BTreeSet<(i128, u64, String)> = BTreeSet::new();
        let mut combined: Vec<wefton_contracts::usage_records::QuotaReading> = Vec::new();
        for reading in snapshot
            .history
            .iter()
            .chain(snapshot.readings.iter())
            .chain(snapshot.last_good_readings.iter())
        {
            let millis = reading
                .observed_at_utc
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i128)
                .unwrap_or(0);
            if !seen.insert((millis, reading.sequence, reading.record_id.clone())) {
                continue;
            }
            combined.push(reading.clone());
            scanned += 1;
            if scanned > cap {
                break 'outer;
            }
        }
        for reading in combined {
            let mut key_text = String::new();
            for part in [
                reading.quota.project_id.as_str(),
                reading.quota.runtime_or_route_id.as_str(),
                reading.quota.opaque_source_id.as_str(),
                reading.quota.pool.as_str(),
                reading.quota.window.as_str(),
                reading.quota.model_scope.as_deref().unwrap_or(""),
                reading.quota_episode_id.as_str(),
            ] {
                key_text.push_str(&format!("{}:{}", part.len(), part));
            }
            groups
                .entry(key_text)
                .or_insert_with(|| (reading.quota.clone(), Vec::new()))
                .1
                .push(reading);
        }
    }
    let mut candidates = Vec::new();
    for (_key, (quota, mut readings)) in groups {
        if candidates.len() as u64 >= max_rendered_candidates() {
            break;
        }
        readings.sort_by_key(|r| (r.observed_at_utc, r.sequence));
        let Some(latest) = readings.last().cloned() else {
            continue;
        };
        if latest.quota_episode_id.is_empty() {
            continue;
        }
        let Some(reset_at) = latest.reset_at_utc else {
            continue;
        };
        let remaining = latest
            .remaining_percent
            .or_else(|| latest.used_percent.map(|used| 100.0 - used));
        let Some(remaining_value) = remaining.filter(|v| v.is_finite()) else {
            continue;
        };
        let reserve = wefton_usage_rules::pacing_settings::reserve_percent_for(
            &settings,
            &quota.runtime_or_route_id,
        ) as f64;
        let pace_readings: Vec<wefton_usage_rules::pace_line::PaceReading> = readings
            .iter()
            .filter_map(|r| {
                r.used_percent.filter(|v| v.is_finite()).map(|used| {
                    wefton_usage_rules::pace_line::PaceReading {
                        observed_at: r.observed_at_utc,
                        used_percent: used,
                    }
                })
            })
            .collect();
        let window = wefton_usage_rules::pace_line::PaceWindow {
            window: quota.window.clone(),
            remaining_percent: remaining_value,
            reserve_percent: reserve,
            reset_at: Some(reset_at),
        };
        let line = wefton_usage_rules::pace_line::window_line(&window, &pace_readings, now);
        if line.status != wefton_usage_rules::pace_line::PaceStatus::OverPace {
            continue;
        }
        let pace_key = wefton_usage_rules::notify_once::pace_key(
            &quota.runtime_or_route_id,
            &quota.pool,
            &quota.window,
            reset_at,
            0,
        );
        let pace_key_text = wefton_usage_rules::notify_once::notify_once_key(
            wefton_usage_rules::notify_once::NotifyOnceKind::Pace,
            &pace_key,
        );
        let mut evidence_readings = readings;
        evidence_readings
            .dedup_by(|a, b| a.observed_at_utc == b.observed_at_utc && a.sequence == b.sequence);
        let evidence_count = evidence_readings.len().min(64);
        let evidence_readings: Vec<_> =
            evidence_readings.split_off(evidence_readings.len() - evidence_count);
        candidates.push(PacingCandidate {
            key: UsageNoticeKey::Pacing {
                kind: PacingKind::Fast,
                quota: quota.clone(),
                quota_episode_id: latest.quota_episode_id.clone(),
            },
            kind: UsageNoticeKind::Fast,
            body: pace_body_text(
                &quota.pool,
                &quota.window,
                latest.used_percent,
                latest.remaining_percent,
                Some(reset_at),
            ),
            evidence_snapshot: CandidateEvidence {
                evaluation_id: evaluation_id.to_string(),
                observed_at_utc: now,
                readings: evidence_readings,
                binding_health: None,
                forecast: compose._forecasts.forecast(&quota).ok(),
                eligibility: None,
                unused_annotations: None,
                evidence_refs: vec![format!("pace-key:{pace_key_text}")],
            },
            created_at_utc: now,
            destination_role: NoticeDestinationRole::CurrentLeader,
            initial_wake_request: true,
            reset_at: Some(reset_at),
            latest_presentation_at: None,
        });
    }
    Ok(candidates)
}

pub fn submit_candidate(
    compose: &crate::pacing_compose::PacingCompose,
    candidate: &wefton_contracts::usage_outcome_records::PacingCandidate,
) -> Result<
    wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
    wefton_foundation::core_error::WeftonError,
> {
    use std::collections::BTreeMap;
    use wefton_contracts::usage_outcome_records::{
        UsageDeliveryReceipt, UsageDeliveryStatus, UsageNoticeKind,
    };
    use wefton_feature_ports::agents::AgentService;
    use wefton_feature_ports::usage::UsageService as _;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::InsertRecord;
    let body_text = compose.notice_body(candidate)?;
    let Some(project_id) = notice_project(&candidate.key).filter(|p| !p.is_empty()) else {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "usage notice has no project / 用量提醒缺少專案".into(),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("usage_notice_project_unknown".into()),
                ),
                (
                    "message_zh_tw".into(),
                    JsonValue::String("用量提醒缺少專案".into()),
                ),
            ]),
        });
    };
    let leader = compose._services.current_leader(&project_id)?;
    let Some(leader_id) = leader.filter(|id| !id.is_empty()) else {
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "no current leader for this project / 此專案目前沒有領導者".into(),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("usage_leader_unavailable".into()),
                ),
                (
                    "message_zh_tw".into(),
                    JsonValue::String("此專案目前沒有領導者".into()),
                ),
            ]),
        });
    };
    let local_id = format!("usage-notice-{}", fnv_hex(&notice_key_text(&candidate.key)));
    let receipt_for = |leader: &str| UsageDeliveryReceipt {
        key: candidate.key.clone(),
        local_record_id: local_id.clone(),
        status: UsageDeliveryStatus::Accepted,
        accepted_at: Some(candidate.created_at_utc),
        delivered_at: None,
        presented_at: None,
        current_leader_id: Some(leader.to_string()),
        covered_keys: Vec::new(),
        covered_interval_ids: Vec::new(),
        wake_requested_at: candidate
            .initial_wake_request
            .then_some(candidate.created_at_utc),
        gate_refusal_reason: None,
        expired: false,
        late_discovery: false,
        reason: None,
    };
    let store = compose._state.project_store(&project_id)?;
    if let Some(existing) = store.get("usage-pace-notices", &local_id)? {
        let existing_leader = match existing.fields.get("leader_id") {
            Some(JsonValue::String(text)) => text.clone(),
            _ => leader_id.clone(),
        };
        return Ok(receipt_for(&existing_leader));
    }
    let from = compose
        ._services
        .bindings(&project_id)
        .ok()
        .and_then(|bindings| {
            bindings
                .into_iter()
                .find_map(|binding| binding.agent_id)
                .filter(|id| !id.is_empty())
        })
        .unwrap_or_else(|| leader_id.clone());
    let reason = match candidate.kind {
        UsageNoticeKind::Fast => "usage_pace_over_allowance",
        UsageNoticeKind::Digest => "usage_digest_ready",
        UsageNoticeKind::ReadHealth => "usage_read_health",
        _ => "usage_notice_ready",
    };
    let mut body = BTreeMap::new();
    body.insert("text".to_string(), JsonValue::String(body_text));
    body.insert("reason".to_string(), JsonValue::String(reason.into()));
    if let Some(reading) = candidate
        .evidence_snapshot
        .readings
        .iter()
        .max_by_key(|r| (r.observed_at_utc, r.sequence))
    {
        body.insert(
            "pool".to_string(),
            JsonValue::String(reading.quota.pool.clone()),
        );
        body.insert(
            "window".to_string(),
            JsonValue::String(reading.quota.window.clone()),
        );
    }
    if let Some(reset_at) = candidate.reset_at {
        body.insert(
            "reset_at".to_string(),
            JsonValue::String(wefton_usage_rules::present::quota_utc_timestamp(reset_at)),
        );
    }
    let input = wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: project_id.clone(),
        from,
        to: leader_id.clone(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body,
        idempotency_key: local_id.clone(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    };
    compose._messages.send(&input)?;
    let record = InsertRecord {
        id: local_id.clone(),
        fields: BTreeMap::from([
            (
                "project_id".to_string(),
                JsonValue::String(project_id.clone()),
            ),
            (
                "leader_id".to_string(),
                JsonValue::String(leader_id.clone()),
            ),
            ("reason".to_string(), JsonValue::String(reason.into())),
        ]),
    };
    match store.insert("usage-pace-notices", &record) {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Conflict => {
            if store.get("usage-pace-notices", &local_id)?.is_none() {
                return Err(error);
            }
        }
        Err(error) => return Err(error),
    }
    Ok(receipt_for(&leader_id))
}
pub fn submit_composite(
    _compose: &crate::pacing_compose::PacingCompose,
    _composite: &wefton_contracts::usage_outcome_records::CompositeUsageCandidate,
) -> Result<
    wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "usage_composite_not_in_first_release".into(),
            ),
        )]),
    })
}

pub fn recheck_applicability(
    _compose: &crate::pacing_compose::PacingCompose,
    _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    _now: std::time::SystemTime,
) -> Result<
    Vec<wefton_usage_rules::pacing_keys::PartApplicability>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "usage_applicability_not_in_first_release".into(),
            ),
        )]),
    })
}

pub fn escalate_deadline(
    _compose: &crate::pacing_compose::PacingCompose,
    _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    _latest_presentation_at: std::time::SystemTime,
    _now: std::time::SystemTime,
) -> Result<
    Option<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "usage_pacing_escalation_not_in_first_release".into(),
            ),
        )]),
    })
}

#[cfg(test)]
mod pace_setting_tests {
    use super::pace_body_text;

    fn body(used: Option<f64>) -> String {
        pace_body_text("main", "5h", used, Some(20.0), None)
    }

    #[test]
    fn pace_notice_past_70_names_pacing_setting_once_per_language() {
        let text = body(Some(70.5));
        assert_eq!(text.matches("usage.pacing.enabled").count(), 2, "{text}");
    }

    #[test]
    fn pace_notice_at_or_below_70_hides_pacing_setting() {
        for used in [None, Some(0.0), Some(70.0)] {
            let text = body(used);
            assert!(
                !text.contains("usage.pacing.enabled"),
                "used={used:?}: {text}"
            );
        }
    }
}

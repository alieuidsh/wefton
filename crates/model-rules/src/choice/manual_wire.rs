use super::manual_source::{task, tier};
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_feature_ports::model_choice::{
    EffectiveChoice, Gate, GateKind, GateOutcome, ProposedChoice, RequestedChoice, SelectionSource,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};

fn object(items: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        items
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn optional(value: Option<&str>) -> JsonValue {
    value.map_or(JsonValue::Null, string)
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn requested(value: &RequestedChoice) -> JsonValue {
    object(vec![
        ("task_type", task(value.task_type.as_ref())),
        ("tier", tier(value.tier.as_ref())),
        ("runtime_key", optional(value.runtime_key.as_deref())),
        ("model", optional(value.model.as_deref())),
        ("effort", optional(value.effort.as_deref())),
        ("require_tier", JsonValue::Bool(value.require_tier)),
        ("task_class", optional(value.task_class.as_deref())),
    ])
}

fn effective(value: &EffectiveChoice) -> JsonValue {
    object(vec![
        ("task_type", task(value.task_type.as_ref())),
        ("tier", tier(value.tier.as_ref())),
        ("runtime_key", string(&value.runtime_key)),
        ("model", optional(value.model.as_deref())),
        ("cli_id", optional(value.cli_id.as_deref())),
        (
            "catalog_identity_reason",
            optional(value.catalog_identity_reason.as_deref()),
        ),
        ("effort", optional(value.effort.as_deref())),
    ])
}

pub(super) fn time(value: SystemTime) -> Option<String> {
    let millis: i128 = match value.duration_since(UNIX_EPOCH) {
        Ok(duration) => i128::try_from(duration.as_millis()).ok()?,
        Err(error) => {
            let duration = error.duration();
            let rounded = duration
                .as_nanos()
                .checked_add(999_999)?
                .checked_div(1_000_000)?;
            -i128::try_from(rounded).ok()?
        }
    };
    let days = millis.div_euclid(86_400_000);
    let day_ms = millis.rem_euclid(86_400_000);
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    if !(0..=9999).contains(&year) {
        return None;
    }
    let hour = day_ms / 3_600_000;
    let minute = day_ms / 60_000 % 60;
    let second = day_ms / 1_000 % 60;
    let fraction = day_ms % 1_000;
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{fraction:03}Z"
    ))
}

fn gate(value: &Gate) -> Option<JsonValue> {
    let kind = match value.gate {
        GateKind::Authority => "authority",
        GateKind::BindingValidity => "binding_validity",
        GateKind::ModelValidity => "model_validity",
        GateKind::Sensitivity => "sensitivity",
        GateKind::Session => "session",
        GateKind::Quota => "quota",
        GateKind::Budget => "budget",
        GateKind::ReviewDiversity => "review_diversity",
    };
    let outcome = match value.outcome {
        GateOutcome::Pass => "pass",
        GateOutcome::Held => "held",
        GateOutcome::Refused => "refused",
        GateOutcome::Unknown => "unknown",
        GateOutcome::NotApplicable => "not_applicable",
    };
    let reset = match value.reset_at {
        Some(value) => string(&time(value)?),
        None => JsonValue::Null,
    };
    Some(object(vec![
        ("gate", string(kind)),
        ("owner", string(&value.owner)),
        ("revision", number(value.revision)),
        ("outcome", string(outcome)),
        ("project_id", string(&value.project_id)),
        ("actor", string(&value.actor)),
        ("runtime_key", string(&value.runtime_key)),
        (
            "canonical_model_id",
            optional(value.canonical_model_id.as_deref()),
        ),
        ("binding_id", string(&value.binding_id)),
        ("task_id", optional(value.task_id.as_deref())),
        ("request_scope", string(&value.request_scope)),
        ("record_id", string(&value.record_id)),
        ("evaluation_id", string(&value.evaluation_id)),
        ("observed_at", string(&time(value.observed_at)?)),
        ("valid_until", string(&time(value.valid_until)?)),
        ("reason", string(&value.reason)),
        ("reset_at", reset),
    ]))
}

pub(super) fn body(value: &ProposedChoice) -> Option<JsonValue> {
    let source = match value.selection_source {
        SelectionSource::HumanDispatch => "human_dispatch",
        SelectionSource::HumanTask => "human_task",
        SelectionSource::LeaderExplicit => "leader_explicit",
        SelectionSource::Tuned => "tuned",
        SelectionSource::TaskMap => "task_map",
        SelectionSource::Legacy => "legacy",
        SelectionSource::RetainedF3 => "retained_f3",
        SelectionSource::ProductRetained => "product_retained",
        SelectionSource::UntieredFallback => "untiered_fallback",
        SelectionSource::Reconstructed => "reconstructed",
        SelectionSource::SpawnRecorded => "spawn_recorded",
    };
    let gates: Option<Vec<_>> = value.gate_outcomes.iter().map(gate).collect();
    Some(object(vec![
        ("version", number(u64::from(value.version))),
        ("stage", string("proposed")),
        ("project_id", string(&value.project_id)),
        ("task_id", optional(value.task_id.as_deref())),
        ("run_id", optional(value.run_id.as_deref())),
        ("requested", requested(&value.requested)),
        ("effective", effective(&value.effective)),
        ("recommended_tier", tier(value.recommended_tier.as_ref())),
        (
            "classification_reason",
            optional(value.classification_reason.as_deref()),
        ),
        ("tier_reason", optional(value.tier_reason.as_deref())),
        ("selection_source", string(source)),
        ("override_ref", optional(value.override_ref.as_deref())),
        ("actor", string(&value.actor)),
        ("policy_revision", number(value.policy_revision)),
        ("map_version", number(u64::from(value.map_version))),
        ("registry_revision", string(&value.registry_revision)),
        (
            "evidence_refs",
            JsonValue::Array(value.evidence_refs.iter().map(|s| string(s)).collect()),
        ),
        ("gate_outcomes", JsonValue::Array(gates?)),
        ("proposed_at", string(&time(value.proposed_at)?)),
    ]))
}

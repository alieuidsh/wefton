use super::{RoutingIdentity, RoutingPinScope, RoutingReviewKind, RoutingSnapshotV1, Tier};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const MAX_REVISION: u64 = 9_007_199_254_740_991;

fn error(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

fn id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value
            .chars()
            .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
}

fn optional_id(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| id(value))
}

fn identity(value: &RoutingIdentity, automatic: bool) -> bool {
    id(&value.runtime_key) && optional_id(&value.model) && (!automatic || value.model.is_some())
}

fn revision(value: Option<u64>) -> bool {
    value.is_none_or(|value| value <= MAX_REVISION)
}

fn time(value: SystemTime) -> bool {
    match value.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() < 253_402_300_800,
        Err(error) => error.duration() <= Duration::from_secs(62_167_219_200),
    }
}

fn class(value: &str) -> bool {
    matches!(value, "A" | "B" | "C" | "D")
}

fn adjacent(author: &Tier, reviewer: &Tier) -> bool {
    matches!(
        (author, reviewer),
        (Tier::Low, Tier::Mid) | (Tier::Mid, Tier::High) | (Tier::High, Tier::Top)
    )
}

fn pin_valid(pin: &super::RoutingPin, automatic: bool) -> bool {
    let scope = match &pin.scope {
        RoutingPinScope::Agent(agent) => id(agent),
        RoutingPinScope::Class(key) => class(key),
        RoutingPinScope::Project => true,
        RoutingPinScope::LegacySlot(slot) => id(&slot.project_id),
    };
    scope
        && (pin.model.is_some() || pin.effort.is_some())
        && pin
            .model
            .as_ref()
            .is_none_or(|model| identity(model, automatic))
        && optional_id(&pin.effort)
        && id(&pin.event_id)
        && pin.expires_at.is_none_or(time)
        && pin
            .reason
            .as_ref()
            .is_none_or(|reason| !reason.trim().is_empty() && reason.len() <= 2048)
}

fn valid(snapshot: &RoutingSnapshotV1) -> bool {
    if snapshot.task_map.version != 1
        || snapshot.settings_revision > MAX_REVISION
        || !revision(snapshot.decision_revision)
        || !optional_id(&snapshot.retained_request_ref)
        || !optional_id(&snapshot.audit_of)
        || !optional_id(&snapshot.tuning_pin_event_id)
        || snapshot.task_class.as_ref().is_some_and(|key| !class(key))
        || snapshot.class_map.len() != 4
        || !["A", "B", "C", "D"].iter().all(|key| {
            snapshot
                .class_map
                .get(*key)
                .is_some_and(|(author, reviewer)| adjacent(author, reviewer))
        })
    {
        return false;
    }
    if snapshot.retained_request_ref.is_none()
        && [
            Some(&snapshot.retained.runtime_key),
            snapshot.retained.model.as_ref(),
            snapshot.retained.cli_id.as_ref(),
            snapshot.retained.effort.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|value| value.len() > 256)
    {
        return false;
    }
    if let Some(scope) = &snapshot.automatic
        && (!id(&scope.project_id)
            || !id(&scope.agent_id)
            || !id(&scope.runtime_key)
            || snapshot.role.is_none()
            || snapshot.decision_revision.is_none())
    {
        return false;
    }
    if snapshot
        .effective_author
        .is_some_and(|index| usize::try_from(index).map_or(true, |i| i >= snapshot.authors.len()))
        || (snapshot.review_kind == RoutingReviewKind::StrongerCompanion
            && snapshot.audit_of.is_none())
        || snapshot
            .verified_companion
            .as_ref()
            .is_some_and(|value| !identity(value, snapshot.automatic.is_some()))
    {
        return false;
    }
    if let Some(provenance) = &snapshot.task_map.provenance
        && (!id(&provenance.actor)
            || !id(&provenance.event_id)
            || provenance.policy_revision > MAX_REVISION
            || !time(provenance.changed_at))
    {
        return false;
    }
    if snapshot
        .human_dimensions
        .iter()
        .enumerate()
        .any(|(index, item)| {
            snapshot
                .human_dimensions
                .iter()
                .take(index)
                .any(|other| other == item)
        })
        || snapshot.authors.iter().enumerate().any(|(index, author)| {
            !identity(&author.identity, snapshot.automatic.is_some())
                || !optional_id(&author.vendor)
                || snapshot
                    .authors
                    .iter()
                    .take(index)
                    .any(|other| other.identity == author.identity)
        })
        || snapshot
            .pins
            .iter()
            .any(|pin| !pin_valid(pin, snapshot.automatic.is_some()))
    {
        return false;
    }
    for list in [&snapshot.allowed_models, &snapshot.denied_models] {
        let mut seen = BTreeSet::new();
        if list.iter().any(|item| !id(item) || !seen.insert(item)) {
            return false;
        }
    }
    for (index, candidate) in snapshot.candidates.iter().enumerate() {
        if !identity(&candidate.identity, snapshot.automatic.is_some())
            || !revision(candidate.listing_revision)
            || !revision(candidate.channel_revision)
            || !optional_id(&candidate.vendor)
            || !optional_id(&candidate.research_task_id)
            || snapshot
                .candidates
                .iter()
                .take(index)
                .any(|other| other.identity == candidate.identity)
        {
            return false;
        }
        if let Some(efforts) = &candidate.efforts {
            let mut seen = BTreeSet::new();
            if !time(efforts.observed_at)
                || efforts
                    .levels
                    .iter()
                    .any(|level| !id(level) || !seen.insert(level))
                || !optional_id(&efforts.current)
                || !optional_id(&efforts.role_default)
            {
                return false;
            }
        }
        if let Some(tier) = &candidate.tier_provenance
            && (!id(&tier.source_ref) || !id(&tier.source_revision) || !time(tier.date))
        {
            return false;
        }
    }
    for (index, gate) in snapshot.gate_expectations.iter().enumerate() {
        if !identity(&gate.identity, snapshot.automatic.is_some())
            || !id(&gate.binding_id)
            || !id(&gate.request_scope)
            || !id(&gate.owner)
            || gate.revision > MAX_REVISION
            || snapshot.gate_expectations.iter().take(index).any(|other| {
                other.identity == gate.identity
                    && other.gate == gate.gate
                    && other.owner == gate.owner
            })
        {
            return false;
        }
    }
    true
}

pub(super) fn validate(
    snapshot: RoutingSnapshotV1,
) -> Result<super::ValidatedRoutingSnapshot, WeftonError> {
    if snapshot.version != 1 {
        return Err(error(
            "routing_snapshot_version",
            "Invalid routing snapshot version",
        ));
    }
    if !valid(&snapshot) {
        return Err(error(
            "routing_snapshot_invalid",
            "Invalid routing snapshot",
        ));
    }
    Ok(super::ValidatedRoutingSnapshot { _value: snapshot })
}

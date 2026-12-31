pub fn legacy_key(identity: &str) -> wefton_contracts::usage_outcome_records::UsageNoticeKey {
    wefton_contracts::usage_outcome_records::UsageNoticeKey::Legacy {
        identity: identity.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartApplicability {
    Applicable,
    NoLongerApplicable,
    ApplicabilityUnknown,
}

pub fn presentation_lead_minutes() -> u64 {
    60
}

pub fn latest_presentation_at(reset_at: std::time::SystemTime) -> std::time::SystemTime {
    reset_at - std::time::Duration::from_secs(presentation_lead_minutes() * 60)
}

pub fn covered_keys(
    parts: &crate::pacing_slow::CompositeParts,
) -> Vec<wefton_contracts::usage_outcome_records::UsageNoticeKey> {
    let mut keys: Vec<_> = parts
        .legacy
        .iter()
        .map(|part| legacy_key(&part.key))
        .collect();
    keys.extend(
        parts
            .slow
            .iter()
            .chain(parts.unused.iter())
            .map(|part| part.key.clone()),
    );
    keys
}

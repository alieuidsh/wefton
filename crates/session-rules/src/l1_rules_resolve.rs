use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::{
    ParsedL1, RuleConflict, RuleEntry, RuleLayer, RuleResolution, RuleStrength, normalize_value,
    parse_and_validate_l1, rule_error, valid_key,
};

/// Converts parsed L1 rules into [`RuleEntry`] rows for cross-layer conflict resolution.
pub fn l1_rule_entries(parsed: &ParsedL1, source: &str) -> Vec<RuleEntry> {
    parsed
        .rules
        .iter()
        .map(|rule| RuleEntry {
            id: rule.id.clone(),
            topic: rule.topic.clone(),
            layer: rule.strength.l1_layer(),
            strength: rule.strength,
            value: rule.text.clone(),
            source: source.to_string(),
            overrides_rule_id: None,
        })
        .collect()
}

/// Resolves rules from any combination of layers using the single fixed priority
/// order ([`super::RULE_PRECEDENCE_ORDER`]) and enforces rule-7 conflict semantics:
/// - deterministic in any input order
/// - same layer + same topic (duplicate or conflicting values) -> refused before launch
/// - L3 overriding an L1 safety/report rule -> refused before launch
/// - L3 overriding an L1 standard rule without naming that L1 rule id -> refused before launch
/// - L3 naming a valid L1 standard rule id -> L3 wins and conflict report names both sources
/// - no conflicts -> clean result with empty `conflicts`
pub fn resolve_rules(entries: &[RuleEntry]) -> Result<RuleResolution, WeftonError> {
    let mut sorted: Vec<RuleEntry> = entries.to_vec();
    sorted.sort_by(|a, b| {
        a.topic
            .cmp(&b.topic)
            .then_with(|| a.layer.cmp(&b.layer))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.value.cmp(&b.value))
    });

    let mut l1_by_id: BTreeMap<String, &RuleEntry> = BTreeMap::new();
    for entry in &sorted {
        if matches!(
            entry.layer,
            RuleLayer::L1SafetyOrReport | RuleLayer::L1Other
        ) && let Some(prev) = l1_by_id.insert(entry.id.clone(), entry)
        {
            return Err(rule_error(
                ErrorCode::Conflict,
                "rule_duplicate_id",
                &format!(
                    "Duplicate L1 rule id `{}` from `{}` and `{}`",
                    entry.id, prev.source, entry.source
                ),
                &format!(
                    "L1 規則編號 `{}` 重複（來源：`{}`、`{}`）",
                    entry.id, prev.source, entry.source
                ),
                &[
                    ("rule_id", JsonValue::String(entry.id.clone())),
                    ("source_a", JsonValue::String(prev.source.clone())),
                    ("source_b", JsonValue::String(entry.source.clone())),
                ],
            ));
        }
    }

    for entry in &sorted {
        if entry.layer != RuleLayer::L3Brief {
            continue;
        }
        if let Some(target_id) = entry.overrides_rule_id.as_deref() {
            let Some(target) = l1_by_id.get(target_id) else {
                return Err(rule_error(
                    ErrorCode::InvalidInput,
                    "l3_override_unknown_rule_id",
                    &format!(
                        "L3 brief (`{}`) names unknown L1 rule id `{target_id}`",
                        entry.source
                    ),
                    &format!(
                        "L3 工單（`{}`）指定了不存在的 L1 規則編號 `{target_id}`",
                        entry.source
                    ),
                    &[
                        ("rule_id", JsonValue::String(target_id.into())),
                        ("source", JsonValue::String(entry.source.clone())),
                    ],
                ));
            };
            if target.strength.is_protected() || target.layer == RuleLayer::L1SafetyOrReport {
                return Err(rule_error(
                    ErrorCode::Conflict,
                    "l1_protected_override_refused",
                    &format!(
                        "L3 brief (`{}`) cannot override protected L1 {} rule `{}` (`{}`); L1 safety/report wins",
                        entry.source,
                        target.strength.as_str(),
                        target.id,
                        target.source
                    ),
                    &format!(
                        "L3 工單（`{}`）不可覆蓋受保護的 L1 規則 `{}`（`{}`）；以 L1 安全與回報條為準",
                        entry.source, target.id, target.source
                    ),
                    &[
                        ("rule_id", JsonValue::String(target.id.clone())),
                        ("topic", JsonValue::String(target.topic.clone())),
                        (
                            "winner",
                            JsonValue::String(RuleLayer::L1SafetyOrReport.as_str().into()),
                        ),
                        ("source_a", JsonValue::String(target.source.clone())),
                        ("source_b", JsonValue::String(entry.source.clone())),
                    ],
                ));
            }
        }
    }

    let mut by_topic: BTreeMap<String, Vec<RuleEntry>> = BTreeMap::new();
    for entry in sorted {
        by_topic.entry(entry.topic.clone()).or_default().push(entry);
    }

    let mut winners = BTreeMap::new();
    let mut conflicts = Vec::new();

    for (topic, group) in by_topic {
        for pair in group.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if a.layer == b.layer {
                let same_val = normalize_value(&a.value) == normalize_value(&b.value);
                let (reason, en, zh) = if same_val {
                    (
                        "rule_duplicate_in_layer",
                        format!(
                            "Duplicate rule for topic `{topic}` in layer `{}` (`{}` and `{}`)",
                            a.layer.as_str(),
                            a.source,
                            b.source
                        ),
                        format!(
                            "層級 `{}` 中主題 `{topic}` 規則重複（來源：`{}`、`{}`）",
                            a.layer.as_str(),
                            a.source,
                            b.source
                        ),
                    )
                } else {
                    (
                        "rule_same_layer_conflict",
                        format!(
                            "Unresolvable conflict for topic `{topic}` in layer `{}` between `{}` and `{}`",
                            a.layer.as_str(),
                            a.source,
                            b.source
                        ),
                        format!(
                            "層級 `{}` 中主題 `{topic}` 規則衝突，無法以優先序裁決（來源：`{}`、`{}`）",
                            a.layer.as_str(),
                            a.source,
                            b.source
                        ),
                    )
                };
                return Err(rule_error(
                    ErrorCode::Conflict,
                    reason,
                    &en,
                    &zh,
                    &[
                        ("topic", JsonValue::String(topic)),
                        ("layer", JsonValue::String(a.layer.as_str().into())),
                        ("source_a", JsonValue::String(a.source.clone())),
                        ("source_b", JsonValue::String(b.source.clone())),
                    ],
                ));
            }
        }

        let l3 = group.iter().find(|e| e.layer == RuleLayer::L3Brief);
        let l1_protected = group
            .iter()
            .find(|e| e.layer == RuleLayer::L1SafetyOrReport);
        let l1_other = group.iter().find(|e| e.layer == RuleLayer::L1Other);

        if let (Some(l3), Some(l1)) = (l3, l1_protected)
            && normalize_value(&l3.value) != normalize_value(&l1.value)
        {
            return Err(rule_error(
                ErrorCode::Conflict,
                "l1_protected_override_refused",
                &format!(
                    "L3 brief (`{}`) contradicts protected L1 {} rule `{}` (`{}`) on topic `{topic}`; L1 safety/report wins",
                    l3.source,
                    l1.strength.as_str(),
                    l1.id,
                    l1.source
                ),
                &format!(
                    "L3 工單（`{}`）與受保護的 L1 規則 `{}`（`{}`）在主題 `{topic}` 衝突；以 L1 安全與回報條為準",
                    l3.source, l1.id, l1.source
                ),
                &[
                    ("topic", JsonValue::String(topic)),
                    ("rule_id", JsonValue::String(l1.id.clone())),
                    (
                        "winner",
                        JsonValue::String(RuleLayer::L1SafetyOrReport.as_str().into()),
                    ),
                    ("source_a", JsonValue::String(l1.source.clone())),
                    ("source_b", JsonValue::String(l3.source.clone())),
                ],
            ));
        }

        if let (Some(l3), Some(l1)) = (l3, l1_other)
            && normalize_value(&l3.value) != normalize_value(&l1.value)
            && l3.overrides_rule_id.as_deref() != Some(l1.id.as_str())
        {
            return Err(rule_error(
                ErrorCode::Conflict,
                "l3_override_missing_rule_id",
                &format!(
                    "L3 brief (`{}`) overrides L1 rule `{}` (`{}`) on topic `{topic}` without naming rule id `{}`",
                    l3.source, l1.id, l1.source, l1.id
                ),
                &format!(
                    "L3 工單（`{}`）欲覆蓋主題 `{topic}` 的 L1 規則 `{}`（`{}`），必須寫明規則編號 `{}`",
                    l3.source, l1.id, l1.source, l1.id
                ),
                &[
                    ("topic", JsonValue::String(topic)),
                    ("expected_rule_id", JsonValue::String(l1.id.clone())),
                    ("source_a", JsonValue::String(l1.source.clone())),
                    ("source_b", JsonValue::String(l3.source.clone())),
                ],
            ));
        }

        let winner = group[0].clone();
        let winner_norm = normalize_value(&winner.value);
        for other in &group[1..] {
            if normalize_value(&other.value) != winner_norm {
                conflicts.push(RuleConflict {
                    topic: topic.clone(),
                    winner_layer: winner.layer,
                    winner_source: winner.source.clone(),
                    winner_value: winner.value.clone(),
                    loser_layer: other.layer,
                    loser_source: other.source.clone(),
                    loser_value: other.value.clone(),
                    overridden_rule_id: winner.overrides_rule_id.clone(),
                });
            }
        }
        winners.insert(topic, winner);
    }

    Ok(RuleResolution { winners, conflicts })
}

fn parse_override_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("OVERRIDE ")?;
    let (id, value) = rest.split_once(':')?;
    let id = id.trim();
    if !valid_key(id) {
        return None;
    }
    let value = value.trim();
    let value = if value.is_empty() { "override" } else { value };
    Some((id.to_string(), value.to_string()))
}

/// Extracts explicit structured `OVERRIDE <l1-rule-id>: <text>` lines from an
/// L3 brief text. Free text (English, zh-TW, negated/agreeing statements, or
/// fenced examples) never produces a rule entry and never triggers a refusal.
pub fn extract_brief_rule_entries(
    brief_text: &str,
    l1: &ParsedL1,
    brief_source: &str,
) -> Vec<RuleEntry> {
    let mut entries = Vec::new();
    let mut counter = 0usize;
    let scan = wefton_contracts::directive_lines::fence_scan_of(brief_text);
    for (line, hidden) in brief_text.lines().zip(scan.hidden) {
        if hidden {
            continue;
        }
        if let Some((target_id, value)) = parse_override_line(line) {
            let topic = l1
                .rules
                .iter()
                .find(|rule| rule.id == target_id)
                .map(|rule| rule.topic.clone())
                .unwrap_or_else(|| format!("unknown_{target_id}"));
            counter += 1;
            entries.push(RuleEntry {
                id: format!("l3.override.{counter}"),
                topic,
                layer: RuleLayer::L3Brief,
                strength: RuleStrength::Standard,
                value,
                source: brief_source.to_string(),
                overrides_rule_id: Some(target_id),
            });
        }
    }

    entries
}

/// Validates an L1 role document and checks an L3 brief against it in one call
/// (production pre-launch gate).
pub fn check_session_rules(
    l1_text: &str,
    l1_source: &str,
    brief_text: &str,
    brief_source: &str,
    extra_entries: &[RuleEntry],
) -> Result<(ParsedL1, RuleResolution), WeftonError> {
    let parsed = parse_and_validate_l1(l1_text)?;
    let mut entries = l1_rule_entries(&parsed, l1_source);
    entries.extend(extract_brief_rule_entries(
        brief_text,
        &parsed,
        brief_source,
    ));
    entries.extend(extra_entries.iter().cloned());
    let resolution = resolve_rules(&entries)?;
    Ok((parsed, resolution))
}

/// Apply named brief winners to their original slots, preserving all other
/// bytes, then enforce the delivery limits again on the effective document.
fn effective_l1(
    text: &str,
    parsed: &ParsedL1,
    resolution: &RuleResolution,
) -> Result<String, WeftonError> {
    let mut lines: Vec<_> = text.split('\n').map(str::to_owned).collect();
    for rule in &parsed.rules {
        if let Some(winner) = resolution.winners.get(&rule.topic)
            && winner.layer == RuleLayer::L3Brief
            && winner.overrides_rule_id.as_deref() == Some(&rule.id)
        {
            let line = &mut lines[rule.line_number - 1];
            let header = line.split_once("] ").expect("validated L1 rule").0;
            *line = format!("{header}] {}", winner.value);
        }
    }
    let effective = lines.join("\n");
    parse_and_validate_l1(&effective)?;
    Ok(effective)
}

pub fn resolve_launch_l1(
    text: String,
    source: &str,
    brief: &str,
    brief_source: &str,
) -> Result<(String, RuleResolution), WeftonError> {
    let (parsed, resolution) = check_session_rules(&text, source, brief, brief_source, &[])?;
    let effective = if resolution.conflicts.is_empty() {
        text
    } else {
        effective_l1(&text, &parsed, &resolution)?
    };
    Ok((effective, resolution))
}

use super::{
    CatalogEntry, ModelAssignment, ModelAssignments, ModelPolicy, RoleAssignments, policy_error,
    policy_list_error, validate_policy_list,
};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
type Object = BTreeMap<String, JsonValue>;
type Result<T> = std::result::Result<T, WeftonError>;
fn invalid() -> WeftonError {
    policy_error(
        "policy_invalid",
        "policy needs a catalog array and an assignments object",
    )
}
fn object(v: &JsonValue) -> Result<&Object> {
    if let JsonValue::Object(o) = v {
        Ok(o)
    } else {
        Err(invalid())
    }
}
fn keys(o: &Object, allowed: &[&str]) -> Result<()> {
    for key in o.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(policy_error(
                "policy_invalid",
                &format!("unknown key in model policy: {key}"),
            ));
        }
    }
    Ok(())
}
fn string(v: Option<&JsonValue>) -> Result<String> {
    match v {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(invalid()),
    }
}
fn optional_string(v: Option<&JsonValue>) -> Result<Option<String>> {
    match v {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        _ => Err(invalid()),
    }
}
fn routing_id(v: Option<&JsonValue>) -> Result<String> {
    let value = string(v)?;
    if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(value)
}
fn routing_actor(v: Option<&JsonValue>) -> Result<String> {
    let value = routing_id(v)?;
    if !value
        .strip_prefix("human:")
        .is_some_and(|id| !id.trim().is_empty())
    {
        return Err(invalid());
    }
    Ok(value)
}
fn routing_reason(v: Option<&JsonValue>) -> Result<String> {
    let value = string(v)?;
    if value.trim().is_empty() {
        return Err(invalid());
    }
    Ok(value)
}
fn routing_revision(v: &JsonValue) -> Result<u64> {
    let revision = uint(v)?;
    if revision > 9_007_199_254_740_991 {
        return Err(invalid());
    }
    Ok(revision)
}
fn cell(v: &JsonValue, name: &str) -> Result<Option<ModelAssignment>> {
    if matches!(v, JsonValue::Null) {
        return Ok(None);
    }
    let bad = || {
        policy_error(
            "assignment_invalid",
            &format!("{name} must be null or {{model, effort}}"),
        )
    };
    let o = object(v).map_err(|_| bad())?;
    let model = string(o.get("model")).map_err(|_| bad())?;
    let effort = match o.get("effort") {
        Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        _ => return Err(bad()),
    };
    if model.trim().is_empty() {
        return Err(bad());
    }
    keys(o, &["model", "effort"])?;
    Ok(Some(ModelAssignment { model, effort }))
}
pub(super) fn decode(value: &JsonValue) -> Result<ModelPolicy> {
    let root = object(value)?;
    keys(
        root,
        &[
            "catalog",
            "assignments",
            "revision",
            "leaderAgentId",
            "agentOverrides",
            "updatedAt",
            "task_tier_map",
            "allowed_models",
            "denied_models",
        ],
    )?;
    let _ = optional_string(root.get("updatedAt"))?;
    let revision = match root.get("revision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => *n as u64,
        _ => return Err(invalid()),
    };
    let mut catalog = Vec::new();
    let Some(JsonValue::Array(rows)) = root.get("catalog") else {
        return Err(invalid());
    };
    for row in rows {
        let row = object(row)?;
        keys(
            row,
            &[
                "cli",
                "model",
                "efforts",
                "cliId",
                "price",
                "effort_multipliers",
                "tier_evidence",
                "tier_override",
                "available",
                "discovery_source",
                "raw_ids",
                "tier_provenance",
                "price_provenance",
                "usage_provenance",
                "research_state",
                "aliasFor",
                "probed_at",
                "binary_hash",
                "sign_in_hash",
            ],
        )?;
        let Some(JsonValue::Array(efforts)) = row.get("efforts") else {
            return Err(invalid());
        };
        let efforts = efforts
            .iter()
            .map(|v| string(Some(v)))
            .collect::<Result<Vec<_>>>()?;
        let effort_multipliers = match row.get("effort_multipliers") {
            None => None,
            Some(v) => {
                let mut out = BTreeMap::new();
                for (key, value) in object(v)? {
                    let n = match value {
                        JsonValue::Number(JsonNumber::Signed(n)) => *n as f64,
                        JsonValue::Number(JsonNumber::Unsigned(n)) => *n as f64,
                        JsonValue::Number(JsonNumber::Float(n)) if n.is_finite() => *n,
                        _ => return Err(invalid()),
                    };
                    out.insert(key.clone(), n);
                }
                Some(out)
            }
        };
        let price = row.get("price").map(price).transpose()?;
        let tier_evidence = optional(row.get("tier_evidence"), evidence)?;
        let tier_override = optional(row.get("tier_override"), tier_override)?;
        let metadata = super::catalog_metadata::decode(row)?;
        catalog.push(CatalogEntry {
            cli: string(row.get("cli"))?,
            model: string(row.get("model"))?,
            efforts,
            cli_id: row.get("cliId").map(|v| string(Some(v))).transpose()?,
            alias_for: metadata.alias_for,
            price,
            effort_multipliers,
            tier_evidence,
            tier_override,
            available: metadata.available,
            discovery_source: metadata.discovery_source,
            raw_ids: metadata.raw_ids,
            tier_provenance: metadata.tier_provenance,
            price_provenance: metadata.price_provenance,
            usage_provenance: metadata.usage_provenance,
            research_state: metadata.research_state,
            probed_at: metadata.probed_at,
            probed_binary_hash: metadata.probed_binary_hash,
            probed_sign_in: metadata.probed_sign_in,
        });
    }
    let assignments = object(root.get("assignments").ok_or_else(invalid)?)?;
    let leader = cell(
        assignments.get("leader").ok_or_else(|| {
            policy_error(
                "assignment_invalid",
                "assignments.leader is required (null or {model, effort})",
            )
        })?,
        "assignments.leader",
    )?;
    let mut runtimes = BTreeMap::new();
    for (cli, roles) in assignments {
        if cli == "leader" {
            continue;
        }
        let roles = object(roles).map_err(|_| {
            policy_error(
                "assignment_invalid",
                &format!("assignments.{cli} must be an object of roles"),
            )
        })?;
        keys(roles, &["leader", "worker", "reviewer"])?;
        let get = |role: &str| -> Result<Option<ModelAssignment>> {
            let name = format!("assignments.{cli}.{role}");
            cell(
                roles.get(role).ok_or_else(|| {
                    policy_error("assignment_role_missing", &format!("{name} is missing"))
                })?,
                &name,
            )
        };
        runtimes.insert(
            cli.clone(),
            RoleAssignments {
                leader: get("leader")?,
                worker: get("worker")?,
                reviewer: get("reviewer")?,
            },
        );
    }
    let mut agent_overrides = BTreeMap::new();
    if let Some(overrides) = root.get("agentOverrides") {
        for (id, value) in object(overrides)? {
            let name = format!("agentOverrides.{id}");
            let assignment = cell(value, &name)?.ok_or_else(|| {
                policy_error(
                    "assignment_invalid",
                    &format!("{name} must be null or {{model, effort}}"),
                )
            })?;
            agent_overrides.insert(id.clone(), assignment);
        }
    }
    let task_tier_map = optional(root.get("task_tier_map"), tier_map)?;
    let leader_agent_id = optional_string(root.get("leaderAgentId"))?;
    let allowed_models = policy_list(root.get("allowed_models"), "allowed_models")?;
    let denied_models = policy_list(root.get("denied_models"), "denied_models")?;
    Ok(ModelPolicy {
        catalog,
        assignments: ModelAssignments { leader, runtimes },
        leader_agent_id,
        agent_overrides,
        task_tier_map,
        revision,
        allowed_models,
        denied_models,
    })
}

fn policy_list(value: Option<&JsonValue>, key: &str) -> Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let JsonValue::Array(items) = value else {
        return Err(policy_list_error(key, 0));
    };
    let mut members = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let JsonValue::String(member) = item else {
            return Err(policy_list_error(key, index));
        };
        members.push(member.clone());
    }
    validate_policy_list(key, &members)?;
    Ok(members)
}

fn optional<T>(v: Option<&JsonValue>, parse: fn(&JsonValue) -> Result<T>) -> Result<Option<T>> {
    match v {
        None | Some(JsonValue::Null) => Ok(None),
        Some(value) => parse(value).map(Some),
    }
}
fn required<'a>(o: &'a Object, key: &str) -> Result<&'a JsonValue> {
    o.get(key).ok_or_else(invalid)
}
fn uint(v: &JsonValue) -> Result<u64> {
    match v {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Ok(*n),
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Ok(*n as u64),
        _ => Err(invalid()),
    }
}
fn number(v: &JsonValue) -> Result<f64> {
    let value = match v {
        JsonValue::Number(JsonNumber::Unsigned(n)) => *n as f64,
        JsonValue::Number(JsonNumber::Signed(n)) => *n as f64,
        JsonValue::Number(JsonNumber::Float(n)) => *n,
        _ => return Err(invalid()),
    };
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(invalid())
    }
}
fn price(v: &JsonValue) -> Result<crate::prices::ModelPrice> {
    use crate::prices::{ModelPrice, PriceVerified};
    let o = object(v)?;
    keys(
        o,
        &[
            "input_per_mtok",
            "cached_input_per_mtok",
            "output_per_mtok",
            "currency",
            "source",
            "fetched_at",
            "verified",
        ],
    )?;
    let verified = match required(o, "verified")? {
        JsonValue::Bool(true) => PriceVerified::Yes,
        JsonValue::Bool(false) => PriceVerified::No,
        JsonValue::String(s) if s == "free-route" => PriceVerified::FreeRoute,
        _ => return Err(invalid()),
    };
    let cached = match required(o, "cached_input_per_mtok")? {
        JsonValue::Null => None,
        v => Some(number(v)?),
    };
    Ok(ModelPrice {
        input_per_mtok: number(required(o, "input_per_mtok")?)?,
        cached_input_per_mtok: cached,
        output_per_mtok: number(required(o, "output_per_mtok")?)?,
        currency: string(o.get("currency"))?,
        source: string(o.get("source"))?,
        fetched_at: string(o.get("fetched_at"))?,
        verified,
    })
}
pub(crate) fn tier(v: &JsonValue) -> Result<wefton_feature_ports::model_choice::Tier> {
    use wefton_feature_ports::model_choice::Tier;
    match v {
        JsonValue::String(s) if s == "top" => Ok(Tier::Top),
        JsonValue::String(s) if s == "working" => Ok(Tier::Working),
        JsonValue::String(s) if s == "light" => Ok(Tier::Light),
        _ => Err(invalid()),
    }
}
pub(crate) fn time(v: &JsonValue) -> Result<std::time::SystemTime> {
    let text = string(Some(v))?;
    let b = text.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
    {
        return Err(invalid());
    }
    let digits = |start: usize, end: usize| -> Result<i64> {
        let mut n: i64 = 0;
        for c in &b[start..end] {
            if !c.is_ascii_digit() {
                return Err(invalid());
            }
            n = n
                .checked_mul(10)
                .and_then(|value| value.checked_add(i64::from(*c - b'0')))
                .ok_or_else(invalid)?;
        }
        Ok(n)
    };
    let year = digits(0, 4)?;
    let month = digits(5, 7)?;
    let day = digits(8, 10)?;
    let hour = digits(11, 13)?;
    let minute = digits(14, 16)?;
    let second = digits(17, 19)?;
    let millis = digits(20, 23)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let limit = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(invalid()),
    };
    if day < 1 || day > limit || hour > 23 || minute > 59 || second > 59 {
        return Err(invalid());
    }
    let y = year
        .checked_sub(i64::from(month <= 2))
        .ok_or_else(invalid)?;
    let era = y.div_euclid(400);
    let yoe = y
        .checked_sub(era.checked_mul(400).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    let mp = month
        .checked_add(if month > 2 { -3 } else { 9 })
        .ok_or_else(invalid)?;
    let month_days = mp
        .checked_mul(153)
        .and_then(|value| value.checked_add(2))
        .ok_or_else(invalid)?
        / 5;
    let days = era
        .checked_mul(146097)
        .and_then(|value| {
            yoe.checked_mul(365)
                .and_then(|year_days| value.checked_add(year_days))
        })
        .and_then(|value| value.checked_add(yoe / 4))
        .and_then(|value| value.checked_sub(yoe / 100))
        .and_then(|value| value.checked_add(month_days))
        .and_then(|value| value.checked_add(day))
        .and_then(|value| value.checked_sub(1))
        .and_then(|value| value.checked_sub(719468))
        .ok_or_else(invalid)?;
    let total_ms = days
        .checked_mul(24)
        .and_then(|value| value.checked_add(hour))
        .and_then(|value| value.checked_mul(3600))
        .and_then(|value| {
            minute
                .checked_mul(60)
                .and_then(|minutes| value.checked_add(minutes))
        })
        .and_then(|value| value.checked_add(second))
        .and_then(|value| value.checked_mul(1000))
        .and_then(|value| value.checked_add(millis))
        .ok_or_else(invalid)?;
    let duration = std::time::Duration::from_millis(total_ms.unsigned_abs());
    if total_ms >= 0 {
        std::time::UNIX_EPOCH.checked_add(duration)
    } else {
        std::time::UNIX_EPOCH.checked_sub(duration)
    }
    .ok_or_else(invalid)
}
pub(super) fn evidence(v: &JsonValue) -> Result<wefton_feature_ports::model_choice::TierEvidence> {
    use wefton_feature_ports::model_choice::{TierConfidence, TierEvidence, TierEvidenceSource};
    let o = object(v)?;
    keys(
        o,
        &[
            "tier",
            "source",
            "source_ref",
            "observed_at",
            "revised_at",
            "rule",
            "version",
            "confidence",
        ],
    )?;
    let source = match string(o.get("source"))?.as_str() {
        "registry" => TierEvidenceSource::Registry,
        "discovery" => TierEvidenceSource::Discovery,
        _ => return Err(invalid()),
    };
    let confidence = match string(o.get("confidence"))?.as_str() {
        "curated" => TierConfidence::Curated,
        "declared" => TierConfidence::Declared,
        _ => return Err(invalid()),
    };
    Ok(TierEvidence {
        tier: super::catalog_metadata::tier(required(o, "tier")?)?,
        source,
        source_ref: routing_id(o.get("source_ref"))?,
        observed_at: time(required(o, "observed_at")?)?,
        revised_at: time(required(o, "revised_at")?)?,
        rule: routing_id(o.get("rule"))?,
        version: routing_id(o.get("version"))?,
        confidence,
    })
}
pub(super) fn tier_override(
    v: &JsonValue,
) -> Result<wefton_feature_ports::model_choice::TierOverride> {
    use wefton_feature_ports::model_choice::TierOverride;
    let o = object(v)?;
    keys(
        o,
        &[
            "tier",
            "actor",
            "changed_at",
            "reason",
            "policy_revision",
            "event_id",
        ],
    )?;
    Ok(TierOverride {
        tier: super::catalog_metadata::tier(required(o, "tier")?)?,
        actor: routing_actor(o.get("actor"))?,
        changed_at: time(required(o, "changed_at")?)?,
        reason: routing_reason(o.get("reason"))?,
        policy_revision: routing_revision(required(o, "policy_revision")?)?,
        event_id: routing_id(o.get("event_id"))?,
    })
}
fn tier_map(v: &JsonValue) -> Result<wefton_feature_ports::model_choice::TaskTierMap> {
    use wefton_feature_ports::model_choice::{
        TaskTierMap, TaskTierMapEntries, TaskTierMapProvenance,
    };
    let o = object(v)?;
    keys(o, &["version", "entries", "provenance"])?;
    if uint(required(o, "version")?)? != 1 {
        return Err(invalid());
    }
    let e = object(required(o, "entries")?)?;
    keys(
        e,
        &[
            "design_draft",
            "review",
            "implementation",
            "test_run",
            "code_fix",
            "build",
            "mechanical_edit",
        ],
    )?;
    let entries = TaskTierMapEntries {
        design_draft: tier(required(e, "design_draft")?)?,
        review: tier(required(e, "review")?)?,
        implementation: tier(required(e, "implementation")?)?,
        test_run: tier(required(e, "test_run")?)?,
        code_fix: tier(required(e, "code_fix")?)?,
        build: tier(required(e, "build")?)?,
        mechanical_edit: tier(required(e, "mechanical_edit")?)?,
    };
    let provenance = match required(o, "provenance")? {
        JsonValue::Null => None,
        v => {
            let p = object(v)?;
            keys(p, &["actor", "changed_at", "policy_revision", "event_id"])?;
            Some(TaskTierMapProvenance {
                actor: routing_actor(p.get("actor"))?,
                changed_at: time(required(p, "changed_at")?)?,
                policy_revision: routing_revision(required(p, "policy_revision")?)?,
                event_id: routing_id(p.get("event_id"))?,
            })
        }
    };
    Ok(TaskTierMap {
        version: 1,
        entries,
        provenance,
    })
}

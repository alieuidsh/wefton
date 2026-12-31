mod catalog_metadata;
pub(crate) mod decode;
mod resolve;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelRole {
    Leader,
    Worker,
    Reviewer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAssignment {
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAssignments {
    pub leader: Option<crate::model_policy::ModelAssignment>,
    pub worker: Option<crate::model_policy::ModelAssignment>,
    pub reviewer: Option<crate::model_policy::ModelAssignment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAssignments {
    pub leader: Option<crate::model_policy::ModelAssignment>,
    pub runtimes: std::collections::BTreeMap<String, crate::model_policy::RoleAssignments>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelPolicy {
    pub catalog: Vec<crate::model_policy::CatalogEntry>,
    pub assignments: crate::model_policy::ModelAssignments,
    pub leader_agent_id: Option<String>,
    pub agent_overrides: std::collections::BTreeMap<String, crate::model_policy::ModelAssignment>,
    pub task_tier_map: Option<wefton_feature_ports::model_choice::TaskTierMap>,
    pub revision: u64,
    pub allowed_models: Vec<String>,
    pub denied_models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub cli: String,
    pub model: String,
    pub efforts: Vec<String>,
    pub cli_id: Option<String>,
    /// The canonical model name this entry keeps usable after its id moved
    /// under that name. Alias entries are never missing-marked while their
    /// target is listed; when the target goes, the alias goes with it.
    pub alias_for: Option<String>,
    pub price: Option<crate::prices::ModelPrice>,
    pub effort_multipliers: Option<std::collections::BTreeMap<String, f64>>,
    pub tier_evidence: Option<wefton_feature_ports::model_choice::TierEvidence>,
    pub tier_override: Option<wefton_feature_ports::model_choice::TierOverride>,
    pub available: Option<bool>,
    pub discovery_source: Option<String>,
    pub raw_ids: Vec<String>,
    pub tier_provenance: Option<wefton_foundation::core_error::JsonValue>,
    pub price_provenance: Option<wefton_foundation::core_error::JsonValue>,
    pub usage_provenance: Option<wefton_foundation::core_error::JsonValue>,
    pub research_state: Option<wefton_foundation::core_error::JsonValue>,
    /// When this row's list was last read, unix seconds. Session
    /// probes stamp it; rows that no probe ever wrote carry None.
    pub probed_at: Option<u64>,
    /// sha256 of the binary that answered the list, so a replaced
    /// binary re-asks even a young list. None where unknown.
    pub probed_binary_hash: Option<String>,
    /// sha256 of the sign-in file's bytes whose login answered the
    /// list, so a changed sign-in re-asks even a young list. The
    /// bytes themselves are never stored. None where unknown.
    pub probed_sign_in: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnChoice {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub catalog_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedPolicyKeys {
    pub assignments: Vec<String>,
    pub catalog: Vec<String>,
    pub leader_agent_id: bool,
}

pub fn decode_model_policy(
    _value: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::model_policy::ModelPolicy, wefton_foundation::core_error::WeftonError> {
    decode::decode(_value)
}

/// One row's tier override from its stored JSON, `None` when absent
/// or invalid: the lenient store reader keeps the row either way.
pub fn decode_tier_override_json(
    value: &wefton_foundation::core_error::JsonValue,
) -> Option<wefton_feature_ports::model_choice::TierOverride> {
    decode::tier_override(value).ok()
}

/// One row's tier evidence from its stored JSON, `None` when absent
/// or invalid: the lenient store reader keeps the row either way.
pub fn decode_tier_evidence_json(
    value: &wefton_foundation::core_error::JsonValue,
) -> Option<wefton_feature_ports::model_choice::TierEvidence> {
    decode::evidence(value).ok()
}

pub fn validate_model_policy(
    _policy: &crate::model_policy::ModelPolicy,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let policy = _policy;
    if policy
        .leader_agent_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return Err(policy_error(
            "policy_invalid",
            "leaderAgentId must be null or a non-empty string",
        ));
    }
    for entry in &policy.catalog {
        if entry.cli.trim().is_empty()
            || entry.model.trim().is_empty()
            || entry.efforts.iter().any(|e| e.trim().is_empty())
            || entry.cli_id.as_ref().is_some_and(|id| id.trim().is_empty())
            || entry
                .price
                .as_ref()
                .is_some_and(|price| !policy_valid_price(price))
            || entry.effort_multipliers.as_ref().is_some_and(|map| {
                map.iter().any(|(key, value)| {
                    !entry.efforts.contains(key) || !value.is_finite() || *value <= 0.0
                })
            })
        {
            return Err(policy_error(
                "catalog_entry_invalid",
                "each catalog entry needs cli, model and efforts; cliId and price are optional",
            ));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for entry in &policy.catalog {
        if !seen.insert((&entry.cli, &entry.model)) {
            return Err(policy_error(
                "catalog_duplicate",
                "catalog lists an entry twice",
            ));
        }
    }
    if let Some(cell) = &policy.assignments.leader {
        validate_cell(cell, &policy.catalog, None, "assignments.leader")?;
    }
    for (cli, roles) in &policy.assignments.runtimes {
        if !policy.catalog.iter().any(|entry| &entry.cli == cli) {
            return Err(policy_error(
                "assignment_cli_unknown",
                &format!(
                    "assignments.{cli}: no such CLI in the catalog; run wefton maintenance --project <id> --actor human:<name>, then set assignments"
                ),
            ));
        }
        for (role, cell) in [
            ("leader", &roles.leader),
            ("worker", &roles.worker),
            ("reviewer", &roles.reviewer),
        ] {
            if let Some(cell) = cell {
                validate_cell(
                    cell,
                    &policy.catalog,
                    Some(cli),
                    &format!("assignments.{cli}.{role}"),
                )?;
            }
        }
    }
    for (id, cell) in &policy.agent_overrides {
        if id.trim().is_empty() {
            return Err(policy_error(
                "policy_invalid",
                "agentOverrides keys must be agent ids",
            ));
        }
        check_cell(cell, &format!("agentOverrides.{id}"))?;
        let key = normalize(&cell.model);
        let rows: Vec<_> = policy
            .catalog
            .iter()
            .filter(|row| {
                normalize(&row.model) == key
                    || row.cli_id.as_ref().is_some_and(|id| normalize(id) == key)
            })
            .collect();
        if rows.is_empty() {
            return Err(policy_error(
                "model_not_in_catalog",
                &format!("agentOverrides.{id} uses a model absent from the catalog"),
            ));
        }
        if cell
            .effort
            .as_ref()
            .is_some_and(|effort| !rows.iter().any(|row| row.efforts.contains(effort)))
        {
            return Err(policy_error(
                "effort_not_in_model",
                &format!("agentOverrides.{id} uses an unsupported effort"),
            ));
        }
    }
    for (key, members) in [
        ("allowed_models", &policy.allowed_models),
        ("denied_models", &policy.denied_models),
    ] {
        validate_policy_list(key, members)?;
        for (index, member) in members.iter().enumerate() {
            let (runtime, model) = member.split_once('/').expect("validated member");
            let exact = policy
                .catalog
                .iter()
                .any(|row| row.cli == runtime && row.model == model);
            let folded = policy.catalog.iter().any(|row| {
                row.cli.eq_ignore_ascii_case(runtime) && row.model.eq_ignore_ascii_case(model)
            });
            if !exact && folded {
                return Err(policy_list_error(key, index));
            }
        }
    }
    Ok(())
}

fn policy_valid_price(price: &crate::prices::ModelPrice) -> bool {
    let valid_amount = |amount: f64| amount.is_finite() && (0.0..100_000.0).contains(&amount);
    if !valid_amount(price.input_per_mtok)
        || !valid_amount(price.output_per_mtok)
        || price
            .cached_input_per_mtok
            .is_some_and(|amount| !valid_amount(amount))
        || price.currency.len() != 3
        || !price.currency.bytes().all(|byte| byte.is_ascii_uppercase())
    {
        return false;
    }
    let source_valid = match &price.verified {
        crate::prices::PriceVerified::FreeRoute => !price.source.trim().is_empty(),
        _ => policy_https_url(&price.source),
    };
    if !source_valid {
        return false;
    }
    policy_price_time(&price.fetched_at)
}

pub(crate) fn policy_https_url(value: &str) -> bool {
    let cleaned: String = value
        .trim_matches(|c: char| c <= '\u{20}')
        .chars()
        .filter(|&c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let Some(rest) = cleaned.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let authority = match authority.rsplit_once('@') {
        Some(("" | ":", host)) => host,
        Some(_) => return false,
        None => authority,
    };
    if authority.is_empty() {
        return false;
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        if host.is_empty()
            || !host.contains(':')
            || !host
                .bytes()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, b':' | b'.'))
            || !policy_ipv6_literal(host)
        {
            return false;
        }
        let port = if suffix.is_empty() {
            None
        } else if let Some(port) = suffix.strip_prefix(':') {
            Some(port)
        } else {
            return false;
        };
        (host, port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        if host.is_empty() {
            return false;
        }
        let mut bytes = host.bytes();
        let mut decoded_host = String::new();
        while let Some(byte) = bytes.next() {
            let decoded = if byte == b'%' {
                let Some(high) = bytes.next().and_then(|b| char::from(b).to_digit(16)) else {
                    return false;
                };
                let Some(low) = bytes.next().and_then(|b| char::from(b).to_digit(16)) else {
                    return false;
                };
                let Some(decoded) = high.checked_mul(16).and_then(|v| v.checked_add(low)) else {
                    return false;
                };
                decoded
            } else {
                u32::from(byte)
            };
            if decoded > 127
                || decoded <= 32
                || decoded == 127
                || matches!(
                    decoded,
                    35 | 37 | 47 | 58 | 60 | 62 | 63 | 64 | 91 | 92 | 93 | 94 | 124
                )
            {
                return false;
            }
            decoded_host.push(char::from(decoded as u8).to_ascii_lowercase());
        }
        if !policy_ipv4_host_ok(&decoded_host) {
            return false;
        }
        (host, port)
    };
    if host.is_empty() {
        return false;
    }
    match port {
        None | Some("") => true,
        Some(port) => {
            port.len() <= 5
                && port.bytes().all(|c| c.is_ascii_digit())
                && port.parse::<u16>().is_ok()
        }
    }
}

fn policy_ipv4_host_ok(host: &str) -> bool {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 1 && parts.last().is_some_and(|last| last.is_empty()) {
        parts.pop();
    }
    let Some(last) = parts.last() else {
        return true;
    };
    let ends_in_number = (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
        || last
            .strip_prefix("0x")
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if !ends_in_number {
        return true;
    }
    if parts.len() > 4 {
        return false;
    }
    let mut numbers = Vec::with_capacity(parts.len());
    for part in &parts {
        let Some(number) = policy_ipv4_number(part) else {
            return false;
        };
        numbers.push(number);
    }
    let Some((last_number, leading)) = numbers.split_last() else {
        return false;
    };
    if leading.iter().any(|number| *number > 255) {
        return false;
    }
    let limit = 256u64.pow(4 - leading.len() as u32);
    *last_number < limit
}

fn policy_ipv4_number(part: &str) -> Option<u64> {
    if part.is_empty() {
        return None;
    }
    let (digits, radix) = if let Some(hex) = part.strip_prefix("0x") {
        (hex, 16)
    } else if let Some(octal) = part.strip_prefix('0').filter(|rest| !rest.is_empty()) {
        (octal, 8)
    } else {
        (part, 10)
    };
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, radix).ok()
}

fn policy_ipv6_literal(host: &str) -> bool {
    let (left, right, compressed) = match host.split_once("::") {
        Some((left, right)) if !right.contains("::") => (left, right, true),
        Some(_) => return false,
        None => (host, "", false),
    };
    if left.starts_with(':')
        || left.ends_with(':')
        || right.starts_with(':')
        || right.ends_with(':')
    {
        return false;
    }
    let mut parts = left
        .split(':')
        .filter(|part| !part.is_empty())
        .chain(right.split(':').filter(|part| !part.is_empty()))
        .peekable();
    let mut groups: usize = 0;
    while let Some(part) = parts.next() {
        let increment = if part.contains('.') {
            if parts.peek().is_some() || (compressed && right.is_empty()) {
                return false;
            }
            let octets: Vec<_> = part.split('.').collect();
            if octets.len() != 4
                || octets.iter().any(|octet| {
                    octet.is_empty()
                        || (octet.len() > 1 && octet.starts_with('0'))
                        || octet.len() > 3
                        || !octet.bytes().all(|c| c.is_ascii_digit())
                        || octet.parse::<u8>().is_err()
                })
            {
                return false;
            }
            2
        } else {
            if part.len() > 4 || !part.bytes().all(|c| c.is_ascii_hexdigit()) {
                return false;
            }
            1
        };
        let Some(count) = groups.checked_add(increment) else {
            return false;
        };
        groups = count;
        if groups > 8 {
            return false;
        }
    }
    if compressed { groups < 8 } else { groups == 8 }
}

fn policy_price_time(text: &str) -> bool {
    if !text.is_ascii() {
        return false;
    }
    let timestamp = if text.len() == 10 {
        format!("{text}T00:00:00.000Z")
    } else {
        let bytes = text.as_bytes();
        if bytes.len() < 20 {
            return false;
        }
        let base = &text[..19];
        let mut tail = &text[19..];
        if let Some(fraction) = tail.strip_prefix('.') {
            let count = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if count == 0 {
                return false;
            }
            tail = &fraction[count..];
        }
        let zone_valid = if tail == "Z" {
            true
        } else {
            let zone = tail.as_bytes();
            zone.len() == 6
                && matches!(zone[0], b'+' | b'-')
                && zone[3] == b':'
                && zone[1..3].iter().all(u8::is_ascii_digit)
                && zone[4..6].iter().all(u8::is_ascii_digit)
                && &tail[1..3] <= "23"
                && &tail[4..6] <= "59"
        };
        if !zone_valid {
            return false;
        }
        format!("{base}.000Z")
    };
    decode::time(&wefton_foundation::core_error::JsonValue::String(timestamp)).is_ok()
}

pub(crate) fn policy_error(
    reason: &str,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))]
            .into_iter()
            .collect(),
    }
}

fn policy_list_error(key: &str, index: usize) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{key} member at index {index} is invalid"),
        details: [
            (
                "reason".to_string(),
                JsonValue::String("limits_invalid".to_string()),
            ),
            ("key".to_string(), JsonValue::String(key.to_string())),
        ]
        .into_iter()
        .collect(),
    }
}

fn validate_policy_list(
    key: &str,
    members: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut seen = std::collections::BTreeSet::new();
    for (index, member) in members.iter().enumerate() {
        let Some((runtime, model)) = member.split_once('/') else {
            return Err(policy_list_error(key, index));
        };
        if runtime.is_empty()
            || model.is_empty()
            || runtime.trim() != runtime
            || model.trim() != model
            || member.contains('*')
            || !seen.insert(member)
        {
            return Err(policy_list_error(key, index));
        }
    }
    Ok(())
}

use wefton_foundation::name_bounds::is_js_space;

fn echoes_supplied(catalog: &str, supplied: &str) -> bool {
    !catalog.is_empty()
        && !supplied.is_empty()
        && (catalog.contains(supplied) || supplied.contains(catalog))
}

fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| !is_js_space(*c) && !matches!(c, '.' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn check_cell(
    cell: &ModelAssignment,
    location: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if cell.model.trim().is_empty() || cell.effort.as_ref().is_some_and(|e| e.trim().is_empty()) {
        return Err(policy_error(
            "assignment_invalid",
            &format!("{location} must be null or {{model, effort}}"),
        ));
    }
    Ok(())
}

fn validate_cell(
    cell: &ModelAssignment,
    catalog: &[CatalogEntry],
    cli: Option<&str>,
    location: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    check_cell(cell, location)?;
    let key = normalize(cell.model.trim_matches(is_js_space));
    let rows: Vec<_> = catalog
        .iter()
        .filter(|e| cli.is_none_or(|c| e.cli == c))
        .collect();
    let mut matches: Vec<_> = rows
        .iter()
        .copied()
        .filter(|e| normalize(&e.model) == key)
        .collect();
    if matches.is_empty() {
        matches = rows
            .iter()
            .copied()
            .filter(|e| {
                e.cli_id
                    .as_ref()
                    .is_some_and(|id| !id.is_empty() && normalize(id) == key)
            })
            .collect();
    }
    if matches.len() > 1 {
        let shown: Vec<_> = matches
            .iter()
            .map(|e| format!("{} {}", e.cli, e.model))
            .filter(|entry| {
                !echoes_supplied(entry, cell.model.as_str())
                    && cell
                        .effort
                        .as_deref()
                        .is_none_or(|value| !echoes_supplied(entry, value))
            })
            .collect();
        let listed = if shown.is_empty() {
            "withheld".to_owned()
        } else {
            shown.join(", ")
        };
        return Err(policy_error(
            "model_ambiguous",
            &format!(
                "{location} model name matches more than one catalog entry ({listed}); name it by the exact id of one of them (reason: model_ambiguous)"
            ),
        ));
    }
    let Some(entry) = matches.first() else {
        let names = rows
            .iter()
            .map(|e| match &e.cli_id {
                Some(id) if !id.is_empty() && id != &e.model => format!("{} ({id})", e.model),
                _ => e.model.clone(),
            })
            .filter(|name| {
                !echoes_supplied(name, cell.model.as_str())
                    && cell
                        .effort
                        .as_deref()
                        .is_none_or(|value| !echoes_supplied(name, value))
            })
            .collect::<Vec<_>>();
        let names = if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        };
        let scope = cli.map_or_else(
            || "is not in the catalog".to_string(),
            |c| format!("{c} does not list"),
        );
        return Err(policy_error(
            "model_not_in_catalog",
            &format!(
                "{location} uses a model name which {scope}; valid names: {names}; run wefton maintenance --project <id> --actor human:<name>, then set assignments"
            ),
        ));
    };
    if let Some(effort) = &cell.effort
        && !entry.efforts.contains(effort)
    {
        let supported = if echoes_supplied(&entry.model, cell.model.as_str())
            || echoes_supplied(&entry.model, effort)
        {
            "the selected model".to_owned()
        } else {
            entry.model.clone()
        };
        return Err(policy_error(
            "effort_not_in_model",
            &format!("{location} uses an effort not allowed for {supported}"),
        ));
    }
    Ok(())
}

pub fn resolve_assignment(
    _policy: &crate::model_policy::ModelPolicy,
    _runtime_id: &str,
    _role: crate::model_policy::ModelRole,
) -> Option<crate::model_policy::ModelAssignment> {
    resolve::assignment(_policy, _runtime_id, _role)
}

pub fn policy_turn_choice(
    _policy: &crate::model_policy::ModelPolicy,
    _runtime_id: &str,
    _role: crate::model_policy::ModelRole,
    _explicit: Option<&crate::model_policy::ModelAssignment>,
    _agent_override: Option<&crate::model_policy::ModelAssignment>,
) -> Result<crate::model_policy::TurnChoice, wefton_foundation::core_error::WeftonError> {
    resolve::turn_choice(_policy, _runtime_id, _role, _explicit, _agent_override)
}

pub fn changed_policy_keys(
    _before: &crate::model_policy::ModelPolicy,
    _after: &crate::model_policy::ModelPolicy,
) -> crate::model_policy::ChangedPolicyKeys {
    resolve::changed_keys(_before, _after)
}

pub fn default_model_policy() -> crate::model_policy::ModelPolicy {
    resolve::default_policy()
}

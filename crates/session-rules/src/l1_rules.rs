//! L1 role-rule bounds, fixed rule-8 precedence, and rule-7 conflict checking
//! (SPEC-V5 §A rules 1–8, SPEC-PM01, SR-PM-05).
//!
//! Pure domain module: zero filesystem, network, clock, or model calls.

use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Hard maximum total size of an L1 role instruction document, in bytes (v5 §A rule 6).
pub const L1_MAX_BYTES: usize = 4096;

/// Hard maximum number of rule slots in an L1 role instruction document (v5 §A rule 6).
pub const L1_MAX_RULES: usize = 12;

/// Hard maximum byte length of a single L1 rule line (v5 §A table & rule 6).
pub const L1_MAX_RULE_BYTES: usize = 240;

/// Maximum byte size of one on-demand L2 response page (8 KiB, v5 §A table).
pub const L2_PAGE_MAX_BYTES: usize = 8192;

/// Line 1 of every L1 role instruction document: rule 8 precedence order + L3 OVERRIDE rule
/// (English only: agent texts carry no Chinese). The repository AGENTS.md layer is named by
/// the host, which is why l1.data lets the agent follow it.
pub const L1_PRECEDENCE_LINE: &str = "Precedence: wefton hard gates > L1 safety & report > L3 (OVERRIDE <l1-rule-id>: <text> only) > repo AGENTS.md (named by the host) > L1 other";

/// Line 1 for a role that never sees the repository (the dispatcher works in its pack folder
/// only): the same order without the repository AGENTS.md layer (English only).
pub const L1_PRECEDENCE_LINE_NO_REPO: &str = "Precedence: wefton hard gates > L1 safety & report > L3 (OVERRIDE <l1-rule-id>: <text> only) > L1 other";

/// Fixed rule precedence layers from v5 §A rule 8, highest priority first.
///
/// Smaller ordinal = higher priority:
/// `WeftonHardGate > L1SafetyOrReport > L3Brief > RepoAgents > L1Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleLayer {
    WeftonHardGate = 0,
    L1SafetyOrReport = 1,
    L3Brief = 2,
    RepoAgents = 3,
    L1Other = 4,
}

impl RuleLayer {
    /// Stable machine identifier for this precedence layer.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WeftonHardGate => "wefton_hard_gate",
            Self::L1SafetyOrReport => "l1_safety_or_report",
            Self::L3Brief => "l3_brief",
            Self::RepoAgents => "repo_agents",
            Self::L1Other => "l1_other",
        }
    }
}

/// Single authoritative priority order used by every rule assembly point (v5 §A rule 8).
pub const RULE_PRECEDENCE_ORDER: [RuleLayer; 5] = [
    RuleLayer::WeftonHardGate,
    RuleLayer::L1SafetyOrReport,
    RuleLayer::L3Brief,
    RuleLayer::RepoAgents,
    RuleLayer::L1Other,
];

/// Strength tag carried by every L1 rule (v5 §A rules 7–8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleStrength {
    /// Protected safety boundary rule; cannot be overridden by L3 or repo instructions.
    Safety,
    /// Protected report/directive contract rule; cannot be overridden by L3 or repo instructions.
    Report,
    /// Standard operational rule (`L1 other`); L3 may override only by naming its rule id.
    Standard,
}

impl RuleStrength {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safety => "safety",
            Self::Report => "report",
            Self::Standard => "standard",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "safety" => Some(Self::Safety),
            "report" => Some(Self::Report),
            "standard" => Some(Self::Standard),
            _ => None,
        }
    }

    /// True when this rule sits in the protected `L1 safety & report` tier.
    pub const fn is_protected(self) -> bool {
        matches!(self, Self::Safety | Self::Report)
    }

    /// Maps an L1 rule's strength to its rule-8 precedence layer.
    pub const fn l1_layer(self) -> RuleLayer {
        match self {
            Self::Safety | Self::Report => RuleLayer::L1SafetyOrReport,
            Self::Standard => RuleLayer::L1Other,
        }
    }
}

/// How L1 reaches a runtime CLI (v5 §A table & rules 2/5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum L1DeliveryMode {
    /// Verified per-seat isolated instruction file staged before transport open.
    NativeFile,
    /// Unverified instruction-file isolation; prepend bounded L1 on turn 1 with signal.
    PrependFallback,
}

/// Returns the L1 delivery mode for `runtime_id` per the v5 §A verification table.
///
/// Only runtimes with a verified per-seat isolated instruction file mount use
/// [`L1DeliveryMode::NativeFile`]; unverified runtimes (`meta.muse`, `pi.pi`,
/// `xai.grok`, `cursor.cursor`, `google.agy`, etc.) retain prepend delivery.
pub fn delivery_mode_for_runtime(runtime_id: &str) -> L1DeliveryMode {
    match runtime_id {
        "openai.codex" => L1DeliveryMode::NativeFile,
        _ => L1DeliveryMode::PrependFallback,
    }
}

/// Returns the CLI-native instruction filename inside the isolated runtime state dir.
pub fn instruction_file_name(runtime_id: &str) -> Option<&'static str> {
    match delivery_mode_for_runtime(runtime_id) {
        L1DeliveryMode::NativeFile => match runtime_id {
            "openai.codex" => Some("AGENTS.md"),
            _ => None,
        },
        L1DeliveryMode::PrependFallback => None,
    }
}

/// One parsed L1 rule slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L1Rule {
    pub id: String,
    pub topic: String,
    pub strength: RuleStrength,
    pub text: String,
    pub line_bytes: usize,
    pub line_number: usize,
}

/// Result of parsing and validating an L1 document against v5 §A rules 6–8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedL1 {
    pub total_bytes: usize,
    pub rules: Vec<L1Rule>,
    pub pointer_line: String,
}

/// A rule contributed by any layer into session rule assembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleEntry {
    pub id: String,
    pub topic: String,
    pub layer: RuleLayer,
    pub strength: RuleStrength,
    pub value: String,
    pub source: String,
    /// Required when `layer == RuleLayer::L3Brief` overrides a non-protected L1 rule.
    pub overrides_rule_id: Option<String>,
}

/// One resolved cross-layer contradiction naming both sources and the winner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleConflict {
    pub topic: String,
    pub winner_layer: RuleLayer,
    pub winner_source: String,
    pub winner_value: String,
    pub loser_layer: RuleLayer,
    pub loser_source: String,
    pub loser_value: String,
    pub overridden_rule_id: Option<String>,
}

/// Deterministic output of cross-layer rule resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleResolution {
    /// Winning rule per topic key, in sorted topic order.
    pub winners: BTreeMap<String, RuleEntry>,
    /// Empty when there are no cross-layer conflicts (quiet clean check).
    pub conflicts: Vec<RuleConflict>,
}

fn rule_error(
    code: ErrorCode,
    reason: &str,
    en: &str,
    zh_tw: &str,
    extra: &[(&str, JsonValue)],
) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".into(), JsonValue::String(reason.into()));
    for (key, value) in extra {
        details.insert((*key).into(), value.clone());
    }
    WeftonError {
        code,
        message: format!("{en} / {zh_tw}"),
        details,
    }
}

fn valid_key(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

fn normalize_value(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Detects contradictory polarity between two rule statements when their topics
/// or normalized targets oppose each other.
fn polarity(text: &str) -> i8 {
    let lower = text.to_ascii_lowercase();
    let forbid = [
        "never ",
        "do not ",
        "don't ",
        "forbid",
        "must not ",
        "cannot ",
        "omit ",
        "disable ",
        "skip ",
        "no ",
    ];
    let require = ["always ", "must ", "require", "allow ", "enable ", "emit "];
    let has_forbid = forbid.iter().any(|p| lower.contains(p));
    let without_must_not = lower.replace("must not ", "");
    let has_require = require.iter().any(|p| without_must_not.contains(p));
    match (has_forbid, has_require) {
        (true, false) => -1,
        (false, true) => 1,
        _ => 0,
    }
}

/// Parses one structured L1 rule bullet:
/// `- [<id> | topic=<topic> | strength=<safety|report|standard>] <text>`
fn parse_rule_line(line: &str, line_number: usize) -> Result<L1Rule, WeftonError> {
    let invalid = |detail: &str| {
        rule_error(
            ErrorCode::InvalidInput,
            "l1_rule_format_invalid",
            &format!("L1 rule on line {line_number} is malformed ({detail})"),
            &format!("第 {line_number} 行 L1 規則格式不正確（{detail}）"),
            &[("line", JsonValue::String(line_number.to_string()))],
        )
    };
    let rest = line
        .strip_prefix("- [")
        .ok_or_else(|| invalid("expected `- [id | topic=... | strength=...] text`"))?;
    let (meta, body) = rest
        .split_once("] ")
        .ok_or_else(|| invalid("missing closing `] ` after rule header"))?;
    let parts: Vec<&str> = meta.split('|').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(invalid("header must have 3 `|`-separated fields"));
    }
    let id = parts[0];
    let topic = parts[1]
        .strip_prefix("topic=")
        .ok_or_else(|| invalid("missing `topic=` field"))?
        .trim();
    let strength_raw = parts[2]
        .strip_prefix("strength=")
        .ok_or_else(|| invalid("missing `strength=` field"))?
        .trim();
    if !valid_key(id) {
        return Err(invalid("invalid rule id"));
    }
    if !valid_key(topic) {
        return Err(invalid("invalid topic key"));
    }
    let strength = RuleStrength::parse(strength_raw)
        .ok_or_else(|| invalid("strength must be safety, report, or standard"))?;
    let body = body.trim();
    if body.is_empty() {
        return Err(invalid("rule text must not be empty"));
    }
    Ok(L1Rule {
        id: id.to_string(),
        topic: topic.to_string(),
        strength,
        text: body.to_string(),
        line_bytes: line.len(),
        line_number,
    })
}

/// Parses and validates an L1 role prompt against every bound and rule-7/8 invariant:
/// - total size `<= L1_MAX_BYTES` (4096 bytes)
/// - at most `L1_MAX_RULES` (12) rule slots
/// - each rule line `<= L1_MAX_RULE_BYTES` (240 bytes)
/// - line 1 equals [`L1_PRECEDENCE_LINE`], or [`L1_PRECEDENCE_LINE_NO_REPO`] for a role that
///   never sees the repository
/// - unique rule ids and topic keys; no duplicate or opposite rules
/// - exactly one on-demand L2 pointer line (`Details (L2`)
pub fn parse_and_validate_l1(text: &str) -> Result<ParsedL1, WeftonError> {
    if text.trim().is_empty() {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_empty",
            "L1 role instructions must not be empty",
            "L1 角色指示不可為空",
            &[],
        ));
    }
    if text.as_bytes().starts_with(&[0xef, 0xbb, 0xbf]) || text.as_bytes().contains(&b'\r') {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_encoding_invalid",
            "L1 role instructions must use LF line endings with no UTF-8 BOM",
            "L1 角色指示須使用 LF 換行且不含 UTF-8 BOM",
            &[],
        ));
    }
    if text.len() > L1_MAX_BYTES {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_too_large",
            &format!(
                "L1 role instructions are {} bytes, exceeding the {} byte hard limit",
                text.len(),
                L1_MAX_BYTES
            ),
            &format!(
                "L1 角色指示為 {} 位元組，超過 {} 位元組硬上限",
                text.len(),
                L1_MAX_BYTES
            ),
            &[
                ("bytes", JsonValue::String(text.len().to_string())),
                ("limit", JsonValue::String(L1_MAX_BYTES.to_string())),
            ],
        ));
    }
    let mut lines = text.lines().enumerate();
    let Some((_, first_line)) = lines.next() else {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_empty",
            "L1 role instructions must not be empty",
            "L1 角色指示不可為空",
            &[],
        ));
    };
    if first_line != L1_PRECEDENCE_LINE && first_line != L1_PRECEDENCE_LINE_NO_REPO {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_missing_precedence_line",
            "Line 1 of L1 must be the rule-8 precedence line",
            "L1 第 1 行必須是規則 8 的優先順序聲明",
            &[],
        ));
    }

    let mut rules = Vec::new();
    let mut pointer_lines = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_topics: BTreeMap<String, L1Rule> = BTreeMap::new();

    for (index, line) in lines {
        let line_number = index + 1;
        if line.trim_start().starts_with("- ") {
            let rule = parse_rule_line(line, line_number)?;
            if rule.line_bytes > L1_MAX_RULE_BYTES {
                return Err(rule_error(
                    ErrorCode::InvalidInput,
                    "l1_rule_too_large",
                    &format!(
                        "L1 rule `{}` is {} bytes, exceeding the {} byte per-rule limit",
                        rule.id, rule.line_bytes, L1_MAX_RULE_BYTES
                    ),
                    &format!(
                        "L1 規則 `{}` 為 {} 位元組，超過單條 {} 位元組上限",
                        rule.id, rule.line_bytes, L1_MAX_RULE_BYTES
                    ),
                    &[
                        ("rule_id", JsonValue::String(rule.id)),
                        ("bytes", JsonValue::String(rule.line_bytes.to_string())),
                        ("limit", JsonValue::String(L1_MAX_RULE_BYTES.to_string())),
                    ],
                ));
            }
            if !seen_ids.insert(rule.id.clone()) {
                return Err(rule_error(
                    ErrorCode::Conflict,
                    "l1_duplicate_rule_id",
                    &format!("Duplicate L1 rule id `{}`", rule.id),
                    &format!("L1 規則編號重複：`{}`", rule.id),
                    &[("rule_id", JsonValue::String(rule.id))],
                ));
            }
            if let Some(existing) = seen_topics.get(&rule.topic) {
                let opposite = polarity(&existing.text) != 0
                    && polarity(&rule.text) != 0
                    && polarity(&existing.text) != polarity(&rule.text);
                let (reason, en, zh) = if opposite {
                    (
                        "l1_opposite_rules",
                        format!(
                            "Opposite L1 rules on topic `{}` (`{}` vs `{}`)",
                            rule.topic, existing.id, rule.id
                        ),
                        format!(
                            "主題 `{}` 存在對立的 L1 規則（`{}` 與 `{}`）",
                            rule.topic, existing.id, rule.id
                        ),
                    )
                } else {
                    (
                        "l1_duplicate_topic",
                        format!(
                            "Duplicate L1 rule topic `{}` (`{}` and `{}`)",
                            rule.topic, existing.id, rule.id
                        ),
                        format!(
                            "主題 `{}` 存在重複的 L1 規則（`{}` 與 `{}`）",
                            rule.topic, existing.id, rule.id
                        ),
                    )
                };
                return Err(rule_error(
                    ErrorCode::Conflict,
                    reason,
                    &en,
                    &zh,
                    &[
                        ("topic", JsonValue::String(rule.topic)),
                        ("first_rule_id", JsonValue::String(existing.id.clone())),
                        ("second_rule_id", JsonValue::String(rule.id)),
                    ],
                ));
            }
            seen_topics.insert(rule.topic.clone(), rule.clone());
            rules.push(rule);
        } else if line.starts_with("Details (L2") {
            pointer_lines.push(line.to_string());
        }
    }

    if rules.is_empty() {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_empty",
            "L1 role instructions must define at least one rule",
            "L1 角色指示至少須定義一條規則",
            &[],
        ));
    }
    if rules.len() > L1_MAX_RULES {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_too_many_rules",
            &format!(
                "L1 role instructions define {} rules, exceeding the {} rule slot limit",
                rules.len(),
                L1_MAX_RULES
            ),
            &format!(
                "L1 角色指示定義了 {} 條規則，超過 {} 條硬上限",
                rules.len(),
                L1_MAX_RULES
            ),
            &[
                ("rules", JsonValue::String(rules.len().to_string())),
                ("limit", JsonValue::String(L1_MAX_RULES.to_string())),
            ],
        ));
    }
    if pointer_lines.len() != 1 {
        return Err(rule_error(
            ErrorCode::InvalidInput,
            "l1_missing_l2_pointer",
            "L1 role instructions must include exactly one `Details (L2...)` pointer line",
            "L1 角色指示必須包含且僅包含一行 `Details (L2...)` 按需查詢指引",
            &[],
        ));
    }
    Ok(ParsedL1 {
        total_bytes: text.len(),
        rules,
        pointer_line: pointer_lines.pop().unwrap_or_default(),
    })
}

#[path = "l1_rules_resolve.rs"]
mod resolve;
pub use resolve::*;

#[cfg(test)]
#[path = "l1_rules_tests.rs"]
mod tests;

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::l1_rules::L2_PAGE_MAX_BYTES;

/// Every non-leader agent role profile that ships an L1 prompt and L2 protocol details.
/// The `leader` role is user-side and has no embedded agent prompt (`prompt("leader") == None`).
pub const ALL_ROLE_PROFILES: [&str; 5] = [
    "worker",
    "reviewer",
    "researcher",
    "dispatcher",
    "integrator",
];

/// Canonical role profile name (`"engineer"` resolves to `"worker"`).
pub fn canonical_profile(profile: &str) -> Option<&'static str> {
    match profile {
        "worker" | "engineer" => Some("worker"),
        "reviewer" => Some("reviewer"),
        "researcher" => Some("researcher"),
        "integrator" => Some("integrator"),
        "dispatcher" => Some("dispatcher"),
        _ => None,
    }
}

/// The integrator's prompts are part of the product itself: its rights are
/// the host's, so no mod replaces them.
const INTEGRATOR_L1: &str = include_str!("../prompts/roles/integrator.md");
const INTEGRATOR_L2: &str = include_str!("../prompts/l2/integrator.md");

fn is_integrator(profile: &str) -> bool {
    canonical_profile(profile) == Some("integrator")
}

/// The complete built-in L1 prompt: the built-in mod's style plus the core
/// suffix, byte for byte the text sent before mods existed.
pub fn prompt(profile: &str) -> Option<String> {
    if is_integrator(profile) {
        return Some(INTEGRATOR_L1.to_owned());
    }
    wefton_mods::core::builtin_l1(canonical_profile(profile)?)
}

/// The complete L1 prompt for a loaded mod's texts: its style plus the same
/// core suffix, so a mod can never remove or reorder the core rules.
pub fn prompt_for(texts: &wefton_mods::model::ModTexts, profile: &str) -> Option<String> {
    if is_integrator(profile) {
        return Some(INTEGRATOR_L1.to_owned());
    }
    wefton_mods::core::complete_l1(texts, canonical_profile(profile)?)
}

/// The file in the dispatcher's pack folder that holds its full role details (L2). The dispatcher
/// sees only that folder, so it reads its details there instead of running a command.
pub const DISPATCH_RULES_FILE: &str = "rules.md";

/// Heading of the section that carries a role's full details (L2) in a turn.
pub const L2_TURN_HEADING: &str = "Role details (L2)";

/// Roles whose sandbox reaches no wefton command and has no pack folder (reviewer, researcher):
/// the first turn of each of their conversations carries their full role details (L2).
pub fn l2_in_first_turn(profile: &str) -> bool {
    matches!(canonical_profile(profile), Some("reviewer" | "researcher"))
}

/// One concise turn pointer line per v5 §A rule 2 (never sends full role text).
pub fn l2_pointer_line(profile: &str) -> Option<String> {
    let canonical = canonical_profile(profile)?;
    if l2_in_first_turn(canonical) {
        return Some(format!(
            "Role L1 active ({canonical}); full role details (L2) are in the \"{L2_TURN_HEADING}\" section of the first message of this conversation: use them before you decide"
        ));
    }
    if canonical == "dispatcher" {
        return Some(format!(
            "Role L1 active ({canonical}); full role details (L2) are in {DISPATCH_RULES_FILE} in your working folder: read it before you decide"
        ));
    }
    let show = wefton_foundation::next_command::PrintedCommand::wefton(&["context", "show"])
        .flag("role", canonical);
    Some(format!(
        "Role L1 active ({canonical}); fetch full role details on demand (L2, <=8 KiB/page) with: {show}"
    ))
}

/// Full on-demand L2 protocol details for a role (shared + role-specific details moved out of L1).
pub fn l2_details(profile: &str) -> Option<String> {
    l2_details_for(wefton_mods::core::builtin_texts(), profile)
}

/// Full on-demand L2 protocol details from a loaded mod's texts.
pub fn l2_details_for(texts: &wefton_mods::model::ModTexts, profile: &str) -> Option<String> {
    if is_integrator(profile) {
        let shared = wefton_mods::core::shared_l2(texts)?;
        return Some(format!("{shared}\n{INTEGRATOR_L2}"));
    }
    wefton_mods::core::complete_l2(texts, canonical_profile(profile)?)
}

/// One bounded page of on-demand L2 role details (`text.len() <= 8192`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L2DetailsPage {
    pub role: &'static str,
    pub offset: usize,
    pub bytes: usize,
    pub total_bytes: usize,
    pub next_offset: Option<usize>,
    pub next_page_hint: Option<String>,
    /// Rendered page body (including the bilingual next-page hint when cut), always `<= 8192` bytes.
    pub text: String,
}

fn l2_error(code: ErrorCode, reason: &str, en: &str, zh_tw: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh_tw}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn l2_next_hint(
    role: &str,
    next_offset: usize,
    total_bytes: usize,
    selectors: &[(&str, Option<&str>)],
) -> String {
    let mut show = wefton_foundation::next_command::PrintedCommand::wefton(&["context", "show"])
        .flag("role", role)
        .flag("offset", next_offset.to_string());
    for (name, value) in selectors {
        if let Some(value) = value {
            show = show.flag(name, value);
        }
    }
    format!("\n[L2_PAGE_TRUNCATED offset={next_offset}/{total_bytes}; next page / 下一頁: {show}]")
}

/// Returns one bounded page of L2 details for `profile` starting at byte `offset`.
///
/// The effective page cap is clamped to `1..=L2_PAGE_MAX_BYTES` (`0` selects `L2_PAGE_MAX_BYTES` = 8192).
/// When cut, `page.text` ends with a bilingual next-page hint naming the exact
/// `wefton context show --role <role> --offset <next>` command and the entire `page.text`
/// stays strictly within the effective byte cap.
pub fn l2_details_page(
    profile: &str,
    offset: usize,
    max_bytes: usize,
) -> Result<L2DetailsPage, WeftonError> {
    l2_details_page_for(
        wefton_mods::core::builtin_texts(),
        profile,
        offset,
        max_bytes,
        &[],
    )
}

/// One bounded page of L2 details from a loaded mod's texts.
pub fn l2_details_page_for(
    texts: &wefton_mods::model::ModTexts,
    profile: &str,
    offset: usize,
    max_bytes: usize,
    selectors: &[(&str, Option<&str>)],
) -> Result<L2DetailsPage, WeftonError> {
    let role = canonical_profile(profile).ok_or_else(|| {
        l2_error(
            ErrorCode::InvalidInput,
            "role_details_unknown",
            &format!(
                "unknown role `{profile}`; valid roles: worker, reviewer, researcher, dispatcher, integrator"
            ),
            &format!(
                "未知的角色 `{profile}`；有效角色：worker、reviewer、researcher、dispatcher、integrator"
            ),
        )
    })?;
    let full = l2_details_for(texts, role).ok_or_else(|| {
        l2_error(
            ErrorCode::NotFound,
            "role_details_missing",
            "role L2 details are unavailable",
            "找不到角色的 L2 詳細規則",
        )
    })?;
    let total_bytes = full.len();
    if offset >= total_bytes || !full.is_char_boundary(offset) {
        return Err(l2_error(
            ErrorCode::InvalidInput,
            "l2_page_offset_invalid",
            &format!(
                "L2 page offset {offset} is out of range or not on a UTF-8 boundary (total {total_bytes} bytes)"
            ),
            &format!(
                "L2 分頁位移 {offset} 超出範圍或不在 UTF-8 字元邊界上（總計 {total_bytes} 位元組）"
            ),
        ));
    }
    let cap = match max_bytes {
        0 => L2_PAGE_MAX_BYTES,
        n => n.min(L2_PAGE_MAX_BYTES),
    };
    let remaining = &full[offset..];
    if remaining.len() <= cap {
        return Ok(L2DetailsPage {
            role,
            offset,
            bytes: remaining.len(),
            total_bytes,
            next_offset: None,
            next_page_hint: None,
            text: remaining.to_string(),
        });
    }

    // Reserve space for the worst-case hint length at this total_bytes.
    let probe_hint = l2_next_hint(role, total_bytes, total_bytes, selectors);
    // Even the first character must fit beside the whole scoped command.
    let first = remaining.chars().next().map_or(0, char::len_utf8);
    if probe_hint.len() + first > cap {
        return Err(l2_error(
            ErrorCode::InvalidInput,
            "l2_page_cap_too_small",
            "L2 page cap is too small to fit a next-page hint",
            "L2 分頁上限過小，無法容納下一頁提示",
        ));
    }
    let mut split = (cap - probe_hint.len()).min(remaining.len());
    while split > 0 && !remaining.is_char_boundary(split) {
        split -= 1;
    }
    // Prefer ending on a newline boundary so prose lines are not sliced mid-sentence.
    if let Some(nl) = remaining[..split].rfind('\n')
        && nl > 0
    {
        split = nl + 1;
    }
    let next_offset = offset + split;
    let hint = l2_next_hint(role, next_offset, total_bytes, selectors);
    let mut text = String::with_capacity(split + hint.len());
    text.push_str(&remaining[..split]);
    text.push_str(&hint);
    debug_assert!(text.len() <= cap);
    Ok(L2DetailsPage {
        role,
        offset,
        bytes: text.len(),
        total_bytes,
        next_offset: Some(next_offset),
        next_page_hint: Some(hint.trim_start_matches('\n').to_string()),
        text,
    })
}

pub fn profile<'a>(
    role: &str,
    id: &str,
    name: &str,
    limits: &'a wefton_foundation::core_error::JsonValue,
) -> Option<&'a str> {
    use wefton_foundation::core_error::JsonValue;
    match role {
        "leader" => None,
        "reviewer" => Some("reviewer"),
        "researcher" => Some("researcher"),
        "dispatcher" => Some("dispatcher"),
        "integrator" => Some("integrator"),
        "worker" | "engineer" => {
            let JsonValue::Object(limits) = limits else {
                return Some("worker");
            };
            let Some(JsonValue::Object(profiles)) = limits.get("prompt_profiles") else {
                return Some("worker");
            };
            match profiles.get(id).or_else(|| profiles.get(name)) {
                Some(JsonValue::String(profile))
                    if matches!(
                        profile.as_str(),
                        "worker" | "engineer" | "researcher" | "dispatcher"
                    ) =>
                {
                    Some(if profile == "engineer" {
                        "worker"
                    } else {
                        profile
                    })
                }
                _ => Some("worker"),
            }
        }
        _ => None,
    }
}

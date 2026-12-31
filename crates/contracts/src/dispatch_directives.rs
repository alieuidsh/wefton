use crate::directive_lines::directive_lines_of;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchDirective {
    Dispatch {
        task_id: String,
        seat: String,
        tier: String,
        review: String,
        reviewer: String,
        skills: Vec<String>,
        context: Option<DispatchContext>,
    },
    Return {
        task_id: String,
        reasons: String,
    },
    SeatsNeeded {
        task_id: String,
        seats: Vec<(String, u32)>,
        tier: Option<String>,
    },
    Malformed {
        line_index: u32,
        reason: String,
    },
}

/// The dispatcher's preference for a seat taking a different task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchContext {
    Continue,
    Compact,
    New,
}

impl DispatchContext {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "continue" => Some(Self::Continue),
            "compact" => Some(Self::Compact),
            "new" => Some(Self::New),
            _ => None,
        }
    }

    pub fn policy(self) -> crate::proto_vocab::ContextPolicy {
        use crate::proto_vocab::ContextPolicy;
        match self {
            Self::Continue => ContextPolicy::Continue,
            Self::Compact => ContextPolicy::Compact,
            Self::New => ContextPolicy::Fresh,
        }
    }
}

pub const DEFAULT_TASK_TIER: &str = "T2";

/// The task text shared by assignment and review. Current task creation
/// stores it as `description`.
pub fn task_brief(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Option<&str> {
    use wefton_foundation::core_error::JsonValue;
    ["brief", "description"]
        .into_iter()
        .find_map(|key| match fields.get(key) {
            Some(JsonValue::String(text)) if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
}

/// Highest dispatch tier the rule router will ever assign (T3).
pub const TIER_MAX: u8 = 3;

/// Level of a dispatch tier string (`T0`..=`T3`); anything else is refused.
pub fn tier_level(tier: &str) -> Option<u8> {
    match tier {
        "T0" => Some(0),
        "T1" => Some(1),
        "T2" => Some(2),
        "T3" => Some(3),
        _ => None,
    }
}

pub fn tier_name(level: u8) -> Option<&'static str> {
    match level {
        0 => Some("T0"),
        1 => Some("T1"),
        2 => Some("T2"),
        3 => Some("T3"),
        _ => None,
    }
}

/// Seat class a tier routes to. The class is the tier itself so stored
/// tickets and role packs agree; model choice stays in config.
pub fn seat_class_for_tier(tier: &str) -> Option<&'static str> {
    tier_level(tier).and_then(tier_name)
}

/// One step up, capped at T3: never steps past the top tier.
pub fn stepped_up_tier(tier: &str) -> Option<&'static str> {
    let level = tier_level(tier)?;
    tier_name((level + 1).min(TIER_MAX))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TierFailAction {
    /// No FAIL yet: dispatch normally at the requested tier.
    Dispatch,
    /// First FAIL: resume the same worker at the same tier.
    ResumeSameWorker,
    /// Second FAIL: redesign, a new worker, one tier up (capped at T3).
    RedesignStepUp,
    /// Third FAIL: return to the leader once; no further launch.
    ReturnToLeader,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierRoute {
    pub tier: String,
    pub seat_class: String,
    pub action: TierFailAction,
    pub same_worker: bool,
    pub redesign_required: bool,
    pub return_to_leader: bool,
    pub reason: &'static str,
}

/// Deterministic rule router (no model call): the same ticket fields
/// always route to the same tier and seat class.
pub fn route_for_fail(current_tier: &str, fail_count: u32) -> Option<TierRoute> {
    let _ = tier_level(current_tier)?;
    let (tier, action, same_worker, redesign_required, return_to_leader, reason) = match fail_count
    {
        0 => (
            current_tier,
            TierFailAction::Dispatch,
            false,
            false,
            false,
            "tier_dispatch",
        ),
        1 => (
            current_tier,
            TierFailAction::ResumeSameWorker,
            true,
            false,
            false,
            "tier_resume_same_worker",
        ),
        2 => (
            stepped_up_tier(current_tier)?,
            TierFailAction::RedesignStepUp,
            false,
            true,
            false,
            "tier_redesign_step_up",
        ),
        _ => (
            current_tier,
            TierFailAction::ReturnToLeader,
            false,
            false,
            true,
            "tier_return_to_leader",
        ),
    };
    Some(TierRoute {
        seat_class: seat_class_for_tier(tier)?.to_string(),
        tier: tier.to_string(),
        action,
        same_worker,
        redesign_required,
        return_to_leader,
        reason,
    })
}

/// Default per-ticket model-call budget when project policy sets none.
pub const DEFAULT_TIER_BUDGET_MODEL_CALLS: u64 = 20;

fn token(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(char::is_whitespace)
}

pub const DISPATCH_SKILLS_MAX: usize = crate::seat_skills::MAX;

fn parse_skills(field: &str) -> Result<Vec<String>, &'static str> {
    let invalid = "dispatch_skills_invalid";
    let rest = field
        .strip_prefix("skills")
        .ok_or("dispatch_shape_invalid")?;
    let list = rest.strip_prefix(' ').ok_or(invalid)?.trim();
    if list.is_empty() {
        return Err(invalid);
    }
    let ids: Vec<String> = list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if ids.is_empty() || ids.len() != list.split(',').count() || ids.len() > DISPATCH_SKILLS_MAX {
        return Err(invalid);
    }
    if !ids.iter().all(|id| token(id)) {
        return Err(invalid);
    }
    Ok(ids)
}
fn parse(keyword: &str, rest: &str) -> Result<DispatchDirective, &'static str> {
    let shape = "dispatch_shape_invalid";
    let (id, body) = rest.trim().split_once(':').ok_or(if keyword == "RETURN" {
        "return_reason_missing"
    } else if keyword == "SEATS_NEEDED" {
        "seats_needed_role_invalid"
    } else {
        shape
    })?;
    // An empty id means the task of this turn; the host knows it.
    let id = id.trim();
    if !id.is_empty() && !token(id) {
        return Err(shape);
    }
    let body = body.trim();
    match keyword {
        "RETURN" => {
            if body.is_empty() {
                Err("return_reason_missing")
            } else {
                Ok(DispatchDirective::Return {
                    task_id: id.into(),
                    reasons: body.into(),
                })
            }
        }
        "SEATS_NEEDED" => {
            let (seats_part, tier) = match body.split_once(';') {
                None => (body, None),
                Some((left, right)) => {
                    if right.contains(';') || !right.starts_with(' ') {
                        return Err(shape);
                    }
                    let tier_str = right
                        .trim()
                        .strip_prefix("tier ")
                        .filter(|s| token(s))
                        .ok_or(shape)?;
                    if tier_level(tier_str).is_none() {
                        return Err("dispatch_tier_invalid");
                    }
                    (left.trim(), Some(tier_str.to_string()))
                }
            };
            let mut seats = Vec::new();
            for entry in seats_part.split(',') {
                let parts: Vec<_> = entry.split_whitespace().collect();
                if parts.len() != 2
                    || !matches!(parts[0], "engineer" | "worker" | "reviewer" | "researcher")
                    || seats.iter().any(|(r, _)| r == parts[0])
                {
                    return Err("seats_needed_role_invalid");
                }
                let count = parts[1]
                    .strip_prefix('x')
                    .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| (1..=32).contains(n))
                    .ok_or("seats_needed_count_invalid")?;
                seats.push((parts[0].into(), count));
            }
            Ok(DispatchDirective::SeatsNeeded {
                task_id: id.into(),
                seats,
                tier,
            })
        }
        _ => {
            let parts: Vec<_> = body.splitn(7, ';').collect();
            if !(4..=6).contains(&parts.len()) || parts.iter().skip(1).any(|s| !s.starts_with(' '))
            {
                return Err(shape);
            }
            let field =
                |i: usize, prefix: &str| parts[i].trim().strip_prefix(prefix).filter(|s| token(s));
            let seat = field(0, "seat ").ok_or(shape)?;
            let tier = field(1, "tier ").ok_or(shape)?;
            let review = field(2, "review ").ok_or(shape)?;
            let reviewer = field(3, "reviewer ").ok_or(shape)?;
            if tier_level(tier).is_none() {
                return Err("dispatch_tier_invalid");
            }
            if !matches!(review, "none" | "sampled" | "full") {
                return Err("dispatch_review_invalid");
            }
            let mut optional = parts[4..].iter().map(|part| part.trim());
            let mut next = optional.next();
            let skills = if let Some(field) = next.filter(|field| field.starts_with("skills")) {
                next = optional.next();
                parse_skills(field)?
            } else {
                Vec::new()
            };
            let context = match next {
                Some(field) => DispatchContext::parse(field.strip_prefix("context ").ok_or(shape)?),
                None => None,
            };
            if optional.next().is_some() {
                return Err(shape);
            }
            Ok(DispatchDirective::Dispatch {
                task_id: id.into(),
                seat: seat.into(),
                tier: tier.into(),
                review: review.into(),
                reviewer: reviewer.into(),
                skills,
                context,
            })
        }
    }
}

pub fn dispatch_directives_of(text: &str) -> Vec<DispatchDirective> {
    directive_lines_of(text)
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            let line = line.trim_start();
            ["DISPATCH", "RETURN", "SEATS_NEEDED"]
                .iter()
                .find_map(|keyword| {
                    let rest = line.strip_prefix(keyword)?;
                    if rest
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        return None;
                    }
                    Some(parse(keyword, rest).unwrap_or_else(|reason| {
                        DispatchDirective::Malformed {
                            line_index: i as u32,
                            reason: reason.into(),
                        }
                    }))
                })
        })
        .collect()
}

fn brief_failed(text: &str) -> bool {
    let scan = crate::directive_lines::fence_scan_of(text);
    text.split('\n').zip(&scan.hidden).any(|(line, hidden)| {
        !hidden
            && line
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_' | '`'))
                .strip_prefix("BRIEF")
                .is_some_and(|rest| {
                    rest.trim_start_matches(['*', '_', ' ', ':'])
                        .starts_with("FAIL")
                })
    })
}

/// The one decision of a dispatcher's reply.
pub fn dispatch_decision_of(text: &str) -> Result<DispatchDirective, String> {
    let mut lines = dispatch_directives_of(text);
    if let Some(reason) = lines.iter().find_map(|d| {
        if let DispatchDirective::Malformed { reason, .. } = d {
            Some(reason.clone())
        } else {
            None
        }
    }) {
        return Err(reason);
    }
    match lines.len() {
        0 => Err("dispatch_line_missing".into()),
        // A brief that failed its check starts no work.
        1 if matches!(lines[0], DispatchDirective::Dispatch { .. }) && brief_failed(text) => {
            Err("dispatch_brief_failed".into())
        }
        1 => Ok(lines.remove(0)),
        _ => Err("dispatch_line_ambiguous".into()),
    }
}

#[cfg(test)]
mod brief_failed_tests {
    use super::*;

    const ORDER: &str = "DISPATCH: seat w; tier T1; review none; reviewer any";

    #[test]
    fn a_brief_that_failed_starts_no_work() {
        for failed in ["BRIEF: FAIL", "**BRIEF:** FAIL", "BRIEF: **FAIL**"] {
            assert_eq!(
                dispatch_decision_of(&format!("{failed}\nDONE: x\n{ORDER}")),
                Err("dispatch_brief_failed".into()),
                "{failed}"
            );
            assert!(dispatch_decision_of(&format!("{failed}\nRETURN: no goal")).is_ok());
        }
        for fine in ["BRIEF: PASS", "```\nBRIEF: FAIL\n```", "BRIEFS: FAIL"] {
            assert!(
                dispatch_decision_of(&format!("{fine}\n{ORDER}")).is_ok(),
                "{fine}"
            );
        }
    }
}

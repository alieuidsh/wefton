//! The leader's own way of giving out a task writes what the dispatcher's line
//! writes, with the leader as the giver, so the review behind it is the same.
//! 負責人直接派工時，寫入與派發員指令相同的欄位，以負責人為派工者。

use super::*;

/// The tiers a person or the leader may name; a tier left out is `T2`.
pub const DEFAULT_TIER: &str = wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER;

/// Review plan for a leader assignment or the equivalent DISPATCH line.
pub fn review_of(tier: &str) -> Option<&'static str> {
    match tier {
        "T0" => Some("none"),
        "T1" => Some("sampled"),
        "T2" | "T3" => Some("full"),
        _ => None,
    }
}

fn role(tasks: &TaskLifecycle, id: &str) -> Option<String> {
    let JsonValue::Object(fields) = tasks._agents.get_agent(id).ok()? else {
        return None;
    };
    match fields.get("role") {
        Some(JsonValue::String(role)) => Some(role.clone()),
        _ => None,
    }
}

pub(super) fn plan(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    tier: Option<&str>,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<bool, WeftonError> {
    let project = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let Some(leader) = tasks._agents.current_leader(&project)? else {
        return Ok(false);
    };
    if agent_id_of(actor).is_some_and(|id| id != leader) {
        return Ok(false);
    }
    let _lock = project_lock(tasks, &project)?;
    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    if !matches!(task.state, TaskState::Assigned | TaskState::InProgress) {
        return Ok(false);
    }
    let Some(seat) = task.assignee.as_deref() else {
        return Ok(false);
    };
    if !matches!(
        role(tasks, seat).as_deref(),
        Some("worker" | "engineer" | "researcher")
    ) {
        return Ok(false);
    }
    // A dispatcher's plan stays its own.
    let text = |key: &str| match stored.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if text("dispatchedBy").is_some_and(|id| id != leader) {
        return Ok(false);
    }
    // A follow-up without a tier keeps the one the task was given with.
    let tier = tier
        .or_else(|| text("tier"))
        .unwrap_or(DEFAULT_TIER)
        .to_owned();
    let Some(review) = review_of(&tier) else {
        return Err(invalid(
            "tier must be T0, T1, T2 or T3 / 等級須為 T0、T1、T2 或 T3",
        ));
    };
    let plan = JsonValue::Object(BTreeMap::from([
        ("review".to_string(), JsonValue::String(review.into())),
        ("reviewer".to_string(), JsonValue::String("any".into())),
    ]));
    if text("tier") == Some(&tier)
        && text("dispatchedBy") == Some(&leader)
        && stored.fields.get("reviewPlan") == Some(&plan)
    {
        return Ok(false);
    }
    let now = stamp(tasks)?;
    let mut patch = BTreeMap::new();
    put(&mut patch, "tier", JsonValue::String(tier.clone()));
    put(&mut patch, "reviewPlan", plan.clone());
    put(&mut patch, "dispatchedBy", JsonValue::String(leader));
    put(&mut patch, "dispatchedAt", now);
    let data = JsonValue::Object(BTreeMap::from([
        ("tier".to_string(), JsonValue::String(tier)),
        ("reviewPlan".to_string(), plan),
    ]));
    let written = attempt.write(patch_stored(tasks, task_id, stored.version, patch))?;
    let result = decode_record(&written)?;
    audit_task_details(tasks, actor, "task.leader_plan", &result, &data)?;
    Ok(true)
}

#[cfg(test)]
mod mapping_text_tests {
    use super::*;

    const DISPATCH_DETAIL: &str = include_str!("../../../mods/builtin/details/dispatcher.md");
    const LEADER_SKILL: &str = include_str!("../../../../assets/skills/wefton-leader/SKILL.md");

    /// The tier-to-review mapping the dispatcher is told is the rule that
    /// decides here, and the leader skill names the same default tier.
    #[test]
    fn tier_review_mapping_matches_dispatch_text() {
        for (tier, review) in [
            ("T0", "none"),
            ("T1", "sampled"),
            ("T2", "full"),
            ("T3", "full"),
        ] {
            assert_eq!(review_of(tier), Some(review), "{tier}");
        }
        assert!(
            DISPATCH_DETAIL.contains("Map T0 to none, T1 to sampled, T2 and T3 to full."),
            "dispatcher decision line carries the mapping"
        );
        assert_eq!(DEFAULT_TIER, "T2");
        assert!(
            LEADER_SKILL.contains("T2 is the default"),
            "leader skill names the default tier"
        );
    }
}

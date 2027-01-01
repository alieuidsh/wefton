//! The settings that really apply: the project's own settings win over the mod.
//!
//! Every reader of review settings (new tasks, the review loop, `status`,
//! `task show`, the review request and the required checks) resolves through
//! [`task_review`], with [`effective_review`] supplying the project choice
//! for a project-wide view.
//!
//! The order of every setting: the project's own policy (`limits.review.*`
//! as `project limits set` writes it, then `review.*`), then the chosen mod,
//! then the built-in value.

use wefton_foundation::core_error::JsonValue;

use crate::model::ModSelection;

/// Where one effective value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingSource {
    Project,
    Default,
    /// Chosen at setup for this user and taken over by the project.
    Setup,
    Mod,
}

impl SettingSource {
    pub fn as_str(self) -> &'static str {
        match self {
            SettingSource::Project => "project",
            SettingSource::Default => "default",
            SettingSource::Setup => "chosen at setup",
            SettingSource::Mod => "mod",
        }
    }
}

/// The review settings that really apply to a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveReview {
    pub mode: String,
    pub mode_source: SettingSource,
    pub max_rework_rounds: u32,
    pub second_look_percent: u8,
    pub rounds_source: SettingSource,
    /// What blocks from the second round on: `all` or `serious`.
    pub blocks_after_first: String,
    /// A red required check is run once more, alone.
    pub rerun_failed_once: bool,
    /// The mod's own values, for outputs that name the loser too.
    pub mod_mode: String,
    pub mod_max_rework_rounds: u32,
}

fn as_object(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn child<'a>(
    map: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a std::collections::BTreeMap<String, JsonValue>> {
    map.get(key).and_then(as_object)
}

fn text(map: &std::collections::BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match map.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn uint(map: &std::collections::BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match map.get(key) {
        Some(JsonValue::Number(number)) => number.as_u64(),
        _ => None,
    }
}

/// Resolves the effective review settings from a project `policy` value.
/// Missing project keys fall back to the chosen mod (`policy.mod`); a
/// missing choice is the built-in mod, whose review settings are the
/// long-standing defaults (`standard`, 3).
pub fn effective_review(policy: &JsonValue) -> EffectiveReview {
    task_review(policy, as_object(policy).and_then(|map| map.get("mod")))
}

/// A task keeps its recorded mod. Only explicit project overrides are live.
/// The project selection is for future tasks, even during a retry or handover.
pub fn task_review(policy: &JsonValue, recorded: Option<&JsonValue>) -> EffectiveReview {
    let none = std::collections::BTreeMap::new();
    let policy_map = as_object(policy).unwrap_or(&none);
    let selection = recorded.and_then(ModSelection::from_json);
    let (mod_mode, mod_rounds, mod_blocks, mod_rerun) = match &selection {
        Some(selected) => (
            selected.mode.clone(),
            selected.max_rework_rounds,
            selected.blocks_after_first.clone(),
            selected.rerun_failed_once,
        ),
        None => ("standard".to_owned(), 3, "serious".to_owned(), true),
    };
    let own = |key: &str| {
        policy_map
            .get("limits")
            .and_then(as_object)
            .and_then(|limits| child(limits, "review"))
            .and_then(|review| review.get(key))
            .or_else(|| {
                policy_map
                    .get("review")
                    .and_then(as_object)
                    .and_then(|review| review.get(key))
            })
    };
    let blocks_after_first = match own("blocks_after_first") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => mod_blocks,
    };
    let rerun_failed_once = match own("rerun_failed_once") {
        Some(JsonValue::Bool(value)) => *value,
        _ => mod_rerun,
    };
    let project_mode = policy_map
        .get("review")
        .and_then(as_object)
        .and_then(|review| text(review, "mode"))
        .or_else(|| {
            policy_map
                .get("limits")
                .and_then(as_object)
                .and_then(|limits| child(limits, "review"))
                .and_then(|review| text(review, "mode"))
        });
    let project_rounds = policy_map
        .get("limits")
        .and_then(as_object)
        .and_then(|limits| child(limits, "review"))
        .and_then(|review| uint(review, "max_rework_rounds"))
        .or_else(|| {
            policy_map
                .get("review")
                .and_then(as_object)
                .and_then(|review| uint(review, "max_rework_rounds"))
        })
        .and_then(|rounds| u32::try_from(rounds).ok());
    // Selecting a working style is not a choice to skip reviews.
    // Only the project or setup can relax the standard tier plan.
    let reduced = matches!(mod_mode.as_str(), "off" | "t3-only");
    EffectiveReview {
        mode: project_mode.clone().unwrap_or_else(|| {
            if reduced {
                "standard".into()
            } else {
                mod_mode.clone()
            }
        }),
        mode_source: if project_mode.is_some()
            && policy_map
                .get("review")
                .and_then(as_object)
                .and_then(|review| text(review, "chosenAt"))
                .is_some()
        {
            SettingSource::Setup
        } else if project_mode.is_some() {
            SettingSource::Project
        } else if reduced {
            SettingSource::Default
        } else {
            SettingSource::Mod
        },
        second_look_percent: match own("second_look_percent") {
            None => selection.as_ref().map_or(0, |s| s.second_look_percent),
            Some(JsonValue::Number(n)) => n
                .as_u64()
                .filter(|n| *n <= 100)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or_default(),
            Some(_) => 0,
        },
        max_rework_rounds: project_rounds.unwrap_or(mod_rounds),
        rounds_source: if project_rounds.is_some() {
            SettingSource::Project
        } else {
            SettingSource::Mod
        },
        blocks_after_first,
        rerun_failed_once,
        mod_mode,
        mod_max_rework_rounds: mod_rounds,
    }
}

/// The `max_rework_rounds` fallback for readers that already checked their
/// own project key: the other project key, then the chosen mod, then 3.
/// Each reader keeps its own primary; this only adds agreement.
pub fn rounds_fallback(policy: &JsonValue) -> u32 {
    effective_review(policy).max_rework_rounds
}

/// What a review mode means, for a person: English and 繁體中文. Every
/// sentence names the exception: a change to an instruction file or to a dot file (which
/// programs run by themselves) is always fully reviewed, and under off it is named to the
/// leader.
pub fn review_mode_sentence(mode: &str, chosen: bool) -> (String, String) {
    let (en, zh) = match mode {
        "off" => (
            "no task is reviewed, but a change of an instruction file or a dot file is named to the leader",
            "任何任務都不審查，但指示檔或以點開頭檔案的變更會告知負責人",
        ),
        "t3-only" => (
            "only T3 tasks are reviewed, but a change of an instruction file or a dot file is always reviewed",
            "只審查 T3 任務，但指示檔或以點開頭檔案的變更一律審查",
        ),
        _ => (
            "T0 not reviewed, T1 every 5th report and after each repair, T2 and T3 always; a change of an instruction file or a dot file is always fully reviewed",
            "T0 不審查；T1 每 5 次回報抽 1 次與每次返工後審查；T2、T3 一律審查；指示檔或以點開頭檔案的變更一律完整審查",
        ),
    };
    let (how_en, how_zh) = if chosen {
        ("chosen", "已選定")
    } else {
        ("default, not chosen yet", "預設值，尚未選擇")
    };
    (
        format!("{mode} ({how_en}): {en}"),
        format!("{mode}（{how_zh}）：{zh}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModSelection;
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::JsonNumber;

    fn policy_with(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
        JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    fn selection(mode: &str, rounds: u32) -> JsonValue {
        ModSelection {
            id: "mine".into(),
            version: "0.1.0".into(),
            digest: "d".repeat(64),
            mode: mode.into(),
            max_rework_rounds: rounds,
            second_look_percent: 0,
            blocks_after_first: "all".into(),
            rerun_failed_once: false,
        }
        .to_json()
    }

    #[test]
    fn task_review_keeps_each_mod_setting_until_the_project_overrides_it() {
        let pinned = selection("standard", 7);
        let mut later = crate::core::builtin_selection();
        later.mode = "off".into();
        let selected = later.to_json();
        let policy = policy_with(vec![("mod", selected.clone())]);
        let task = task_review(&policy, Some(&pinned));
        assert_eq!(task.mode, "standard");
        assert_eq!(task.max_rework_rounds, 7);
        assert_eq!(task.blocks_after_first, "all");
        assert!(!task.rerun_failed_once);
        assert_eq!(effective_review(&policy).mode, "standard");
        let overrides = policy_with(vec![
            ("mode", JsonValue::String("t3-only".into())),
            (
                "max_rework_rounds",
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("blocks_after_first", JsonValue::String("serious".into())),
            ("rerun_failed_once", JsonValue::Bool(true)),
        ]);
        let policy = policy_with(vec![("mod", selected), ("review", overrides)]);
        let task = task_review(&policy, Some(&pinned));
        assert_eq!(task.mode, "t3-only");
        assert_eq!(task.max_rework_rounds, 1);
        assert_eq!(task.blocks_after_first, "serious");
        assert!(task.rerun_failed_once);
    }

    #[test]
    fn legacy_limits_review_mode_applies_until_migrated() {
        let legacy = policy_with(vec![(
            "limits",
            policy_with(vec![(
                "review",
                policy_with(vec![("mode", JsonValue::String("off".into()))]),
            )]),
        )]);
        let resolved = effective_review(&legacy);
        assert_eq!(resolved.mode, "off");
        assert_eq!(resolved.mode_source, SettingSource::Project);
    }

    #[test]
    fn missing_choice_is_builtin_defaults() {
        let effective = effective_review(&JsonValue::Null);
        assert_eq!(effective.mode, "standard");
        assert_eq!(effective.mode_source, SettingSource::Mod);
        assert_eq!(effective.max_rework_rounds, 3);
        assert_eq!(effective.rounds_source, SettingSource::Mod);
    }

    #[test]
    fn a_mod_alone_cannot_reduce_review_for_projects_or_existing_tasks() {
        for mode in ["off", "t3-only"] {
            let selection = selection(mode, 5);
            let policy = policy_with(vec![("mod", selection.clone())]);
            for effective in [
                effective_review(&policy),
                task_review(&JsonValue::Null, Some(&selection)),
            ] {
                assert_eq!(effective.mode, "standard");
                assert_eq!(effective.mode_source, SettingSource::Default);
                assert_eq!(effective.mod_mode, mode);
                assert_eq!(effective.max_rework_rounds, 5);
                assert_eq!(effective.rounds_source, SettingSource::Mod);
            }
            let review = policy_with(vec![("mode", JsonValue::String(mode.into()))]);
            let explicit = policy_with(vec![("review", review)]);
            assert_eq!(task_review(&explicit, Some(&selection)).mode, mode);
        }
    }

    #[test]
    fn project_settings_win_and_say_so() {
        let review_mode = JsonValue::Object(BTreeMap::from([(
            "mode".into(),
            JsonValue::String("t3-only".into()),
        )]));
        let limits_review = JsonValue::Object(BTreeMap::from([(
            "max_rework_rounds".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        )]));
        let limits = JsonValue::Object(BTreeMap::from([("review".into(), limits_review)]));
        let policy = policy_with(vec![
            ("mod", selection("off", 5)),
            ("review", review_mode),
            ("limits", limits),
        ]);
        let effective = effective_review(&policy);
        assert_eq!(effective.mode, "t3-only");
        assert_eq!(effective.mode_source, SettingSource::Project);
        assert_eq!(effective.mod_mode, "off");
        assert_eq!(effective.max_rework_rounds, 1);
        assert_eq!(effective.rounds_source, SettingSource::Project);
        assert_eq!(effective.mod_max_rework_rounds, 5);
    }

    #[test]
    fn the_project_goes_before_the_mod_for_blocking_and_rerun() {
        let builtin = effective_review(&policy_with(vec![]));
        assert_eq!(builtin.second_look_percent, 0);
        assert_eq!(builtin.blocks_after_first, "serious");
        assert!(builtin.rerun_failed_once);
        let mut selected = ModSelection::from_json(
            &ModSelection {
                id: "m".into(),
                version: "0.1.0".into(),
                digest: "d".into(),
                mode: "standard".into(),
                max_rework_rounds: 3,
                second_look_percent: 12,
                blocks_after_first: "all".into(),
                rerun_failed_once: false,
            }
            .to_json(),
        )
        .unwrap();
        selected.id = "mine".into();
        let chosen = effective_review(&policy_with(vec![("mod", selected.to_json())]));
        assert_eq!(chosen.second_look_percent, 12);
        assert_eq!(chosen.blocks_after_first, "all");
        assert!(!chosen.rerun_failed_once);
        let own = JsonValue::Object(BTreeMap::from([
            (
                "blocks_after_first".to_owned(),
                JsonValue::String("serious".into()),
            ),
            ("rerun_failed_once".to_owned(), JsonValue::Bool(true)),
            (
                "second_look_percent".to_owned(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
            ),
        ]));
        for policy in [
            policy_with(vec![("mod", selected.to_json()), ("review", own.clone())]),
            policy_with(vec![
                ("mod", selected.to_json()),
                (
                    "limits",
                    JsonValue::Object(BTreeMap::from([("review".to_owned(), own.clone())])),
                ),
            ]),
        ] {
            let effective = effective_review(&policy);
            assert_eq!(effective.second_look_percent, 0);
            assert_eq!(effective.blocks_after_first, "serious");
            assert!(effective.rerun_failed_once);
        }
    }
}

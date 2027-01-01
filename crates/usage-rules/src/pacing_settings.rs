mod validate;
use validate::{boolean, invalid, number, runtime_list};

/// Project limits accept positive, exactly representable JSON integers.
pub const MAX_FALLBACK_TURNS_PER_DAY: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyTarget {
    Leader,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleReminderSettings {
    pub enabled: bool,
    pub idle_hours: u32,
    pub min_remaining_percent: u32,
    pub repeat_hours: u32,
    pub runtimes: Option<Vec<String>>,
    pub notify: Vec<crate::pacing_settings::NotifyTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacingSettings {
    pub enabled: bool,

    pub reserve_percent_by_runtime: std::collections::BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSettings {
    pub check_minutes: u32,
    pub step_percent: u32,
    pub weekly_step_percent: u32,
    pub runtimes: Option<Vec<String>>,
    pub block_on_exhausted: bool,
    pub reset_countdown_hours: u32,
    pub fallback_turns_per_day: Option<u64>,
    pub extra_spend_cents: Option<u32>,
    pub idle_reminder: crate::pacing_settings::IdleReminderSettings,
    pub pacing: crate::pacing_settings::PacingSettings,
    pub display_zone: Option<String>,
}

pub fn idle_reminder_defaults() -> crate::pacing_settings::IdleReminderSettings {
    IdleReminderSettings {
        enabled: false,
        idle_hours: 8,
        min_remaining_percent: 50,
        repeat_hours: 8,
        runtimes: None,
        notify: vec![NotifyTarget::Leader],
    }
}

/// Holding work back to spread a plan over its window is off until a person
/// switches it on.
pub fn pacing_enabled_default() -> bool {
    false
}

pub fn usage_defaults() -> crate::pacing_settings::UsageSettings {
    UsageSettings {
        check_minutes: 30,
        step_percent: 10,
        weekly_step_percent: 5,
        runtimes: None,
        block_on_exhausted: true,
        reset_countdown_hours: 5,
        fallback_turns_per_day: None,
        extra_spend_cents: None,
        idle_reminder: idle_reminder_defaults(),
        pacing: PacingSettings {
            enabled: pacing_enabled_default(),
            reserve_percent_by_runtime: std::collections::BTreeMap::new(),
        },
        display_zone: None,
    }
}

pub fn resolve_usage_settings(
    usage: Option<&wefton_foundation::core_error::JsonValue>,
) -> Result<crate::pacing_settings::UsageSettings, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as V;
    let mut out = usage_defaults();
    let Some(usage) = usage else { return Ok(out) };
    let V::Object(map) = usage else {
        return Err(invalid("", "must be an object"));
    };
    for (key, value) in map {
        match key.as_str() {
            "check_minutes" => out.check_minutes = number(value, key, 0, 1440)?,
            "step_percent" => out.step_percent = number(value, key, 1, 50)?,
            "weekly_step_percent" => out.weekly_step_percent = number(value, key, 1, 50)?,
            "reset_countdown_hours" => out.reset_countdown_hours = number(value, key, 0, 48)?,
            "block_on_exhausted" => out.block_on_exhausted = boolean(value, key)?,
            "extra_spend_cents" => out.extra_spend_cents = Some(number(value, key, 0, u32::MAX)?),
            "fallbackTurnsPerDay" | "fallback_turns_per_day" => {
                let parsed = match value {
                    V::Number(n) => n
                        .as_u64()
                        .filter(|n| (1..=MAX_FALLBACK_TURNS_PER_DAY).contains(n)),
                    _ => None,
                }
                .ok_or_else(|| {
                    invalid(
                        key,
                        &format!("must be a whole number from 1 to {MAX_FALLBACK_TURNS_PER_DAY}"),
                    )
                })?;
                if let Some(existing) = out.fallback_turns_per_day
                    && existing != parsed
                {
                    return Err(invalid(
                        key,
                        "conflicts with another fallback daily limit key / 與另一個每日後備上限鍵衝突",
                    ));
                }
                out.fallback_turns_per_day = Some(parsed);
            }
            "runtimes" => out.runtimes = Some(runtime_list(value, key)?),
            "display_zone" => match value {
                V::String(zone) => out.display_zone = Some(zone.clone()),
                _ => return Err(invalid(key, "must be a string")),
            },
            "pacing" => {
                let V::Object(pacing) = value else {
                    return Err(invalid(key, "must be an object"));
                };
                for (field, value) in pacing {
                    match field.as_str() {
                        "enabled" => out.pacing.enabled = boolean(value, "pacing.enabled")?,
                        "reserve_percent_by_runtime" => {
                            let V::Object(reserves) = value else {
                                return Err(invalid(
                                    "pacing.reserve_percent_by_runtime",
                                    "must be an object",
                                ));
                            };
                            let mut map = std::collections::BTreeMap::new();
                            for (runtime, value) in reserves {
                                let name = format!("pacing.reserve_percent_by_runtime.{runtime}");
                                map.insert(runtime.clone(), number(value, &name, 0, 100)?);
                            }
                            out.pacing.reserve_percent_by_runtime = map;
                        }
                        _ => {
                            return Err(invalid(
                                &format!("pacing.{field}"),
                                "is not a known setting",
                            ));
                        }
                    }
                }
            }
            "idle_reminder" => {
                let V::Object(idle) = value else {
                    return Err(invalid(key, "must be an object"));
                };
                for (field, value) in idle {
                    let key = format!("idle_reminder.{field}");
                    match field.as_str() {
                        "enabled" => out.idle_reminder.enabled = boolean(value, &key)?,
                        "idle_hours" => {
                            out.idle_reminder.idle_hours = number(value, &key, 1, 8760)?
                        }
                        "repeat_hours" => {
                            out.idle_reminder.repeat_hours = number(value, &key, 1, 8760)?
                        }
                        "min_remaining_percent" => {
                            out.idle_reminder.min_remaining_percent = number(value, &key, 0, 100)?
                        }
                        "runtimes" => {
                            out.idle_reminder.runtimes = if *value == V::Null {
                                None
                            } else {
                                Some(runtime_list(value, &key)?)
                            }
                        }
                        "notify" => match value {
                            V::Array(values)
                                if values.as_slice() == [V::String("leader".into())] =>
                            {
                                out.idle_reminder.notify = vec![NotifyTarget::Leader]
                            }
                            _ => return Err(invalid(&key, "must be a list containing leader")),
                        },
                        _ => return Err(invalid(&key, "is not a known setting")),
                    }
                }
            }
            _ => return Err(invalid(key, "is not a known setting")),
        }
    }
    Ok(out)
}

pub fn reserve_percent_for(
    settings: &crate::pacing_settings::PacingSettings,
    runtime: &str,
) -> u32 {
    if let Some(reserve) = settings.reserve_percent_by_runtime.get(runtime) {
        return *reserve;
    }
    settings
        .reserve_percent_by_runtime
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(runtime))
        .map(|(_, reserve)| *reserve)
        .unwrap_or(0)
}

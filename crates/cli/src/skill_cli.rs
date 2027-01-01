//! The words of `wefton skill add|list|remove|route`.
use wefton_feature_ports::commands::flags::{self, Flag};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillAddArgs {
    pub folder: String,
    pub project: String,
    pub role: Option<String>,
    pub actor: Option<String>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRemoveArgs {
    pub id: String,
    pub project: String,
    pub actor: Option<String>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillListArgs {
    pub project: String,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRouteArgs {
    pub project: String,
    pub task: String,
    pub top: usize,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillCommand {
    Add(SkillAddArgs),
    Remove(SkillRemoveArgs),
    List(SkillListArgs),
    Route(SkillRouteArgs),
}

/// The roles that can have a skill of their own.
pub const ROLES: [&str; 5] = [
    "worker",
    "reviewer",
    "researcher",
    "dispatcher",
    "integrator",
];

fn usage(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &[(
            "reason".to_string(),
            JsonValue::String("usage_error".to_string()),
        )]
        .into(),
        &held_value_registry(),
    )
}

struct Words {
    values: std::collections::BTreeMap<&'static str, String>,
    plain: Vec<String>,
}

impl Words {
    fn get(&self, name: &str) -> Option<String> {
        self.values.get(name).filter(|v| !v.is_empty()).cloned()
    }

    fn need(&self, name: &str) -> Result<String, WeftonError> {
        self.get(name)
            .ok_or_else(|| usage(&format!("pass --{name} / 請提供 --{name}")))
    }

    fn one(&self, what: &str, zh: &str) -> Result<String, WeftonError> {
        match self.plain.as_slice() {
            [one] if !one.is_empty() => Ok(one.clone()),
            _ => Err(usage(&format!("name one {what} / 請指定一個{zh}"))),
        }
    }

    fn none(&self) -> Result<(), WeftonError> {
        match self.plain.first() {
            None => Ok(()),
            Some(word) => Err(usage(&format!(
                "unexpected word: {word} / 多餘的字詞：{word}"
            ))),
        }
    }
}

fn read(args: &[String], route: &'static [Flag]) -> Result<Words, WeftonError> {
    let mut words = Words {
        values: Default::default(),
        plain: Vec::new(),
    };
    let mut items = args.iter();
    while let Some(word) = items.next() {
        let Some(flag) = word.strip_prefix("--") else {
            words.plain.push(word.clone());
            continue;
        };
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (flag, None),
        };
        let Some(spec) = flags::find(route, name) else {
            let known: Vec<String> = route
                .iter()
                .map(|flag| format!("--{}", flag.name))
                .collect();
            let known = known.join(", ");
            return Err(usage(&format!(
                "unknown option --{name}; accepted flags: {known} / 未知的選項 --{name}；可接受的旗標：{known}"
            )));
        };
        let value = match (spec.value, inline) {
            (None, None) => "yes".to_string(),
            (Some(_), Some(value)) => value,
            (Some(_), None) => items
                .next()
                .cloned()
                .ok_or_else(|| usage(&format!("option --{name} needs a value")))?,
            (None, Some(_)) => {
                return Err(usage(&format!("option --{name} does not take a value")));
            }
        };
        words.values.insert(spec.name, value);
    }
    Ok(words)
}

pub fn parse_skill_command(argv: &[String]) -> Result<SkillCommand, WeftonError> {
    let sub = argv.first().map_or("(none)", String::as_str);
    let rest = argv.get(1..).unwrap_or_default();
    match sub {
        "add" => {
            let words = read(rest, flags::SKILL_ADD)?;
            let role = words.get("for").map(|role| match role.as_str() {
                "engineer" => "worker".to_string(),
                _ => role,
            });
            if let Some(role) = &role
                && !ROLES.contains(&role.as_str())
            {
                let all = ROLES.join(", ");
                return Err(usage(&format!(
                    "--for takes one role: {all} / --for 接受一個角色：{all}"
                )));
            }
            Ok(SkillCommand::Add(SkillAddArgs {
                folder: words.one("folder", "資料夾")?,
                project: words.need("project")?,
                role,
                actor: words.get("actor"),
                json: words.get("json").is_some(),
            }))
        }
        "remove" => {
            let words = read(rest, flags::SKILL_REMOVE)?;
            Ok(SkillCommand::Remove(SkillRemoveArgs {
                id: words.one("name", "技能名稱")?,
                project: words.need("project")?,
                actor: words.get("actor"),
                json: words.get("json").is_some(),
            }))
        }
        "list" => {
            let words = read(rest, flags::SKILL_LIST)?;
            words.none()?;
            Ok(SkillCommand::List(SkillListArgs {
                project: words.need("project")?,
                json: words.get("json").is_some(),
            }))
        }
        "route" => {
            let words = read(rest, flags::SKILL_ROUTE)?;
            words.none()?;
            let top = match words.values.get("top") {
                None => 3,
                Some(text) => text
                    .parse()
                    .ok()
                    .filter(|top| (1..=wefton_contracts::seat_skills::MAX).contains(top))
                    .ok_or_else(|| {
                        let max = wefton_contracts::seat_skills::MAX;
                        usage(&format!("skill route needs --top as a whole number from 1 to {max} / skill route 的 --top 需要 1 到 {max} 的整數"))
                    })?,
            };
            Ok(SkillCommand::Route(SkillRouteArgs {
                project: words.need("project")?,
                task: words.need("task")?,
                top,
                json: words.get("json").is_some(),
            }))
        }
        other => Err(usage(&format!(
            "unknown skill subcommand: {other}; use add, list, remove or route / 未知的技能子命令：{other}；可用 add、list、remove、route"
        ))),
    }
}

//! Who is calling: the one reading of the agent binding and of the words
//! that name a caller.
//!
//! A process is bound to an agent by `WEFTON_AGENT_ID`, `WEFTON_AGENT` or
//! `WEFTON_PRINCIPAL`. A bound process is that agent and nothing else: it
//! may not name anyone else with `--actor` or `--from`, and naming nobody
//! means itself, never a person. The command dispatch asks this for every
//! command (terminal, batch and tool calls alike), and the agent channel
//! asks it for the agent the host recorded for the turn.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// The variables that bind a process to an agent.
pub const BINDING_KEYS: [&str; 3] = ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// No agent identity: a person at a terminal.
    Absent,
    /// Bound to this agent id.
    Agent(String),
    /// Refuse: a variable is empty or unreadable, or two name different
    /// agents.
    Broken(String),
}

/// The binding of the environment `value` reads.
pub fn binding_from(value: impl Fn(&str) -> Option<String>) -> Binding {
    let mut ids = Vec::new();
    let mut broken = Vec::new();
    for key in BINDING_KEYS {
        let Some(raw) = value(key) else {
            continue;
        };
        let principal = key == "WEFTON_PRINCIPAL";
        // A person may say so; it binds nothing.
        if principal
            && raw
                .strip_prefix("human:")
                .is_some_and(|name| !name.is_empty())
        {
            continue;
        }
        let id = match raw.strip_prefix("agent:") {
            Some(id) => id,
            None if principal => "",
            None => raw.as_str(),
        };
        if id.is_empty() || id.chars().any(|c| c.is_whitespace() || c.is_control()) {
            broken.push(key);
        } else {
            ids.push(id.to_owned());
        }
    }
    if !broken.is_empty() {
        return Binding::Broken(format!("empty or unreadable {}", broken.join(", ")));
    }
    ids.sort();
    ids.dedup();
    match ids.len() {
        0 => Binding::Absent,
        1 => Binding::Agent(ids.remove(0)),
        _ => Binding::Broken("the variables name different agents".to_owned()),
    }
}

/// The binding of this process. A value that is not text is broken.
pub fn binding() -> Binding {
    let env: BTreeMap<&str, String> = BINDING_KEYS
        .into_iter()
        .filter_map(|key| {
            std::env::var_os(key).map(|value| (key, value.into_string().unwrap_or_default()))
        })
        .collect();
    binding_from(|key| env.get(key).cloned())
}

/// The first word of `argv` that names a caller other than `actor`: every
/// `--actor`, and every `--from` outside `usage` (where it is a time), in
/// both flag forms and however often it is given.
pub fn foreign_claim<'a>(argv: &'a [String], actor: &str) -> Option<&'a str> {
    let sender = argv.first().is_none_or(|word| word != "usage");
    let flags: &[&str] = if sender {
        &["--actor", "--from"]
    } else {
        &["--actor"]
    };
    for (index, word) in argv.iter().enumerate() {
        for flag in flags {
            let claimed = if word == flag {
                argv.get(index + 1).map(String::as_str)
            } else {
                word.strip_prefix(flag)
                    .and_then(|rest| rest.strip_prefix('='))
            };
            if let Some(claimed) = claimed
                && claimed != actor
            {
                return Some(claimed);
            }
        }
    }
    None
}

fn refusal(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.to_owned()))].into(),
    }
}

/// The refusal a bound process gets for naming anyone else: its own id,
/// and — when only `--actor` words name another — the same command with
/// its own id in them, ready to paste. A `--from` that names another
/// refuses without a paste line: re-sending the turn was never asked for.
fn actor_refusal(argv: &[String], actor: &str) -> String {
    let base_en = format!("this process is {actor} and cannot act as anyone else");
    let base_zh = format!("此處理程序是 {actor}，不能以他人身分執行");
    let Some(patched) = actor_claim_patched(argv, actor) else {
        return format!("{base_en}; nothing was done / {base_zh}；未執行任何操作");
    };
    let command = wefton_foundation::next_command::command(&patched);
    format!(
        "{base_en}; run instead: `{command}`; nothing was done / {base_zh}；請改用：`{command}`；未執行任何操作"
    )
}

/// `argv` with every `--actor` value replaced by the bound actor, when
/// that alone clears the foreign claim.
fn actor_claim_patched(argv: &[String], actor: &str) -> Option<Vec<String>> {
    let mut patched = argv.to_vec();
    let mut changed = false;
    let mut index = 0;
    while index < patched.len() {
        if patched[index] == "--actor" {
            if index + 1 < patched.len() {
                patched[index + 1] = actor.to_owned();
                changed = true;
            }
            index += 2;
        } else if patched[index].starts_with("--actor=") {
            patched[index] = format!("--actor={actor}");
            changed = true;
            index += 1;
        } else {
            index += 1;
        }
    }
    if !changed || foreign_claim(&patched, actor).is_some() {
        return None;
    }
    Some(patched)
}

/// Decide the caller of one command: the actor a bound process acts as,
/// or `None` for a person, whose words stand as before.
pub fn admit(argv: &[String], binding: &Binding) -> Result<Option<String>, WeftonError> {
    match binding {
        Binding::Absent => Ok(None),
        Binding::Broken(detail) => Err(refusal(
            "identity_binding_invalid",
            format!(
                "the agent binding cannot be read: {detail}; nothing was done / 無法讀取代理身分綁定：{detail}；未執行任何操作"
            ),
        )),
        Binding::Agent(id) => {
            let actor = format!("agent:{id}");
            if foreign_claim(argv, &actor).is_some() {
                return Err(refusal(
                    "identity_actor_forbidden",
                    actor_refusal(argv, &actor),
                ));
            }
            Ok(Some(actor))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound(pairs: &[(&str, &str)]) -> Binding {
        let env: BTreeMap<&str, &str> = pairs.iter().copied().collect();
        binding_from(|key| env.get(key).map(|value| (*value).to_owned()))
    }

    #[test]
    fn binding_fails_closed() {
        assert_eq!(bound(&[]), Binding::Absent);
        assert_eq!(bound(&[("WEFTON_PRINCIPAL", "human:sam")]), Binding::Absent);
        for pairs in [
            &[("WEFTON_AGENT_ID", "a1")][..],
            &[("WEFTON_AGENT", "agent:a1")],
            &[("WEFTON_PRINCIPAL", "agent:a1"), ("WEFTON_AGENT_ID", "a1")],
        ] {
            assert_eq!(bound(pairs), Binding::Agent("a1".into()), "{pairs:?}");
        }
        for pairs in [
            &[("WEFTON_AGENT_ID", "")][..],
            &[("WEFTON_AGENT", "  ")],
            &[("WEFTON_PRINCIPAL", "agent:")],
            &[("WEFTON_PRINCIPAL", "a1")],
            &[("WEFTON_AGENT_ID", "a1"), ("WEFTON_AGENT", "a2")],
        ] {
            assert!(matches!(bound(pairs), Binding::Broken(_)), "{pairs:?}");
        }
    }

    #[test]
    fn bound_name_claim_refuses_with_its_paste_ready_command() {
        let argv = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let binding = Binding::Agent("a1".into());
        // A seat name where the id belongs: the refusal prints the same
        // command with the bound id, ready to paste.
        for words in [
            &[
                "leader",
                "acquire",
                "--agent",
                "lead",
                "--project",
                "p1",
                "--actor",
                "agent:lead",
            ][..],
            &["task", "show", "t1", "--actor=agent:lead"],
            &[
                "agent",
                "ask",
                "--agent",
                "w1",
                "--actor",
                "agent:lead",
                "--actor",
                "agent:other",
            ],
        ] {
            let error = admit(&argv(words), &binding).expect_err("naming another refuses");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("identity_actor_forbidden".into())),
                "{words:?}"
            );
            assert!(
                error.message.contains("cannot act as anyone else"),
                "{words:?}: {}",
                error.message
            );
            let pasted = format!("run instead: `wefton {}", words[0]);
            assert!(
                error.message.contains(&pasted)
                    && error.message.contains("agent:a1")
                    && !error.message.contains("agent:lead")
                    && !error.message.contains("agent:other"),
                "{words:?}: {}",
                error.message
            );
            assert!(
                error.message.contains("請改用：`wefton"),
                "{words:?}: {}",
                error.message
            );
        }
        // Naming nobody, or itself, passes without any paste line.
        for words in [
            &["leader", "acquire", "--agent", "lead", "--project", "p1"][..],
            &["task", "show", "t1", "--actor", "agent:a1"],
        ] {
            assert!(admit(&argv(words), &binding).is_ok(), "{words:?} must pass");
        }
        // A `--from` that names another refuses with no paste line: the
        // sender is not rewritten.
        let error = admit(
            &argv(&["agent", "ask", "--agent", "w1", "--from", "agent:other"]),
            &binding,
        )
        .expect_err("a foreign sender refuses");
        assert!(
            !error.message.contains("run instead"),
            "no paste line for --from: {}",
            error.message
        );
    }

    #[test]
    fn every_form_of_naming_another_is_seen() {
        let argv = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        for words in [
            &["x", "--actor", "human:a"][..],
            &["x", "--actor=human:a"],
            &["x", "--actor", "agent:me", "--actor", "agent:other"],
            &["x", "--actor", "agent:me "],
            &["x", "--actor", "Agent:me"],
            &["x", "--actor="],
            &["agent", "ask", "--from", "human:a"],
        ] {
            assert!(
                foreign_claim(&argv(words), "agent:me").is_some(),
                "{words:?}"
            );
        }
        for words in [
            &["x", "--actor", "agent:me"][..],
            &["x", "--actor=agent:me"],
            &["x"],
            &["usage", "report", "--from", "2026-01-01"],
        ] {
            assert!(
                foreign_claim(&argv(words), "agent:me").is_none(),
                "{words:?}"
            );
        }
    }
}

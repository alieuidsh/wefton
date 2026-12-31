//! Facts about one running tool, as progress events of a turn: what kind of
//! tool it is, that it printed something, that it went on behind the agent.
//! The turn's supervisor and `runner status` read them.

use wefton_contracts::turn_contract::TurnEventKind;
use wefton_foundation::core_error::JsonValue;

/// The tool printed or reported something.
pub(crate) fn output(activity_id: &str) -> TurnEventKind {
    fact("tool_output", activity_id, None)
}

/// The call of the tool is answered and the tool itself goes on.
pub(crate) fn background(activity_id: &str) -> TurnEventKind {
    fact("tool_background", activity_id, None)
}

/// The runtime's own name for the sort of tool; never its arguments.
pub(crate) fn label(activity_id: &str, sort: &str) -> TurnEventKind {
    let plain = sort.len() <= 64
        && sort
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    fact(
        "tool_label",
        activity_id,
        Some(if plain { sort } else { "tool" }),
    )
}

pub(crate) fn command(
    activity_id: &str,
    command: &str,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> TurnEventKind {
    let safe = wefton_foundation::redact::scrub_secrets(command, held);
    let command: String = safe
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(300)
        .collect();
    fact("tool_command", activity_id, Some(&command))
}

fn fact(kind: &str, activity_id: &str, label: Option<&str>) -> TurnEventKind {
    let mut fields = std::collections::BTreeMap::from([
        ("kind".to_owned(), JsonValue::String(kind.to_owned())),
        (
            "activity_id".to_owned(),
            JsonValue::String(activity_id.to_owned()),
        ),
    ]);
    if let Some(label) = label {
        fields.insert("label".to_owned(), JsonValue::String(label.to_owned()));
    }
    TurnEventKind::Progress {
        detail: JsonValue::Object(fields),
    }
}

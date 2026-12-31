//! The shape of every refused `--json` answer.

pub fn code_of(exit: u8) -> &'static str {
    match exit {
        2 => "usage_error",
        3 => "not_available",
        6 => "refused",
        _ => "failed",
    }
}

/// The shape of every refused `--json` answer, added to what a command already says.
pub fn refusal(
    exit: u8,
    reason: &str,
    message: &str,
    mut body: serde_json::Value,
) -> serde_json::Value {
    let chinese = message
        .rsplit_once(" / ")
        .map(|(_, rest)| rest)
        .filter(|rest| rest.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
        .map_or_else(
            || format!("指令被拒絕（原因代碼：{reason}）；英文說明見 message"),
            str::to_owned,
        );
    body["ok"] = false.into();
    // A command that already names its own code keeps it.
    if body.get("code").is_none() {
        body["code"] = code_of(exit).into();
    }
    body["reason"] = reason.into();
    body["message"] = message.into();
    body["messageZh"] = chinese.into();
    body
}

/// Adds the refusal members to a JSON object a command wrote by hand.
pub(crate) fn extend(object: String, reason: &str, message: &str) -> String {
    let mut members = refusal(2, reason, message, serde_json::json!({}));
    if let Some(members) = members.as_object_mut()
        && object.contains("\"reason\":")
    {
        members.remove("reason");
    }
    let members = members.to_string();
    match object.strip_suffix('}') {
        Some(head) => format!("{head},{}", &members[1..]),
        None => object,
    }
}

use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_foundation::core_error::WeftonError;

use super::usage_error;

pub(super) fn actor_valid(actor: &str) -> bool {
    if let Some((kind, rest)) = actor.split_once(':') {
        matches!(kind, "human" | "agent")
            && !rest.is_empty()
            && !rest.chars().any(char::is_whitespace)
    } else {
        false
    }
}

pub(super) fn parse_context_policy(value: &str) -> Result<ContextPolicy, WeftonError> {
    match value {
        "continue" => Ok(ContextPolicy::Continue),
        "compact" => Ok(ContextPolicy::Compact),
        "fresh" => Ok(ContextPolicy::Fresh),
        _ => Err(usage_error(
            "--context must be one of continue, compact, fresh",
            "context_invalid",
        )),
    }
}

pub(super) fn parse_positive_u64(flag: &str, value: &str) -> Result<u64, WeftonError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(usage_error(
            &format!("invalid {flag}: must be a positive integer"),
            "flag_value_invalid",
        ));
    }
    let parsed: u64 = value.parse().map_err(|_| {
        usage_error(
            &format!("invalid {flag}: must be a positive integer"),
            "flag_value_invalid",
        )
    })?;
    Ok(parsed)
}

pub(super) fn split_flag(flag: &str) -> (&str, Option<&str>) {
    let body = flag.strip_prefix("--").unwrap_or(flag);
    match body.split_once('=') {
        Some((key, value)) => (key, Some(value)),
        None => (body, None),
    }
}

pub(super) fn take_value(
    key: &str,
    inline: Option<&str>,
    args: &mut &[String],
) -> Result<String, WeftonError> {
    if let Some(value) = inline {
        *args = &args[1..];
        return Ok(value.to_string());
    }
    if args.len() < 2 || args[1].starts_with("--") {
        return Err(usage_error(
            &format!("option --{key} needs a value"),
            "flag_needs_value",
        ));
    }
    let value = args[1].clone();
    *args = &args[2..];
    Ok(value)
}

pub(super) fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

pub(super) fn unknown_session_subcommand(sub: Option<&str>) -> WeftonError {
    let valid = ["run", "stop"];
    let shown = sub.filter(|text| !text.is_empty()).unwrap_or("(none)");
    let mut message = format!(
        "unknown session subcommand: {shown}; valid subcommands: {}",
        valid.join(", ")
    );
    if let Some(word) = sub.filter(|text| !text.is_empty()) {
        let closest = valid
            .iter()
            .map(|cand| (edit_distance(word, cand), *cand))
            .min();
        if let Some((distance, cand)) = closest
            && distance <= 2
        {
            message.push_str(&format!("; closest spelling: {cand}"));
        }
    }
    usage_error(&message, "invalid_subcommand")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_actor_refuses_a_model_claim() {
        assert!(actor_valid("human:op"));
        assert!(actor_valid("agent:a1"));
        assert!(!actor_valid("bogus"));
        assert!(!actor_valid("model:"));
        assert!(
            !actor_valid("model:atlas"),
            "sessions take --actor human:<name> or agent:<id>"
        );
    }
}

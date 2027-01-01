use wefton_foundation::core_error::WeftonError;

/// Check written choices before spawn or ask trims optional values. Only
/// omission may select a default or allocate a fresh request id.
pub(super) fn agent_pairs(
    argv: &[String],
    known_flag: impl Fn(&str) -> bool,
    invalid: fn(String) -> WeftonError,
) -> Result<Vec<(String, String)>, WeftonError> {
    let pairs = parse_pairs(argv, known_flag, invalid)?;
    let raw = |key: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    if let Err(choice) = wefton_contracts::choice::Choice::parse(raw("model"), raw("effort")) {
        let mut error = invalid(choice.message);
        error.details.insert(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(choice.reason.into()),
        );
        return Err(error);
    }
    for (name, value) in &pairs {
        if matches!(
            name.as_str(),
            "runtime" | "author-runtime" | "from" | "request-id" | "role" | "name"
        ) && value.trim().is_empty()
        {
            return Err(invalid(format!(
                "--{name} must not be blank / --{name} 不可為空"
            )));
        }
    }
    Ok(pairs)
}

pub(crate) fn parse_pairs(
    argv: &[String],
    known_flag: impl Fn(&str) -> bool,
    invalid: fn(String) -> WeftonError,
) -> Result<Vec<(String, String)>, WeftonError> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut items = argv.iter();
    while let Some(raw) = items.next() {
        let Some(name) = raw.strip_prefix("--") else {
            return Err(invalid(format!("unexpected argument: {raw}")));
        };
        if name == "json" {
            continue;
        }
        if !known_flag(name) {
            return Err(invalid(format!(
                "unknown flag: --{name} / 未知旗標：--{name}"
            )));
        }
        if pairs.iter().any(|(seen, _)| seen == name) {
            return Err(invalid(format!("flag given twice: --{name}")));
        }
        match items.next() {
            Some(value) if !value.starts_with("--") => {
                pairs.push((name.to_string(), value.clone()));
            }
            _ => return Err(invalid(format!("flag needs a value: --{name}"))),
        }
    }
    Ok(pairs)
}

/// Takes the valueless `switch` (written with its dashes) out of the words:
/// whether it was there, and the rest for [`parse_pairs`].
pub(crate) fn take_switch(argv: &[String], switch: &str) -> (bool, Vec<String>) {
    let rest: Vec<String> = argv
        .iter()
        .filter(|word| *word != switch)
        .cloned()
        .collect();
    (rest.len() != argv.len(), rest)
}

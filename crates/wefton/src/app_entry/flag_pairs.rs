use wefton_foundation::core_error::WeftonError;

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

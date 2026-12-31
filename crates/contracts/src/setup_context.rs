//! Bounded answers shared by setup and the installed runtime launcher.
use wefton_foundation::core_error::JsonValue;

pub const MAX_BYTES: usize = 64 * 1024;

fn valid<'a, T>(mut runtimes: impl ExactSizeIterator<Item = (&'a str, Option<T>)>) -> bool
where
    T: ExactSizeIterator<Item = (&'a str, Option<&'a str>)>,
{
    runtimes.len() <= 32
        && runtimes.all(|(id, options)| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                && options.is_some_and(|mut options| {
                    options.len() <= 32
                        && options.all(|(name, value)| {
                            !name.is_empty()
                                && name.len() <= 20
                                && name.bytes().all(|b| {
                                    b.is_ascii_lowercase()
                                        || b.is_ascii_digit()
                                        || matches!(b, b'_' | b'-')
                                })
                                && matches!(value, Some("on" | "off"))
                        })
                })
        })
}

pub fn runtime_options_valid(value: &JsonValue) -> bool {
    let JsonValue::Object(runtimes) = value else {
        return false;
    };
    valid(runtimes.iter().map(|(id, options)| {
        let options = match options {
            JsonValue::Object(map) => Some(map.iter().map(|(name, value)| {
                let value = match value {
                    JsonValue::String(value) => Some(value.as_str()),
                    _ => None,
                };
                (name.as_str(), value)
            })),
            _ => None,
        };
        (id.as_str(), options)
    }))
}

pub fn stored_runtime_options(
    value: &serde_json::Value,
) -> Option<&serde_json::Map<String, serde_json::Value>> {
    let runtimes = value.as_object()?;
    valid(runtimes.iter().map(|(id, options)| {
        (
            id.as_str(),
            options.as_object().map(|map| {
                map.iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
            }),
        )
    }))
    .then_some(runtimes)
}

pub fn decode(bytes: &[u8]) -> Option<serde_json::Value> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut context: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if let Some(answers) = context
        .get_mut("answers")
        .and_then(serde_json::Value::as_object_mut)
        && answers
            .get("runtimeOptions")
            .is_some_and(|options| stored_runtime_options(options).is_none())
    {
        answers.insert("runtimeOptions".into(), serde_json::Value::Null);
    }
    Some(context)
}

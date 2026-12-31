use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_model_rules::model_policy::ModelPolicy;

pub(super) fn validate_explicit(
    policy: &ModelPolicy,
    runtime: &str,
    model: &str,
    effort: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    let matches_entry = |entry: &str| {
        entry
            .split_once('/')
            .is_some_and(|(listed_runtime, listed_model)| {
                canonical_runtime_id(listed_runtime) == canonical_runtime_id(runtime)
                    && listed_model == model
            })
    };
    match validate(policy, runtime, Some(model), effort) {
        Err(error)
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "model_not_in_catalog")
                && !model.is_empty()
                && model.trim() == model
                && !model.chars().any(char::is_control)
                && (policy.allowed_models.is_empty()
                    || policy
                        .allowed_models
                        .iter()
                        .any(|entry| matches_entry(entry)))
                && !policy
                    .denied_models
                    .iter()
                    .any(|entry| matches_entry(entry)) =>
        {
            Ok(Some(model.to_owned()))
        }
        result => result,
    }
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.chars().count()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.chars().enumerate() {
            let old = row[j + 1];
            row[j + 1] = (old + 1)
                .min(row[j] + 1)
                .min(previous + usize::from(ca != cb));
            previous = old;
        }
    }
    *row.last().unwrap_or(&0)
}

fn echoes_supplied(catalog: &str, supplied: &str) -> bool {
    !catalog.is_empty()
        && !supplied.is_empty()
        && (catalog.contains(supplied) || supplied.contains(catalog))
}

fn error(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(super) fn validate(
    policy: &ModelPolicy,
    runtime: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    let Some(model) = model else { return Ok(None) };
    let key = normalize(model);
    if key.is_empty() {
        return Err(error(
            "model_not_in_catalog",
            "model must not be blank".into(),
        ));
    }
    let candidates: Vec<_> = policy
        .catalog
        .iter()
        .filter(|row| canonical_runtime_id(&row.cli) == canonical_runtime_id(runtime))
        .collect();
    let mut matches: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|row| normalize(&row.model) == key)
        .collect();
    if matches.is_empty() {
        matches = candidates
            .iter()
            .copied()
            .filter(|row| row.cli_id.as_deref().is_some_and(|id| normalize(id) == key))
            .collect();
    }
    if matches.len() > 1 {
        return Err(error(
            "model_ambiguous",
            "model name matches multiple catalog entries".into(),
        ));
    }
    let Some(row) = matches.first() else {
        let closest = candidates
            .iter()
            .min_by_key(|row| {
                let model = distance(&key, &normalize(&row.model));
                row.cli_id
                    .as_deref()
                    .map_or(model, |alias| model.min(distance(&key, &normalize(alias))))
            })
            .map_or_else(|| "none".to_owned(), |row| row.model.clone());

        let closest = if echoes_supplied(&closest, model)
            || effort.is_some_and(|value| echoes_supplied(&closest, value))
        {
            "none".to_owned()
        } else {
            closest
        };
        return Err(error(
            "model_not_in_catalog",
            format!("model name is not in the {runtime} catalog; closest catalog id: {closest}"),
        ));
    };
    if effort.is_some_and(|effort| !row.efforts.iter().any(|allowed| allowed == effort)) {
        let supported = if echoes_supplied(&row.model, model)
            || effort.is_some_and(|value| echoes_supplied(&row.model, value))
        {
            "the selected model".to_owned()
        } else {
            row.model.clone()
        };
        let valid_efforts = if row.efforts.is_empty() {
            "none".to_owned()
        } else {
            row.efforts.join(", ")
        };
        return Err(error(
            "effort_not_in_model",
            format!("effort is not supported by {supported}; valid efforts: {valid_efforts}"),
        ));
    }
    Ok(Some(row.model.clone()))
}

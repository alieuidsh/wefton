use std::collections::BTreeMap;
use wefton_feature_ports::setup::SetupScreen;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_setup_rules::engine::{
    FieldError, OnOffChoice, SetupChoices, SetupEngineResult, SetupEvaluationInput, SetupStatus,
    evaluate_setup, setup_defaults, validate_answers,
};
use wefton_setup_rules::i18n::SetupLanguage;

fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}
fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}
fn choices() -> SetupChoices {
    SetupChoices {
        data_dir: vec![],
        sandbox: vec![],
        runtime: vec![],
        variant: vec![],
        review: vec!["on".into(), "off".into()],
        allow_api_key_models: vec!["on".into(), "off".into()],
        search_by_meaning: vec!["on".into(), "off".into()],
    }
}
fn fixture(answers: JsonValue, signed: bool) -> SetupEvaluationInput {
    let runtimes = if signed {
        vec!["example.runtime".to_string()]
    } else {
        vec![]
    };
    SetupEvaluationInput {
        answers,
        defaults: setup_defaults(
            &std::env::temp_dir().join("c3-optin"),
            runtimes.first().map(String::as_str),
        ),
        signed_in_runtimes: runtimes.clone(),
        offered_runtimes: runtimes,
        meaning_machine: None,
    }
}
fn evaluate(input: &SetupEvaluationInput, lang: SetupLanguage) -> SetupEngineResult {
    match evaluate_setup(input, SetupScreen::Setting, lang) {
        Ok(result) => result,
        Err(error) => panic!("evaluation failed: {}", error.message),
    }
}
fn field(value: JsonValue) -> JsonValue {
    object(vec![("allowApiKeyModels", value)])
}
fn error(allowed: &[&str]) -> Vec<FieldError> {
    vec![FieldError {
        field_id: "allowApiKeyModels".to_string(),
        code: "INVALID_INPUT".to_string(),
        allowed_values: allowed.iter().map(|s| s.to_string()).collect(),
    }]
}
fn pi_offered(answers: JsonValue) -> SetupEvaluationInput {
    SetupEvaluationInput {
        answers,
        defaults: setup_defaults(&std::env::temp_dir().join("c3-optin"), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec!["pi.pi".to_string()],
        meaning_machine: None,
    }
}

#[test]
fn optin_has_no_separate_question() {
    // There is no API question: choosing Pi in the CLI list IS the
    // Yes. Both languages ask exactly the two questions.
    for lang in [SetupLanguage::En, SetupLanguage::ZhTw] {
        let result = evaluate(&fixture(object(vec![]), true), lang);
        let ids: Vec<_> = result.questions.iter().map(|q| q.id.as_str()).collect();
        assert_eq!(ids, ["runtime", "searchByMeaning"]);
        let positions: Vec<_> = result
            .questions
            .iter()
            .map(|q| (q.position, q.total))
            .collect();
        assert_eq!(
            positions,
            (1..=2).map(|n| (Some(n), Some(2))).collect::<Vec<_>>()
        );
    }
    assert_eq!(
        setup_defaults(&std::env::temp_dir(), None).allow_api_key_models,
        Some(OnOffChoice::Off)
    );
}

#[test]
fn optin_pi_choice_is_the_yes() {
    let answers = object(vec![("runtime", string("pi.pi"))]);
    let result = evaluate(&pi_offered(answers), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Questions);
    assert!(result.field_errors.is_empty());
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::On));
    assert_eq!(result.answers.runtime.as_deref(), Some("pi.pi"));
}

#[test]
fn optin_pi_choice_with_explicit_off_stays_off() {
    // The contradiction (Pi chosen, API said off) is refused where
    // the actor is known; the engine records no consent for it.
    let answers = object(vec![
        ("runtime", string("pi.pi")),
        ("allowApiKeyModels", string("off")),
    ]);
    let result = evaluate(&pi_offered(answers), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_prefilled_pi_is_not_consent() {
    // A returning Pi user prefills Pi, but only an explicit answer
    // is consent: the engine leaves the opt-in off and the saved
    // Yes is read separately.
    let runtimes = vec!["pi.pi".to_string()];
    let input = SetupEvaluationInput {
        answers: object(vec![
            ("useDefaults", JsonValue::Bool(true)),
            ("environmentReady", JsonValue::Bool(true)),
            ("skillsTarget", string("skip")),
            ("loginRuntimes", JsonValue::Array(vec![])),
            ("confirm", JsonValue::Bool(true)),
        ]),
        defaults: setup_defaults(&std::env::temp_dir().join("c3-optin"), None),
        signed_in_runtimes: runtimes.clone(),
        offered_runtimes: runtimes,
        meaning_machine: None,
    };
    let result = evaluate(&input, SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Ready);
    assert_eq!(result.answers.runtime.as_deref(), Some("pi.pi"));
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_other_runtime_is_not_consent() {
    let answers = object(vec![("runtime", string("example.runtime"))]);
    let result = evaluate(&fixture(answers, true), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_absent() {
    let answers = object(vec![]);
    assert_eq!(
        validate_answers(&answers, &choices()),
        Vec::<FieldError>::new()
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_use_defaults() {
    let result = evaluate(
        &fixture(object(vec![("useDefaults", JsonValue::Bool(true))]), false),
        SetupLanguage::En,
    );
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_supplied_default_on() {
    let mut input = fixture(object(vec![]), false);
    input.defaults.allow_api_key_models = Some(OnOffChoice::On);
    let result = evaluate(&input, SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_off() {
    let answers = field(string("off"));
    assert_eq!(
        validate_answers(&answers, &choices()),
        Vec::<FieldError>::new()
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_on() {
    let answers = field(string("on"));
    assert_eq!(
        validate_answers(&answers, &choices()),
        Vec::<FieldError>::new()
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::On));
}

#[test]
fn optin_on_defaults() {
    let answers = object(vec![
        ("allowApiKeyModels", string("on")),
        ("useDefaults", JsonValue::Bool(true)),
    ]);
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::On));
}

#[test]
fn optin_invalid_null() {
    let answers = field(JsonValue::Null);
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_true() {
    let answers = field(JsonValue::Bool(true));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_false() {
    let answers = field(JsonValue::Bool(false));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_number() {
    let answers = field(JsonValue::Number(JsonNumber::Signed(1)));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_array() {
    let answers = field(JsonValue::Array(vec![]));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_object() {
    let answers = field(JsonValue::Object(BTreeMap::new()));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_yes() {
    let answers = field(string("yes"));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_no() {
    let answers = field(string("no"));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_empty() {
    let answers = field(string(""));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_uppercase() {
    let answers = field(string("ON"));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_sometimes() {
    let answers = field(string("sometimes"));
    assert_eq!(
        validate_answers(&answers, &choices()),
        error(&["on", "off"])
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_other_error() {
    let answers = object(vec![
        ("allowApiKeyModels", string("on")),
        ("review", string("bad")),
    ]);
    let errors = validate_answers(&answers, &choices());
    assert_eq!(
        errors,
        vec![FieldError {
            field_id: "review".into(),
            code: "INVALID_INPUT".into(),
            allowed_values: vec!["on".into(), "off".into()],
        }]
    );
}

#[test]
fn optin_custom_choices() {
    let mut supplied = choices();
    supplied.allow_api_key_models = vec!["on".into()];
    let answers = field(string("off"));
    assert_eq!(validate_answers(&answers, &supplied), error(&["on"]));
}

#[test]
fn optin_write_plan_copy() {
    let complete = |value| {
        object(vec![
            ("allowApiKeyModels", string(value)),
            ("useDefaults", JsonValue::Bool(true)),
            ("environmentReady", JsonValue::Bool(true)),
            ("skillsTarget", string("skip")),
            ("loginRuntimes", JsonValue::Array(vec![])),
            ("confirm", JsonValue::Bool(true)),
        ])
    };
    let on = evaluate(&fixture(complete("on"), true), SetupLanguage::En);
    let off = evaluate(&fixture(complete("off"), true), SetupLanguage::En);
    assert_eq!(on.status, SetupStatus::Ready);
    assert_eq!(off.status, SetupStatus::Ready);
    assert_eq!(on.answers.allow_api_key_models, Some(OnOffChoice::On));
    assert_eq!(off.answers.allow_api_key_models, Some(OnOffChoice::Off));
    assert_eq!(on.writes, off.writes);
    let mut next = fixture(object(vec![]), false);
    next.defaults = on.answers;
    let result = evaluate(&next, SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::Off));
}

#[test]
fn optin_invalid_empty_eval() {
    let answers = field(JsonValue::String("".to_string()));
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_unicode() {
    let answers = field(JsonValue::String("是".to_string()));
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_whitespace() {
    let answers = field(JsonValue::String(" on ".to_string()));
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_invalid_huge() {
    let answers = field(JsonValue::String("x".repeat(10000)));
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors, error(&["on", "off"]));
}

#[test]
fn optin_other_control() {
    let answers = object(vec![
        ("allowApiKeyModels", string("on")),
        ("review", string("on")),
    ]);
    assert_eq!(
        validate_answers(&answers, &choices()),
        Vec::<FieldError>::new()
    );
    let result = evaluate(&fixture(answers, false), SetupLanguage::En);
    assert_eq!(result.answers.allow_api_key_models, Some(OnOffChoice::On));
}

#[test]
fn review_is_never_asked_and_only_an_answer_is_a_choice() {
    let unanswered = object(vec![("useDefaults", JsonValue::Bool(true))]);
    let result = evaluate(&fixture(unanswered, false), SetupLanguage::En);
    assert_eq!(result.answers.review, None);
    assert!(
        result.questions.iter().all(|q| q.id != "review"),
        "review is never asked"
    );
    let answered = object(vec![("review", string("t3-only"))]);
    let result = evaluate(&fixture(answered, false), SetupLanguage::En);
    assert_eq!(result.answers.review.as_deref(), Some("t3-only"));
}

#[test]
fn break_pi_short_spelling_is_consent_like_canonical() {
    // Aliases.rs says every place compares runtime ids
    // through canonical_runtime_id, so no spelling bypasses a check.
    // The engine exact-matches "pi.pi": "pi", case and space variants are
    // Invalid instead of consent.
    for alias in ["pi", " PI ", "Pi.Pi", "PI.PI", "  pi.pi  "] {
        let answers = object(vec![("runtime", string(alias))]);
        let result = evaluate(&pi_offered(answers), SetupLanguage::En);
        assert_eq!(result.answers.runtime.as_deref(), Some("pi.pi"));
        assert_ne!(
            result.status,
            SetupStatus::Invalid,
            "alias {alias:?} must not be Invalid: {:?}",
            result.field_errors
        );
        assert!(
            result.field_errors.is_empty(),
            "alias {alias:?}: {:?}",
            result.field_errors
        );
        assert_eq!(
            result.answers.allow_api_key_models,
            Some(OnOffChoice::On),
            "alias {alias:?} must record Pi consent"
        );
    }
}

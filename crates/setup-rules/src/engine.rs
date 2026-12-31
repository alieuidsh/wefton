#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupVariant {
    Plain,
    Browser,
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnOffChoice {
    On,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionInput {
    Path,
    Menu,
    Notice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupStatus {
    Questions,
    Invalid,
    Cancelled,
    Blocked,
    PreparationRequired,
    ConfirmationRequired,
    Confirm,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionRole {
    Option,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupQuestion {
    pub id: String,
    pub label: String,
    pub explanation: String,
    pub default: Option<String>,
    pub choices: Vec<String>,
    pub input: crate::engine::QuestionInput,
    pub runtime: Option<String>,
    pub role: Option<crate::engine::QuestionRole>,
    pub notice: Option<String>,
    pub position: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field_id: String,
    pub code: String,
    pub allowed_values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupAnswers {
    pub data_dir: Option<String>,
    pub confirmed_data_dir: Option<String>,
    pub runtime: Option<String>,
    pub sandbox: Option<String>,
    pub variant: Option<crate::engine::SetupVariant>,
    pub review: Option<String>,
    pub allow_api_key_models: Option<crate::engine::OnOffChoice>,
    pub search_by_meaning: Option<crate::engine::OnOffChoice>,
    pub confirm: Option<bool>,
    pub use_defaults: Option<bool>,
    pub environment_ready: Option<bool>,
    pub skills_target: Option<String>,
    pub skills_confirmed: Option<bool>,
    pub skills_overwrite: Option<bool>,
    pub login_runtimes: Vec<String>,
    pub runtime_options: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::engine::OnOffChoice>,
    >,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupChoices {
    pub data_dir: Vec<String>,
    pub sandbox: Vec<String>,
    pub runtime: Vec<String>,
    pub variant: Vec<String>,
    pub review: Vec<String>,
    pub allow_api_key_models: Vec<String>,
    pub search_by_meaning: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetupEvaluationInput {
    pub answers: wefton_foundation::core_error::JsonValue,
    pub defaults: crate::engine::SetupAnswers,
    pub signed_in_runtimes: Vec<String>,
    pub offered_runtimes: Vec<String>,
    /// What this machine looks like for the meaning-search model, or
    /// `None` to ask the meaning question plainly.
    pub meaning_machine: Option<crate::meaning_machine::MeaningMachine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupIntegrity {
    NpmLock,
    VendorChecksum,
    HttpsOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupInstallDetails {
    pub runtime: String,
    pub name: String,
    pub integrity: Option<crate::engine::SetupIntegrity>,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupEngineResult {
    pub explanation: String,
    pub install_details: Vec<crate::engine::SetupInstallDetails>,
    pub path_notice: Option<String>,
    pub cleanup_notice: Option<String>,
    pub status: crate::engine::SetupStatus,
    pub screen: Option<wefton_feature_ports::setup::SetupScreen>,
    pub questions: Vec<crate::engine::SetupQuestion>,
    pub field_errors: Vec<crate::engine::FieldError>,
    pub answers: crate::engine::SetupAnswers,
    pub resolved_data_dir: Option<String>,
    pub writes: Vec<std::path::PathBuf>,
}

use crate::i18n::{copy_lang, embedded_catalog, setup_text};
use std::collections::BTreeMap;
use std::path::PathBuf;
use wefton_feature_ports::setup::SetupScreen;
use wefton_foundation::core_error::{ErrorCode, JsonValue, error_code_text, wefton_error};
use wefton_foundation::redact::{held_value_registry, scrub_secrets};

pub fn canonical_screen(
    screen: wefton_feature_ports::setup::SetupScreen,
) -> wefton_feature_ports::setup::SetupScreen {
    match screen {
        SetupScreen::Defaults => SetupScreen::Setting,
        SetupScreen::Welcome => SetupScreen::Agents,
        other => other,
    }
}

pub fn setup_defaults(
    data_dir: &std::path::Path,
    offered_runtime: Option<&str>,
) -> crate::engine::SetupAnswers {
    let mut answers = blank_answers();
    answers.data_dir = Some(data_dir.to_string_lossy().into_owned());
    answers.sandbox = Some(data_dir.join("sandbox.json").to_string_lossy().into_owned());
    answers.runtime = offered_runtime.map(str::to_string);
    answers.variant = Some(SetupVariant::Plain);
    answers.allow_api_key_models = Some(OnOffChoice::Off);
    answers.search_by_meaning = Some(OnOffChoice::Off);
    answers
}

/// Validate the supplied fields before runtime discovery. Eligibility is
/// checked against the actual signed-in inventory by evaluate_setup.
pub fn validate_answer_shape(answers: &JsonValue) -> Vec<FieldError> {
    let mut choices = engine_choices(&[], &[]);
    if let JsonValue::Object(map) = answers
        && let Some(JsonValue::String(id)) = map.get("runtime")
        && !id.trim().is_empty()
    {
        choices.runtime.push(runtime_answer(id).to_owned());
    }
    validate_answers(answers, &choices)
}

pub fn validate_answers(
    answers: &wefton_foundation::core_error::JsonValue,
    choices: &crate::engine::SetupChoices,
) -> Vec<crate::engine::FieldError> {
    let JsonValue::Object(map) = answers else {
        return vec![field_error("answers", Vec::new())];
    };
    map.iter()
        .filter(|(key, value)| has_secret(value) || !shape_ok(key, value, choices, true))
        .map(|(key, _)| field_error(key, allowed_for(key, choices)))
        .collect()
}

pub fn evaluate_setup(
    input: &crate::engine::SetupEvaluationInput,
    screen: wefton_feature_ports::setup::SetupScreen,
    lang: crate::i18n::SetupLanguage,
) -> Result<crate::engine::SetupEngineResult, wefton_foundation::core_error::WeftonError> {
    let mut catalog = embedded_catalog().map_err(|why| {
        let message = format!("the embedded setup asset cannot be read: {why}");
        let (code, held, none) = (
            ErrorCode::IntegrityFailure,
            held_value_registry(),
            BTreeMap::new(),
        );
        wefton_error(code, &message, &none, &held)
    })?;
    crate::opt_m6::add_m6_texts(&mut catalog);
    let text = |key: &str| setup_text(&catalog, copy_lang(&lang), key);
    let signed_in = &input.signed_in_runtimes;
    let choices = engine_choices(signed_in, &input.offered_runtimes);
    let mut result = SetupEngineResult {
        explanation: String::new(),
        install_details: Vec::new(),
        path_notice: None,
        cleanup_notice: None,
        status: SetupStatus::Questions,
        screen: Some(canonical_screen(screen)),
        questions: Vec::new(),
        field_errors: Vec::new(),
        answers: blank_answers(),
        resolved_data_dir: None,
        writes: Vec::new(),
    };
    let default_errors = default_secret_errors(&input.defaults, &choices);
    if !default_errors.is_empty() {
        return Ok(invalid(result, default_errors, &text));
    }
    let defaults = effective_defaults(input);
    result.questions = build_questions(&defaults, &choices, &text, input.meaning_machine.as_ref());
    result.install_details = signed_in
        .iter()
        .map(|id| SetupInstallDetails {
            runtime: id.clone(),
            name: text(&format!("runtime.{id}")).unwrap_or_default(),
            integrity: None,
            explanation: text("install.integrity.unknown").unwrap_or_default(),
        })
        .collect();
    result.answers = copy_answers(&defaults);
    let JsonValue::Object(map) = &input.answers else {
        let errors = validate_answers(&input.answers, &choices);
        return Ok(invalid(result, errors, &text));
    };
    let known = login_choices(input);
    let errors: Vec<FieldError> = map
        .iter()
        .filter(|(key, value)| {
            let login_bad = key.as_str() == LOGIN && !login_ok(value, &known);
            has_secret(value) || !shape_ok(key, value, &choices, false) || login_bad
        })
        .map(|(key, value)| match key.as_str() {
            LOGIN if has_secret(value) => field_error(key, Vec::new()),
            LOGIN => field_error(key, known.clone()),
            _ => field_error(key, allowed_for(key, &choices)),
        })
        .collect();
    if !errors.is_empty() {
        return Ok(invalid(result, errors, &text));
    }
    if matches!(map.get("confirm"), Some(JsonValue::Bool(false))) {
        result.status = SetupStatus::Cancelled;
        result.explanation = text("cancelled").unwrap_or_default();
        return Ok(result);
    }
    let mut selected = merge_answers(&defaults, map);
    let cannot_run = input.meaning_machine.as_ref().is_some_and(|machine| {
        matches!(
            crate::meaning_machine::classify(machine),
            crate::meaning_machine::MeaningClass::CannotRun(_)
        )
    });
    if cannot_run {
        // Words only on a machine that cannot run the model: an
        // explicit Yes is refused with the one line, a stored Yes
        // quietly becomes No.
        let explicit_on = matches!(
            map.get("searchByMeaning"),
            Some(JsonValue::String(value)) if value == "on"
        );
        if explicit_on {
            return Ok(invalid(
                result,
                vec![field_error("searchByMeaning", vec!["off".to_string()])],
                &text,
            ));
        }
        selected.search_by_meaning = Some(OnOffChoice::Off);
    }
    let errors = selected_errors(&selected, map, &choices);
    if !errors.is_empty() {
        return Ok(invalid(result, errors, &text));
    }
    if selected.skills_target.is_none() {
        selected.skills_target = Some("skip".to_string());
    }
    if selected.confirm == Some(true)
        && selected.confirmed_data_dir.is_none()
        && selected.data_dir.is_some()
        && selected.data_dir == defaults.data_dir
    {
        selected.confirmed_data_dir = selected.data_dir.clone();
    }
    let data_dir = selected.data_dir.clone().unwrap_or_default();
    result.resolved_data_dir = Some(data_dir.clone());
    result.writes = vec![PathBuf::from(&data_dir).join("context.json")];
    if let (Some(_), Some(sandbox)) = (&selected.runtime, &selected.sandbox) {
        result.writes.push(PathBuf::from(sandbox));
    }
    let (status, key) = progress_status(&selected, map);
    let ready = status == SetupStatus::Ready;
    result.status = status;
    result.explanation = text(key).unwrap_or_default();
    // A finished setup with one signed-in vendor names the vendor
    // question and the command that answers it, so a person with one
    // subscription meets it at the start and not at the first review.
    if ready
        && distinct_signed_in_vendors(&input.signed_in_runtimes) == 1
        && let Some(note) = text("review.answer.one")
    {
        if result.explanation.is_empty() {
            result.explanation = note;
        } else {
            result.explanation.push_str(". ");
            result.explanation.push_str(&note);
        }
    }
    result.answers = selected;
    Ok(result)
}

type Answers = BTreeMap<String, JsonValue>;
const LOGIN: &str = "loginRuntimes";
const FLAGS: [&str; 5] = [
    "useDefaults",
    "confirm",
    "environmentReady",
    "skillsConfirmed",
    "skillsOverwrite",
];
const TEXTS: [&str; 2] = ["confirmedDataDir", "skillsTarget"];
const PATHS: [&str; 2] = ["dataDir", "sandbox"];
const MAX_CHARS: usize = 4096;

/// The values of the project setting `review.mode`.
pub const REVIEW_MODES: [&str; 3] = ["standard", "t3-only", "off"];

/// The runtime id of Pi, the agent that runs on the person's own API
/// key. Mirrors `wefton_usage::api_route::RUNTIME`; setup-rules cannot
/// depend on the usage crate, so the id is repeated here. Choosing Pi
/// in setup IS the person's Yes to paid-by-use API keys: there is no
/// separate API question.
pub const PI_RUNTIME: &str = "pi.pi";

/// Keep other runtime names as offered, including custom registry ids.
pub fn runtime_answer(id: &str) -> &str {
    if wefton_contracts::runtime_list::aliases::canonical_runtime_id(id) == PI_RUNTIME {
        PI_RUNTIME
    } else {
        id
    }
}

fn allowed_for(key: &str, choices: &SetupChoices) -> Vec<String> {
    match key {
        "dataDir" => choices.data_dir.clone(),
        "sandbox" => choices.sandbox.clone(),
        "runtime" => choices.runtime.clone(),
        "variant" => choices.variant.clone(),
        "review" => choices.review.clone(),
        "allowApiKeyModels" => choices.allow_api_key_models.clone(),
        "searchByMeaning" => choices.search_by_meaning.clone(),
        _ => Vec::new(),
    }
}

fn shape_ok(key: &str, value: &JsonValue, choices: &SetupChoices, with_paths: bool) -> bool {
    if key == "review" && matches!(value, JsonValue::String(v) if v == "on") {
        return true;
    }
    if key == "runtimeOptions" {
        return wefton_contracts::setup_context::runtime_options_valid(value);
    }
    match value {
        _ if FLAGS.contains(&key) => matches!(value, JsonValue::Bool(_)),
        _ if TEXTS.contains(&key) => matches!(value, JsonValue::String(_)),
        JsonValue::String(s) if PATHS.contains(&key) => !with_paths || path_ok(s),
        _ if PATHS.contains(&key) => false,
        JsonValue::Array(items) if key == LOGIN => items.iter().all(|i| string_of(i).is_some()),
        JsonValue::String(s) if key == "runtime" => {
            choices.runtime.iter().any(|id| id == runtime_answer(s))
        }
        JsonValue::String(s) => allowed_for(key, choices).contains(s),
        _ => false,
    }
}

fn string_of(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn login_ok(value: &JsonValue, known: &[String]) -> bool {
    let known_id = |i: &JsonValue| string_of(i).is_some_and(|s| known.contains(&s));
    matches!(value, JsonValue::Array(items) if items.iter().all(known_id))
}

fn login_choices(input: &SetupEvaluationInput) -> Vec<String> {
    let mut known = input.offered_runtimes.clone();
    for id in &input.signed_in_runtimes {
        if !known.contains(id) {
            known.push(id.clone());
        }
    }
    known
}

fn path_ok(path: &str) -> bool {
    text_ok(path)
        && std::path::Path::new(path).is_absolute()
        && !path.split(['/', '\\']).any(|part| part == "..")
}

fn text_ok(text: &str) -> bool {
    text.encode_utf16().count() <= MAX_CHARS && !text.chars().any(char::is_control)
}

fn has_secret(value: &JsonValue) -> bool {
    match value {
        JsonValue::String(s) => is_secret(s),
        JsonValue::Array(items) => items.iter().any(has_secret),
        JsonValue::Object(map) => map.values().any(has_secret),
        _ => false,
    }
}

fn is_secret(text: &str) -> bool {
    scrub_secrets(text, &held_value_registry()) != text || credential_shape(text)
}

fn credential_shape(text: &str) -> bool {
    let c: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    let word = |i: usize| {
        c.get(i)
            .is_some_and(|x| x.is_ascii_alphanumeric() || "_-".contains(*x))
    };
    let at = |i: usize, s: &str| s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
    let blank = |i: usize| c.get(i).is_some_and(|x| x.is_whitespace());
    let skip_blank = |i: usize| (i..=c.len()).find(|k| !blank(*k)).unwrap_or(i);
    let solid = |i: usize| c.get(i).is_some_and(|x| !x.is_whitespace());
    let keys = [
        "password", "token", "secret", "apikey", "api_key", "api-key",
    ];
    (0..c.len()).any(|i| {
        let gh =
            at(i, "gh") && c.get(i + 2).is_some_and(|x| "pousr".contains(*x)) && at(i + 3, "_");
        (at(i, "sk-") || at(i, "sk_")) && word(i + 3)
            || gh && word(i + 4)
            || at(i, "github_pat_") && word(i + 11)
            || at(i, "bearer") && blank(i + 6) && solid(skip_blank(i + 6))
            || keys.iter().any(|name| {
                let k = skip_blank(i + name.len());
                at(i, name) && matches!(c.get(k), Some('=' | ':')) && solid(skip_blank(k + 1))
            })
    })
}

fn field_error(key: &str, allowed: Vec<String>) -> FieldError {
    let shown = if is_secret(key) { "[redacted]" } else { key };
    FieldError {
        field_id: shown.to_string(),
        code: error_code_text(ErrorCode::InvalidInput),
        allowed_values: allowed.into_iter().filter(|s| !is_secret(s)).collect(),
    }
}

fn invalid(
    mut result: SetupEngineResult,
    errors: Vec<FieldError>,
    text: &dyn Fn(&str) -> Option<String>,
) -> SetupEngineResult {
    result.status = SetupStatus::Invalid;
    result.field_errors = errors;
    result.explanation = text("invalid").unwrap_or_default();
    result
}

fn engine_choices(signed_in: &[String], offered: &[String]) -> SetupChoices {
    let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    SetupChoices {
        data_dir: Vec::new(),
        sandbox: Vec::new(),
        runtime: crate::opt_m6::eligible_runtimes(signed_in, offered),
        variant: list(&["plain", "browser", "desktop"]),
        review: list(&REVIEW_MODES),
        allow_api_key_models: list(&["on", "off"]),
        search_by_meaning: list(&["on", "off"]),
    }
}

/// How many vendors are really signed in: distinct known vendors, plus
/// every sign-in whose vendor cannot be told (it cannot be proven the same
/// vendor as another, so each counts). With two runtimes of one vendor
/// signed in the advice is t3-only; with two vendors it is standard.
fn distinct_signed_in_vendors(signed_in: &[String]) -> usize {
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    let mut known: Vec<Vendor> = Vec::new();
    let mut unknown = 0usize;
    for id in signed_in {
        let vendor = vendor_of_runtime_model(id, "");
        if vendor.is_unknown() {
            unknown += 1;
        } else if !known.iter().any(|seen| !Vendor::differs(seen, &vendor)) {
            known.push(vendor);
        }
    }
    known.len() + unknown
}

fn effective_defaults(input: &SetupEvaluationInput) -> SetupAnswers {
    let mut defaults = copy_answers(&input.defaults);
    defaults.allow_api_key_models = Some(OnOffChoice::Off);
    // A stored answer stays; nothing is switched on unasked.
    defaults.search_by_meaning = defaults.search_by_meaning.or(Some(OnOffChoice::Off));

    defaults.runtime = crate::opt_m6::prefilled_runtime(
        defaults.runtime.as_deref(),
        &input.signed_in_runtimes,
        &input.offered_runtimes,
    );
    defaults
}

fn default_secret_errors(d: &SetupAnswers, choices: &SetupChoices) -> Vec<FieldError> {
    let fields = [
        ("confirmedDataDir", &d.confirmed_data_dir),
        ("dataDir", &d.data_dir),
        ("runtime", &d.runtime),
        ("sandbox", &d.sandbox),
        ("skillsTarget", &d.skills_target),
    ];
    let mut errors: Vec<FieldError> = fields
        .iter()
        .filter(|(_, value)| value.as_deref().is_some_and(is_secret))
        .map(|(key, _)| field_error(key, allowed_for(key, choices)))
        .collect();
    if d.login_runtimes.iter().any(|id| is_secret(id)) {
        errors.push(field_error(LOGIN, Vec::new()));
    }
    errors
}

/// The owner can defer this question to the first media search.
pub fn ask_meaning_at_setup() -> bool {
    const ASK_AT_SETUP: bool = true;
    ASK_AT_SETUP
}

fn build_questions(
    d: &SetupAnswers,
    choices: &SetupChoices,
    text: &dyn Fn(&str) -> Option<String>,
    machine: Option<&crate::meaning_machine::MeaningMachine>,
) -> Vec<SetupQuestion> {
    // Setup asks exactly two questions. Everything else (review mode,
    // data folder, sandbox file, desktop or browser variant, the API
    // opt-in) keeps its default and is never asked; choosing Pi in the
    // first question IS the Yes to paid-by-use API keys.
    let class = machine.map(crate::meaning_machine::classify);
    let cannot_run = matches!(
        class,
        Some(crate::meaning_machine::MeaningClass::CannotRun(_))
    );
    let meaning_notice = match class {
        Some(crate::meaning_machine::MeaningClass::CannotRun(reason)) => text(reason.catalog_key()),
        Some(crate::meaning_machine::MeaningClass::Weak) => text("meaning.weak"),
        _ => None,
    };
    let meaning_default = match cannot_run {
        true => Some("off"),
        false => d.search_by_meaning.as_ref().map(on_off_text),
    };
    let empty: &[String] = &[];
    type SetupRow<'a> = (&'a str, Option<&'a str>, &'a [String], Option<String>);
    let mut rows: Vec<SetupRow<'_>> =
        vec![("runtime", d.runtime.as_deref(), &choices.runtime, None)];
    if ask_meaning_at_setup() {
        rows.push((
            "searchByMeaning",
            meaning_default,
            match cannot_run {
                // Cannot run it: not asked, one line says why.
                true => empty,
                false => &choices.search_by_meaning,
            },
            meaning_notice,
        ));
    }
    let total = rows.len() as u64;
    rows.into_iter()
        .zip(1u64..)
        .map(
            |((id, default, menu_choices, notice), position)| SetupQuestion {
                id: id.to_string(),
                label: text(&format!("label.{id}")).unwrap_or_default(),
                explanation: text(id).unwrap_or_default(),
                default: default.map(str::to_string),
                choices: menu_choices.to_vec(),
                input: QuestionInput::Menu,
                runtime: None,
                role: None,
                notice,
                position: Some(position),
                total: Some(total),
            },
        )
        .collect()
}

fn merge_answers(defaults: &SetupAnswers, map: &Answers) -> SetupAnswers {
    let text = |key: &str| map.get(key).and_then(string_of);
    let flag = |key: &str| match map.get(key) {
        Some(JsonValue::Bool(b)) => Some(*b),
        _ => None,
    };
    let mut out = copy_answers(defaults);
    out.data_dir = text("dataDir").or(out.data_dir);
    out.confirmed_data_dir = text("confirmedDataDir").or(out.confirmed_data_dir);
    let runtime = text("runtime").map(|id| runtime_answer(&id).to_owned());
    let runtime_answer_pi = runtime.as_deref() == Some(PI_RUNTIME);
    out.runtime = runtime.or(out.runtime);

    out.sandbox = match text("sandbox") {
        Some(explicit) => Some(explicit),
        None => match (out.data_dir.clone(), defaults.data_dir.clone()) {
            (Some(dir), Some(original)) if dir != original => Some(
                PathBuf::from(dir)
                    .join("sandbox.json")
                    .to_string_lossy()
                    .into_owned(),
            ),
            _ => out.sandbox,
        },
    };
    out.variant = text("variant").map_or(out.variant, |v| parse_variant(&v));
    out.review = text("review")
        // An answers file from before the three modes says `on`.
        .map(|v| if v == "on" { "standard".to_owned() } else { v })
        .filter(|v| REVIEW_MODES.contains(&v.as_str()))
        .or(out.review);
    out.allow_api_key_models =
        text("allowApiKeyModels").map_or(out.allow_api_key_models, |v| parse_on_off(&v));
    // Choosing Pi IS the Yes to paid-by-use API keys: an explicit
    // runtime answer naming Pi records consent, unless the person
    // explicitly said off (that contradiction is refused where the
    // actor is known). A prefilled or defaulted Pi is never consent:
    // only an answer is a choice.
    if runtime_answer_pi && text("allowApiKeyModels").is_none() {
        out.allow_api_key_models = Some(OnOffChoice::On);
    }
    out.search_by_meaning =
        text("searchByMeaning").map_or(out.search_by_meaning, |v| parse_on_off(&v));
    out.skills_target = text("skillsTarget").or(out.skills_target);
    out.confirm = flag("confirm").or(out.confirm);
    out.use_defaults = flag("useDefaults").or(out.use_defaults);
    out.environment_ready = flag("environmentReady").or(out.environment_ready);
    out.skills_confirmed = flag("skillsConfirmed").or(out.skills_confirmed);
    out.skills_overwrite = flag("skillsOverwrite").or(out.skills_overwrite);
    if let Some(JsonValue::Array(items)) = map.get(LOGIN) {
        out.login_runtimes = items.iter().filter_map(string_of).collect();
    }
    if let Some(JsonValue::Object(runtimes)) = map.get("runtimeOptions") {
        for (runtime_id, opts) in runtimes {
            if let JsonValue::Object(entries) = opts {
                let target = out.runtime_options.entry(runtime_id.clone()).or_default();
                for (name, val) in entries {
                    if let Some(choice) = string_of(val).and_then(|s| parse_on_off(&s)) {
                        target.insert(name.clone(), choice);
                    }
                }
            }
        }
    }
    out
}

fn selected_errors(
    selected: &SetupAnswers,
    map: &Answers,
    choices: &SetupChoices,
) -> Vec<FieldError> {
    let mut bad: Vec<&str> = Vec::new();
    for (key, value) in [
        ("dataDir", &selected.data_dir),
        ("sandbox", &selected.sandbox),
        ("confirmedDataDir", &selected.confirmed_data_dir),
        ("runtime", &selected.runtime),
        ("skillsTarget", &selected.skills_target),
    ] {
        let path = PATHS.contains(&key);
        let fail = if path {
            let raw = matches!(map.get(key), None | Some(JsonValue::String(_)));
            let ok = value
                .as_deref()
                .is_some_and(|v| path_ok(v) && !is_secret(v));
            !raw || !ok
        } else {
            let unknown =
                key == "runtime" && value.as_ref().is_some_and(|r| !choices.runtime.contains(r));
            let bad_text = value
                .as_deref()
                .is_some_and(|v| is_secret(v) || !text_ok(v));
            unknown || bad_text
        };
        if fail {
            bad.push(key);
        }
    }
    if selected.variant.is_none() {
        bad.push("variant");
    }
    bad.sort_unstable();
    bad.into_iter()
        .map(|key| field_error(key, allowed_for(key, choices)))
        .collect()
}

fn progress_status(s: &SetupAnswers, map: &Answers) -> (SetupStatus, &'static str) {
    if !map.contains_key("useDefaults") {
        return (SetupStatus::Questions, "intro");
    }
    if s.environment_ready != Some(true) || !map.contains_key(LOGIN) {
        return (SetupStatus::PreparationRequired, "preparation.required");
    }
    let real_target = matches!(s.skills_target.as_deref(), Some(target) if target != "skip");
    if real_target && s.skills_confirmed != Some(true) {
        return (SetupStatus::PreparationRequired, "skills.explanation");
    }

    let dir_differs = s.confirmed_data_dir.as_ref() != s.data_dir.as_ref();
    if s.confirm != Some(true) || dir_differs {
        return (SetupStatus::ConfirmationRequired, "cancelled");
    }
    match s.runtime {
        Some(_) => (SetupStatus::Ready, "done"),
        None => (SetupStatus::PreparationRequired, "no_runtime_probed"),
    }
}

fn parse_variant(text: &str) -> Option<SetupVariant> {
    match text {
        "plain" => Some(SetupVariant::Plain),
        "browser" => Some(SetupVariant::Browser),
        "desktop" => Some(SetupVariant::Desktop),
        _ => None,
    }
}

fn parse_on_off(text: &str) -> Option<OnOffChoice> {
    match text {
        "on" => Some(OnOffChoice::On),
        "off" => Some(OnOffChoice::Off),
        _ => None,
    }
}

fn variant_text(variant: &SetupVariant) -> &'static str {
    match variant {
        SetupVariant::Plain => "plain",
        SetupVariant::Browser => "browser",
        SetupVariant::Desktop => "desktop",
    }
}

fn on_off_text(choice: &OnOffChoice) -> &'static str {
    match choice {
        OnOffChoice::On => "on",
        OnOffChoice::Off => "off",
    }
}

fn blank_answers() -> SetupAnswers {
    SetupAnswers {
        data_dir: None,
        confirmed_data_dir: None,
        runtime: None,
        sandbox: None,
        variant: None,
        review: None,
        allow_api_key_models: None,
        search_by_meaning: None,
        confirm: None,
        use_defaults: None,
        environment_ready: None,
        skills_target: None,
        skills_confirmed: None,
        skills_overwrite: None,
        login_runtimes: Vec::new(),
        runtime_options: BTreeMap::new(),
    }
}

fn copy_answers(a: &SetupAnswers) -> SetupAnswers {
    let on_off = |c: &OnOffChoice| parse_on_off(on_off_text(c));
    let variant = |v: &SetupVariant| parse_variant(variant_text(v));
    let options = |o: &BTreeMap<String, OnOffChoice>| {
        o.iter()
            .filter_map(|(name, c)| Some((name.clone(), on_off(c)?)))
            .collect()
    };
    SetupAnswers {
        data_dir: a.data_dir.clone(),
        confirmed_data_dir: a.confirmed_data_dir.clone(),
        runtime: a.runtime.clone(),
        sandbox: a.sandbox.clone(),
        variant: a.variant.as_ref().and_then(variant),
        review: a.review.clone(),
        allow_api_key_models: a.allow_api_key_models.as_ref().and_then(on_off),
        search_by_meaning: a.search_by_meaning.as_ref().and_then(on_off),
        confirm: a.confirm,
        use_defaults: a.use_defaults,
        environment_ready: a.environment_ready,
        skills_target: a.skills_target.clone(),
        skills_confirmed: a.skills_confirmed,
        skills_overwrite: a.skills_overwrite,
        login_runtimes: a.login_runtimes.clone(),
        runtime_options: a
            .runtime_options
            .iter()
            .map(|(id, o)| (id.clone(), options(o)))
            .collect(),
    }
}

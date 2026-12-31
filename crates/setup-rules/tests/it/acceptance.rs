use std::path::PathBuf;
use wefton_feature_ports::setup::SetupScreen as Screen;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_setup_rules::engine::{
    OnOffChoice, QuestionInput, SetupAnswers, SetupChoices, SetupEngineResult,
    SetupEvaluationInput, SetupQuestion, SetupStatus, SetupVariant, canonical_screen,
    evaluate_setup, setup_defaults, validate_answers,
};
use wefton_setup_rules::i18n::SetupLanguage;

const SECRET: &str = "sk-secret-value";
const VARIANTS: [&str; 3] = ["plain", "browser", "desktop"];
const ON_OFF: [&str; 2] = ["on", "off"];
const COMPLETE: &str = "useDefaults=true;environmentReady=true;skillsTarget=skip;loginRuntimes=[];sandbox=@sandbox.json";
const CUSTOM: &str = "useDefaults=false;sandbox=@sandbox.json;variant=browser;environmentReady=true;\
                      skillsTarget=skip;loginRuntimes=[]";

fn abs() -> PathBuf {
    std::env::temp_dir().join("wefton-c3a")
}
fn at(rest: &str) -> String {
    abs().join(rest).to_string_lossy().into_owned()
}
fn s(v: &str) -> JsonValue {
    JsonValue::String(v.to_string())
}
fn strs(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| i.to_string()).collect()
}
fn obj(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}

fn ans(spec: &str) -> JsonValue {
    let value = |v: &str| match v {
        "true" | "false" => JsonValue::Bool(v == "true"),
        _ if v.starts_with('#') => match v[1..].parse::<i64>() {
            Ok(x) => JsonValue::Number(JsonNumber::Signed(x)),
            Err(e) => panic!("bad number {v}: {e}"),
        },
        _ if v.starts_with('[') => {
            let inner = v.trim_start_matches('[').trim_end_matches(']');
            JsonValue::Array(inner.split(',').filter(|i| !i.is_empty()).map(s).collect())
        }
        _ => s(&v.strip_prefix('@').map_or(v.to_string(), at)),
    };
    let pairs = spec
        .split(';')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (k.to_string(), value(v)),
            None => panic!("bad pair {p}"),
        });
    JsonValue::Object(pairs.collect())
}
fn choices() -> SetupChoices {
    let (v, o) = (strs(&VARIANTS), strs(&ON_OFF));
    let e = Vec::new;
    SetupChoices {
        data_dir: e(),
        sandbox: e(),
        runtime: e(),
        variant: v,
        review: o.clone(),
        allow_api_key_models: o,
        search_by_meaning: vec!["on".into(), "off".into()],
    }
}
fn errs(errors: &[wefton_setup_rules::engine::FieldError]) -> String {
    let mut out: Vec<String> = errors
        .iter()
        .map(|e| {
            assert!(!e.code.is_empty(), "empty code for {}", e.field_id);
            format!("{}:[{}]", e.field_id, e.allowed_values.join("|"))
        })
        .collect();
    out.sort();
    out.join(",")
}
fn check_with(answers: &JsonValue, c: &SetupChoices) -> String {
    errs(&validate_answers(answers, c))
}
fn check(spec: &str) -> String {
    check_with(&ans(spec), &choices())
}
fn input(answers: JsonValue, signed: &[&str], offered: &[&str]) -> SetupEvaluationInput {
    SetupEvaluationInput {
        answers,
        defaults: setup_defaults(&abs().join("data"), signed.first().copied()),
        signed_in_runtimes: strs(signed),
        offered_runtimes: strs(offered),
        meaning_machine: None,
    }
}
fn run(i: &SetupEvaluationInput, screen: Screen, lang: SetupLanguage) -> SetupEngineResult {
    match evaluate_setup(i, screen, lang) {
        Ok(r) => r,
        Err(e) => panic!("evaluate_setup failed: {}", e.message),
    }
}
fn eval_at(i: &SetupEvaluationInput, screen: Screen) -> SetupEngineResult {
    run(i, screen, SetupLanguage::En)
}
fn eval(spec: &str, signed: &[&str]) -> SetupEngineResult {
    eval_at(&input(ans(spec), signed, signed), Screen::Setting)
}
fn status(r: &SetupEngineResult) -> &'static str {
    match r.status {
        SetupStatus::Questions => "Questions",
        SetupStatus::Invalid => "Invalid",
        SetupStatus::Cancelled => "Cancelled",
        SetupStatus::Blocked => "Blocked",
        SetupStatus::PreparationRequired => "PreparationRequired",
        SetupStatus::ConfirmationRequired => "ConfirmationRequired",
        SetupStatus::Confirm => "Confirm",
        SetupStatus::Ready => "Ready",
    }
}
fn summary(r: &SetupEngineResult) -> String {
    let e = errs(&r.field_errors);
    let e = if e.is_empty() { "-".to_string() } else { e };
    format!("{} {e} w{}", status(r), r.writes.len())
}
fn screen_name(screen: &Option<Screen>) -> &'static str {
    match screen {
        None => "None",
        Some(Screen::Welcome) => "Welcome",
        Some(Screen::Agents) => "Agents",
        Some(Screen::Environment) => "Environment",
        Some(Screen::Skills) => "Skills",
        Some(Screen::Login) => "Login",
        Some(Screen::Defaults) => "Defaults",
        Some(Screen::Setting) => "Setting",
        Some(Screen::Review) => "Review",
    }
}
fn canon(screen: Screen) -> &'static str {
    screen_name(&Some(canonical_screen(screen)))
}
fn ids(r: &SetupEngineResult) -> Vec<String> {
    r.questions.iter().map(|q| q.id.clone()).collect()
}
fn question<'a>(r: &'a SetupEngineResult, id: &str) -> &'a SetupQuestion {
    match r.questions.iter().find(|q| q.id == id) {
        Some(q) => q,
        None => panic!("no question {id}"),
    }
}
fn menu(r: &SetupEngineResult, id: &str) -> String {
    let q = question(r, id);
    format!(
        "{} [{}]",
        q.default.as_deref().unwrap_or("-"),
        q.choices.join("|")
    )
}
fn opt(v: &Option<String>) -> String {
    format!("{v:?}")
}
fn answers_text(a: &SetupAnswers) -> Vec<String> {
    let on_off = |c: &Option<OnOffChoice>| match c {
        Some(OnOffChoice::On) => "on",
        Some(OnOffChoice::Off) => "off",
        None => "-",
    };
    let variant = match a.variant {
        Some(SetupVariant::Plain) => "plain",
        Some(SetupVariant::Browser) => "browser",
        Some(SetupVariant::Desktop) => "desktop",
        None => "-",
    };
    let mut out = vec![
        opt(&a.data_dir),
        opt(&a.confirmed_data_dir),
        opt(&a.runtime),
    ];
    out.extend([opt(&a.sandbox)]);
    out.extend(
        [
            variant,
            a.review.as_deref().unwrap_or("-"),
            on_off(&a.allow_api_key_models),
        ]
        .map(str::to_string),
    );
    out.push(opt(&a.skills_target));
    let flags = [a.confirm, a.use_defaults, a.environment_ready];
    let flags = flags
        .iter()
        .chain([&a.skills_confirmed, &a.skills_overwrite]);
    out.extend(flags.map(|x| format!("{x:?}")));
    out.extend(a.login_runtimes.iter().cloned());
    for (id, options) in &a.runtime_options {
        for (name, choice) in options {
            let v = match choice {
                OnOffChoice::On => "on",
                OnOffChoice::Off => "off",
            };
            out.push(format!("{id}:{name}={v}"));
        }
    }
    out.sort();
    out
}
fn all_text(r: &SetupEngineResult) -> Vec<String> {
    let mut out = vec![r.explanation.clone()];
    let notes = [&r.path_notice, &r.cleanup_notice, &r.resolved_data_dir];
    out.extend(notes.into_iter().flatten().cloned());
    for d in &r.install_details {
        out.extend([d.runtime.clone(), d.name.clone(), d.explanation.clone()]);
    }
    for q in &r.questions {
        out.extend([q.id.clone(), q.label.clone(), q.explanation.clone()]);
        out.extend(
            [&q.default, &q.notice, &q.runtime]
                .into_iter()
                .flatten()
                .cloned(),
        );
        out.extend(q.choices.iter().cloned());
    }
    for e in &r.field_errors {
        out.extend([e.field_id.clone(), e.code.clone()]);
        out.extend(e.allowed_values.iter().cloned());
    }
    out.extend(answers_text(&r.answers));
    out.extend(r.writes.iter().map(|w| w.to_string_lossy().into_owned()));
    out
}
fn hits(r: &SetupEngineResult, secret: &str) -> Vec<String> {
    all_text(r)
        .into_iter()
        .filter(|t| t.contains(secret))
        .collect()
}
fn data(rest: &str) -> PathBuf {
    abs().join("data").join(rest)
}

#[test]
fn f10_canonical_screen_maps_defaults_to_setting() {
    assert_eq!(canon(Screen::Defaults), "Setting");
}

#[test]
fn f10_canonical_screen_keeps_setting() {
    assert_eq!(canon(Screen::Setting), "Setting");
}

#[test]
fn d2_canonical_screen_keeps_other_screens() {
    assert_eq!(canon(Screen::Welcome), "Agents");
    assert_eq!(canon(Screen::Agents), "Agents");
    assert_eq!(canon(Screen::Environment), "Environment");
    assert_eq!(canon(Screen::Skills), "Skills");
    assert_eq!(canon(Screen::Login), "Login");
    assert_eq!(canon(Screen::Review), "Review");
}

#[test]
fn d2_evaluate_never_emits_defaults_screen() {
    let i = input(ans(&format!("{COMPLETE};confirm=true")), &[], &[]);
    let (defaults, setting) = (eval_at(&i, Screen::Defaults), eval_at(&i, Screen::Setting));
    assert!(!matches!(defaults.screen, Some(Screen::Defaults)));
    assert_eq!(status(&defaults), status(&setting));
    assert_eq!(screen_name(&defaults.screen), screen_name(&setting.screen));
}

#[test]
fn f1_setup_defaults_data_dir_sandbox_plain() {
    let d = setup_defaults(&abs().join("data"), None);
    assert_eq!(d.data_dir, Some(at("data")));
    let sandbox = data("sandbox.json").to_string_lossy().into_owned();
    assert_eq!(d.sandbox, Some(sandbox));
    assert!(matches!(d.variant, Some(SetupVariant::Plain)));
    assert_eq!(d.runtime, None);
}

#[test]
fn f1_setup_defaults_carry_offered_runtime() {
    let runtime = |offered| setup_defaults(&abs().join("data"), offered).runtime;
    assert_eq!(
        runtime(Some("github.copilot")).as_deref(),
        Some("github.copilot")
    );
    assert_eq!(runtime(None), None);
}

#[test]
fn b1_validate_answers_names_variant_and_choices() {
    assert_eq!(check("variant=space"), "variant:[plain|browser|desktop]");
}

#[test]
fn b1_validate_answers_valid_variant_no_errors() {
    assert_eq!(check("variant=browser"), "");
}

#[test]
fn f10_validate_answers_review_takes_on_off_and_rejects_cli_updates() {
    assert_eq!(check("review=on"), "");
    assert_eq!(check("cliUpdates=off"), "cliUpdates:[]");
}

#[test]
fn w66_validate_answers_review_maybe() {
    assert_eq!(check("review=maybe"), "review:[on|off]");
}

#[test]
fn f11_validate_answers_review_project_defaults() {
    assert_eq!(check("review=project-defaults"), "review:[on|off]");
}

#[test]
fn w70_validate_answers_cli_updates_rejected() {
    assert_eq!(check("cliUpdates=sometimes"), "cliUpdates:[]");
}

#[test]
fn f11_validate_answers_one_error_per_invalid_field() {
    let want = "review:[on|off],variant:[plain|browser|desktop]";
    assert_eq!(check("variant=space;review=maybe"), want);
}

#[test]
fn f2_validate_answers_runtime_outside_choices() {
    assert_eq!(check("runtime=unknown"), "runtime:[]");
}

#[test]
fn f2_validate_answers_key_env_outside_choices() {
    assert_eq!(check("keyEnv=UNLISTED_KEY"), "keyEnv:[]");
}

#[test]
fn f10_validate_answers_provider_fields_rejected() {
    let c = choices();
    let removed = ans("provider=fixture-provider;keyEnv=FIXTURE_KEY;keyTarget=fixture-target");
    assert_eq!(
        check_with(&removed, &c),
        "keyEnv:[],keyTarget:[],provider:[]"
    );
}

#[test]
fn f2_validate_answers_secret_value_not_echoed() {
    for field in ["keyEnv", "keyTarget"] {
        let e = validate_answers(&obj(&[(field, s(SECRET))]), &choices());
        assert_eq!(errs(&e), format!("{field}:[]"));
        let mut text = e
            .iter()
            .flat_map(|x| [&x.field_id, &x.code].into_iter().chain(&x.allowed_values));
        assert!(!text.any(|t| t.contains(SECRET)));
    }
}

#[test]
fn f2_validate_answers_unknown_field_rejected() {
    for field in ["apiKey", "password"] {
        let e = validate_answers(&obj(&[(field, s(SECRET))]), &choices());
        assert_eq!(errs(&e), format!("{field}:[]"));
        assert!(
            !e.iter()
                .any(|x| x.field_id.contains(SECRET) || x.code.contains(SECRET))
        );
    }
}

#[test]
fn f24_validate_answers_removed_model_effort_fields() {
    let keys = [
        "model",
        "effort",
        "model:cursor.cursor",
        "effort:cursor.cursor",
    ];
    for key in keys.into_iter().chain(["reviewEffort:cursor.cursor"]) {
        assert_eq!(check(&format!("{key}=m")), format!("{key}:[]"));
    }
}

fn path_errors(value: &str) -> [String; 2] {
    ["dataDir", "sandbox"].map(|field| check_with(&obj(&[(field, s(value))]), &choices()))
}
const PATH_ERRORS: [&str; 2] = ["dataDir:[]", "sandbox:[]"];

#[test]
fn w69_validate_answers_rejects_relative_path() {
    assert_eq!(path_errors("relative/path"), PATH_ERRORS);
}

#[test]
fn w69_validate_answers_rejects_parent_traversal() {
    assert_eq!(path_errors(&format!("{}/a/../b", at(""))), PATH_ERRORS);
}

#[test]
fn w69_validate_answers_rejects_tab_in_path() {
    assert_eq!(path_errors(&at("bad\tpath")), PATH_ERRORS);
}

#[test]
fn w69_validate_answers_rejects_del_in_path() {
    assert_eq!(path_errors(&at("bad\u{7f}path")), PATH_ERRORS);
}

#[test]
fn w69_validate_answers_rejects_c1_control_in_path() {
    assert_eq!(path_errors(&at("bad\u{85}path")), PATH_ERRORS);
}

#[test]
fn w69_validate_answers_accepts_path_with_space() {
    assert_eq!(
        check("dataDir=@custom folder;sandbox=@custom sandbox.json"),
        ""
    );
}

#[test]
fn s6_validate_answers_accepts_cjk_path() {
    assert_eq!(check("dataDir=@資料 夾/data"), "");
}

#[test]
fn s6_validate_answers_accepts_drive_letter_path() {
    let (data, sandbox) = match cfg!(windows) {
        true => (
            "D:\\wefton data\\資料".to_string(),
            "D:\\wefton data\\sandbox.json".to_string(),
        ),
        false => (at("wefton data/資料"), at("wefton data/sandbox.json")),
    };
    let answers = obj(&[("dataDir", s(&data)), ("sandbox", s(&sandbox))]);
    assert_eq!(check_with(&answers, &choices()), "");
}

const IDS: [&str; 2] = ["runtime", "searchByMeaning"];

#[test]
fn w70_questions_without_runtimes_in_order() {
    let r = eval_at(&input(ans(""), &[], &[]), Screen::Setting);
    assert_eq!(status(&r), "Questions");
    assert_eq!(ids(&r), strs(&IDS));
}

#[test]
fn setup_asks_exactly_two_questions() {
    for signed in [
        vec![],
        vec!["github.copilot"],
        vec!["github.copilot", "openai.codex"],
    ] {
        let r = eval("", &signed);
        assert_eq!(ids(&r), strs(&IDS), "signed={signed:?}");
        assert_eq!(r.questions.len(), 2, "signed={signed:?}");
    }
}

#[test]
fn f10_question_positions_one_to_two() {
    let r = eval("", &[]);
    let positions: Vec<_> = r.questions.iter().map(|q| (q.position, q.total)).collect();
    assert_eq!(
        positions,
        (1..=2).map(|i| (Some(i), Some(2))).collect::<Vec<_>>()
    );
}

#[test]
fn f10_no_path_questions_both_menu() {
    for spec in ["", "useDefaults=false", "useDefaults=true"] {
        let r = eval(spec, &[]);
        assert!(
            r.questions
                .iter()
                .all(|q| matches!(q.input, QuestionInput::Menu)),
            "{spec}"
        );
        assert_eq!(ids(&r), strs(&IDS), "{spec}");
    }
}

#[test]
fn f10_menu_questions_default_is_a_choice() {
    let r = eval("", &[]);
    for q in r
        .questions
        .iter()
        .filter(|q| matches!(q.input, QuestionInput::Menu))
    {
        match q.default.as_deref() {
            Some(d) => assert!(q.choices.contains(&d.to_string()), "{}", q.id),
            None => assert!(q.choices.is_empty(), "{}", q.id),
        }
    }
    assert_eq!(menu(&r, "runtime"), "- []");
    assert_eq!(menu(&r, "searchByMeaning"), "off [on|off]");
}

#[test]
fn w66_review_is_never_asked_but_an_answer_is_honored() {
    for signed in [
        vec![],
        vec!["github.copilot"],
        vec!["github.copilot", "openai.codex"],
        vec!["github.copilot", "openai.codex", "cursor.cursor"],
    ] {
        assert!(
            !ids(&eval("", &signed)).iter().any(|id| id == "review"),
            "signed={signed:?}"
        );
    }
    // Unanswered, review stays a default (None), never a question.
    assert_eq!(eval("", &[]).answers.review, None);
    // An explicit answer is still honored.
    let answered = eval("review=t3-only", &[]);
    assert_eq!(answered.answers.review.as_deref(), Some("t3-only"));
    let mut saved = input(ans(""), &["github.copilot"], &["github.copilot"]);
    saved.defaults.review = Some("off".to_string());
    assert_eq!(
        eval_at(&saved, Screen::Setting).answers.review.as_deref(),
        Some("off")
    );
}

#[test]
fn w70_cli_updates_question_removed() {
    assert!(!ids(&eval("", &[])).iter().any(|id| id == "cliUpdates"));
}

#[test]
fn f24_signed_in_runtimes_add_no_model_or_effort_questions() {
    let r = eval("", &["cursor.cursor", "github.copilot"]);
    assert_eq!(ids(&r), strs(&IDS));
    assert_eq!(menu(&r, "runtime"), "- [cursor.cursor|github.copilot]");
    let removed = |id: &String| {
        ["model", "effort", "reviewEffort"]
            .iter()
            .any(|p| id.starts_with(p))
    };
    assert!(!ids(&r).iter().any(removed));
}

#[test]
fn f1_no_answers_returns_questions() {
    assert_eq!(summary(&eval("", &[])), "Questions - w1");
}

#[test]
fn f1_context_only_without_runtime_requires_preparation() {
    let r = eval(&format!("{COMPLETE};confirm=true"), &[]);
    assert_eq!(status(&r), "PreparationRequired");
    assert_eq!(r.answers.runtime, None);
    assert_eq!(r.writes, vec![data("context.json")]);
}

#[test]
fn b8_selected_runtime_ready_writes_context_and_sandbox() {
    let r = eval(&format!("{COMPLETE};confirm=true"), &["github.copilot"]);
    assert_eq!(status(&r), "Ready");
    assert_eq!(r.answers.runtime.as_deref(), Some("github.copilot"));
    assert_eq!(
        r.writes,
        vec![data("context.json"), abs().join("sandbox.json")]
    );
}

#[test]
fn ready_setup_with_one_vendor_names_the_vendor_question() {
    let one = eval(&format!("{COMPLETE};confirm=true"), &["github.copilot"]);
    assert_eq!(status(&one), "Ready");
    for needle in [
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
        "human:<name>",
        "not independent",
    ] {
        assert!(one.explanation.contains(needle), "{}", one.explanation);
    }
    let two = eval(
        &format!("{COMPLETE};confirm=true;runtime=github.copilot"),
        &["github.copilot", "xai.grok"],
    );
    assert_eq!(status(&two), "Ready");
    assert!(
        !two.explanation.contains("review.diversity"),
        "{}",
        two.explanation
    );
    // No review question is asked; the setup asks exactly two questions.
    assert_eq!(ids(&eval(COMPLETE, &["github.copilot"])), strs(&IDS));
}

#[test]
fn f1_confirm_absent_returns_confirmation_required() {
    assert_eq!(status(&eval(CUSTOM, &[])), "ConfirmationRequired");
}

#[test]
fn f1_use_defaults_without_confirm_requires_confirmation() {
    assert_eq!(status(&eval(COMPLETE, &[])), "ConfirmationRequired");
}

#[test]
fn f1_confirm_false_returns_cancelled_with_no_writes() {
    assert_eq!(
        summary(&eval(&format!("{CUSTOM};confirm=false"), &[])),
        "Cancelled - w0"
    );
}

#[test]
fn f1_confirm_true_custom_answers_without_runtime_requires_preparation() {
    let r = eval(&format!("{CUSTOM};confirm=true"), &[]);
    assert_eq!(status(&r), "PreparationRequired");
    assert!(matches!(r.answers.variant, Some(SetupVariant::Browser)));
}

#[test]
fn f2_secret_answers_return_invalid_status() {
    for key in ["keyEnv", "keyTarget", "apiKey", "password"] {
        let spec = format!("useDefaults=false;confirm=true;sandbox=@sandbox.json;{key}={SECRET}");
        let r = eval(&spec, &[]);
        assert_eq!(summary(&r), format!("Invalid {key}:[] w0"));
        assert_eq!(hits(&r, SECRET), Vec::<String>::new());
    }
    let spec = format!("{COMPLETE};confirm=true;loginRuntimes=[{SECRET}]");
    let r = eval_at(&input(ans(&spec), &[], &[SECRET]), Screen::Setting);
    assert_eq!(summary(&r), "Invalid loginRuntimes:[] w0");
    assert_eq!(hits(&r, SECRET), Vec::<String>::new());
    let r = eval_at(&input(ans(COMPLETE), &[SECRET], &[]), Screen::Setting);
    assert_eq!(summary(&r), "Invalid runtime:[] w0");
    assert_eq!(hits(&r, SECRET), Vec::<String>::new());
}

#[test]
fn f1_confirmed_data_dir_mismatch_requires_confirmation() {
    let r = eval(
        &format!(
            "{COMPLETE};confirm=true;confirmedDataDir={}",
            at("mismatch")
        ),
        &[],
    );
    assert_eq!(status(&r), "ConfirmationRequired");
}

#[test]
fn edge_validate_answers_accepts_skill_flags() {
    assert_eq!(check("skillsConfirmed=true;skillsOverwrite=false"), "");
}

#[test]
fn f10_secret_in_sandbox_path_returns_invalid() {
    let secret = "xox\x62-12345678901234567890";
    let r = eval(&format!("sandbox=@{secret}"), &[]);
    assert_eq!((status(&r), r.writes.len()), ("Invalid", 0));
    assert_eq!(hits(&r, secret), Vec::<String>::new());
}

#[test]
fn w69_relative_data_dir_returns_invalid() {
    let r = eval("useDefaults=true;confirm=true;dataDir=relative/path", &[]);

    assert_eq!(summary(&r), "Invalid dataDir:[],sandbox:[] w0");
}

#[test]
fn b1_evaluate_invalid_variant_names_variant_and_choices() {
    let r = eval("useDefaults=true;confirm=true;variant=space", &[]);
    assert_eq!(summary(&r), "Invalid variant:[plain|browser|desktop] w0");
    let valid = eval("useDefaults=true;confirm=true;variant=browser", &[]);
    assert_eq!(errs(&valid.field_errors), "");
}

#[test]
fn b18_review_invalid_variant_names_field() {
    let r = eval_at(
        &input(ans(&format!("{COMPLETE};variant=space")), &[], &[]),
        Screen::Review,
    );
    assert_eq!(summary(&r), "Invalid variant:[plain|browser|desktop] w0");
}

#[test]
fn b18_review_twice_returns_identical_result() {
    let i = input(ans(COMPLETE), &[], &[]);
    let (one, two) = (eval_at(&i, Screen::Review), eval_at(&i, Screen::Review));
    assert_eq!(status(&one), "ConfirmationRequired");
    assert_eq!(status(&two), "ConfirmationRequired");
    let shape =
        |r: &SetupEngineResult| -> Vec<String> { IDS.iter().map(|id| menu(r, id)).collect() };
    assert_eq!(ids(&one), ids(&two));
    assert_eq!(shape(&one), shape(&two));
    assert_eq!(errs(&one.field_errors), errs(&two.field_errors));
    assert_eq!(answers_text(&one.answers), answers_text(&two.answers));
    assert_eq!(screen_name(&one.screen), screen_name(&two.screen));
    assert_eq!(one.writes, two.writes);
}

#[test]
fn w70_install_details_unknown_without_metadata() {
    let r = eval("", &["openai.codex", "github.copilot"]);
    let row = |d: &wefton_setup_rules::engine::SetupInstallDetails| {
        (d.runtime.clone(), d.integrity.is_none())
    };
    let rows: Vec<_> = r.install_details.iter().map(row).collect();
    assert_eq!(
        rows,
        vec![
            ("openai.codex".to_string(), true),
            ("github.copilot".to_string(), true)
        ]
    );
}

#[test]
fn f11_resolved_data_dir_without_redirect() {
    let r = eval("dataDir=@d", &[]);
    assert_eq!(r.resolved_data_dir, Some(at("d")));
    assert_eq!((r.path_notice, r.cleanup_notice), (None, None));
}

#[test]
fn f24_removed_model_effort_answers_return_invalid() {
    for key in ["model", "effort"] {
        let r = eval(&format!("useDefaults=true;confirm=true;{key}=unknown"), &[]);
        assert_eq!(summary(&r), format!("Invalid {key}:[] w0"));
    }
}

#[test]
fn f24_removed_per_runtime_answers_return_invalid() {
    for key in [
        "model:cursor.cursor",
        "effort:cursor.cursor",
        "reviewEffort:cursor.cursor",
    ] {
        let r = eval(&format!("useDefaults=true;confirm=true;{key}=m"), &[]);
        assert_eq!(status(&r), "Invalid");
    }
}

#[test]
fn f10_runtime_not_signed_in_returns_invalid() {
    let spec = "environmentReady=true;skillsTarget=skip;loginRuntimes=[];useDefaults=true";
    let r = eval(&format!("{spec};runtime=github.copilot"), &[]);
    assert_eq!(summary(&r), "Invalid runtime:[] w0");
}

#[test]
fn f2_actor_answer_returns_invalid() {
    let r = eval("useDefaults=true;confirm=true;actor=human:typed", &[]);
    assert_eq!(summary(&r), "Invalid actor:[] w0");
}

#[test]
fn o13_invalid_choice_beats_decline() {
    let r = eval(&format!("{CUSTOM};variant=space;confirm=false"), &[]);
    assert_eq!(summary(&r), "Invalid variant:[plain|browser|desktop] w0");
}

#[test]
fn o7_data_dir_wrong_type_before_decline_returns_invalid() {
    let r = eval(&format!("{CUSTOM};confirm=false;dataDir=false"), &[]);
    assert_eq!(summary(&r), "Invalid dataDir:[] w0");
}

#[test]
fn o8_skills_target_over_max_chars_returns_invalid() {
    let long = "x".repeat(4097);
    let spec = format!("{COMPLETE};skillsTarget={long};skillsConfirmed=true;confirm=true");
    let r = eval(&spec, &[]);
    assert_eq!(summary(&r), "Invalid skillsTarget:[] w0");
}

#[test]
fn o6_preparation_required_without_environment_ready() {
    let r = eval("useDefaults=true;confirm=true;sandbox=@sandbox.json", &[]);
    assert_eq!(status(&r), "PreparationRequired");
    assert_eq!(
        status(&eval(&format!("{COMPLETE};confirm=true"), &[])),
        "PreparationRequired"
    );
}

#[test]
fn community_runtime_ready_like_vendor() {
    // A signed-in community runtime completes machine setup like a
    // signed-in vendor runtime: prefilled, Ready.
    let r = eval(
        &format!("{COMPLETE};confirm=true;loginRuntimes=[unverified.rehearsal]"),
        &["unverified.rehearsal"],
    );
    assert_eq!(
        status(&r),
        "Ready",
        "errors={:?} answers={:?}",
        r.field_errors,
        r.answers.runtime
    );
    assert_eq!(r.answers.runtime.as_deref(), Some("unverified.rehearsal"));
}

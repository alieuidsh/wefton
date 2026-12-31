use std::path::PathBuf;
use wefton_feature_ports::setup::SetupScreen as Screen;
use wefton_foundation::core_error::JsonValue;
use wefton_setup_rules::engine::{
    QuestionInput, SetupEvaluationInput, SetupStatus, canonical_screen, evaluate_setup,
    setup_defaults,
};
use wefton_setup_rules::i18n::SetupLanguage;

fn data_dir() -> PathBuf {
    std::env::temp_dir().join("wefton-opt-m6a").join("data")
}
fn s(v: &str) -> JsonValue {
    JsonValue::String(v.to_string())
}
fn obj(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}
fn strs(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| i.to_string()).collect()
}

fn input(answers: JsonValue, signed: &[&str], offered: &[&str]) -> SetupEvaluationInput {
    SetupEvaluationInput {
        answers,
        defaults: setup_defaults(&data_dir(), None),
        signed_in_runtimes: strs(signed),
        offered_runtimes: strs(offered),
        meaning_machine: None,
    }
}
fn run(
    i: &SetupEvaluationInput,
    screen: Screen,
    lang: SetupLanguage,
) -> wefton_setup_rules::engine::SetupEngineResult {
    match evaluate_setup(i, screen, lang) {
        Ok(r) => r,
        Err(e) => panic!("evaluate_setup failed: {}", e.message),
    }
}
fn complete() -> JsonValue {
    obj(&[
        ("useDefaults", JsonValue::Bool(true)),
        ("environmentReady", JsonValue::Bool(true)),
        ("loginRuntimes", JsonValue::Array(vec![])),
        ("confirm", JsonValue::Bool(true)),
    ])
}
fn with(mut answers: JsonValue, key: &str, value: JsonValue) -> JsonValue {
    if let JsonValue::Object(map) = &mut answers {
        map.insert(key.to_string(), value);
    }
    answers
}
fn ids(r: &wefton_setup_rules::engine::SetupEngineResult) -> Vec<String> {
    r.questions.iter().map(|q| q.id.clone()).collect()
}

#[test]
fn opt_m6_sp2_two_questions() {
    let r = run(
        &input(obj(&[]), &[], &[]),
        Screen::Welcome,
        SetupLanguage::En,
    );
    assert_eq!(ids(&r), strs(&["runtime", "searchByMeaning"]));
    assert_eq!(r.questions.len(), 2);
    assert!(r.questions.iter().all(|q| q.total == Some(2)));
    let derived = data_dir()
        .join("sandbox.json")
        .to_string_lossy()
        .into_owned();
    assert_eq!(r.answers.sandbox.as_deref(), Some(derived.as_str()));
    // useDefaults=false no longer adds a sandbox question: the file
    // keeps its default and is never asked.
    let advanced = run(
        &input(obj(&[("useDefaults", JsonValue::Bool(false))]), &[], &[]),
        Screen::Welcome,
        SetupLanguage::En,
    );
    assert_eq!(ids(&advanced), strs(&["runtime", "searchByMeaning"]));
    let bad = run(
        &input(
            obj(&[
                ("useDefaults", JsonValue::Bool(false)),
                ("sandbox", s("relative/path")),
            ]),
            &[],
            &[],
        ),
        Screen::Welcome,
        SetupLanguage::En,
    );
    assert_eq!(bad.status, SetupStatus::Invalid);
    assert!(bad.field_errors.iter().any(|e| e.field_id == "sandbox"));
}

#[test]
fn opt_m6_sp2_changed_dir_derives_sandbox() {
    let new_dir = std::env::temp_dir()
        .join("review-new-dir")
        .to_string_lossy()
        .into_owned();
    let answers = with(
        with(complete(), "dataDir", s(&new_dir)),
        "confirmedDataDir",
        s(&new_dir),
    );
    let r = run(
        &input(answers, &["github.copilot"], &["github.copilot"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(r.status, SetupStatus::Ready);
    let derived = PathBuf::from(&new_dir)
        .join("sandbox.json")
        .to_string_lossy()
        .into_owned();
    assert_eq!(r.answers.sandbox.as_deref(), Some(derived.as_str()));
    assert!(r.writes.iter().any(|w| w == &PathBuf::from(&derived)));
}

#[test]
fn opt_m6_sp2_explicit_sandbox_kept() {
    let new_dir = std::env::temp_dir()
        .join("review-new-dir-keep")
        .to_string_lossy()
        .into_owned();
    let custom = std::env::temp_dir()
        .join("custom-sandbox.json")
        .to_string_lossy()
        .into_owned();
    let answers = with(
        with(
            with(complete(), "dataDir", s(&new_dir)),
            "confirmedDataDir",
            s(&new_dir),
        ),
        "sandbox",
        s(&custom),
    );
    let r = run(
        &input(answers, &["github.copilot"], &["github.copilot"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(r.status, SetupStatus::Ready);
    assert_eq!(r.answers.sandbox.as_deref(), Some(custom.as_str()));
    assert!(r.writes.iter().any(|w| w == &PathBuf::from(&custom)));
}

#[test]
fn opt_m6_sp3_single_runtime_prefilled() {
    let one = run(
        &input(complete(), &["github.copilot"], &["github.copilot"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(one.status, SetupStatus::Ready);
    assert_eq!(one.answers.runtime.as_deref(), Some("github.copilot"));
    let only = one
        .questions
        .iter()
        .find(|q| q.id == "runtime")
        .expect("the runtime question is always asked");
    assert_eq!(only.default.as_deref(), Some("github.copilot"));
    assert_eq!(only.choices, strs(&["github.copilot"]));
    let declined = run(
        &input(
            with(complete(), "confirm", JsonValue::Bool(false)),
            &["github.copilot"],
            &["github.copilot"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(declined.status, SetupStatus::Cancelled);
    assert_eq!(declined.answers.runtime.as_deref(), Some("github.copilot"));

    let zero_offered = run(
        &input(complete(), &["github.copilot"], &[]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(zero_offered.status, SetupStatus::PreparationRequired);
    assert_eq!(zero_offered.answers.runtime, None);
    let unoffered = zero_offered
        .questions
        .iter()
        .find(|q| q.id == "runtime")
        .expect("the runtime question is always asked");
    assert_eq!(unoffered.default, None);
    assert!(unoffered.choices.is_empty());

    let two = run(
        &input(
            complete(),
            &["github.copilot", "openai.codex"],
            &["github.copilot", "openai.codex"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(two.status, SetupStatus::PreparationRequired);
    assert_eq!(two.answers.runtime, None);
    assert_eq!(ids(&two), strs(&["runtime", "searchByMeaning"]));
    let runtime = two
        .questions
        .iter()
        .find(|q| q.id == "runtime")
        .expect("runtime question when two are eligible");
    assert_eq!(runtime.choices, strs(&["github.copilot", "openai.codex"]));
    assert_eq!(runtime.default, None);
    assert!(matches!(runtime.input, QuestionInput::Menu));
    assert_eq!((runtime.position, runtime.total), (Some(1), Some(2)));
    let chosen = run(
        &input(
            with(complete(), "runtime", s("openai.codex")),
            &["github.copilot", "openai.codex"],
            &["github.copilot", "openai.codex"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(chosen.status, SetupStatus::Ready);
    assert_eq!(chosen.answers.runtime.as_deref(), Some("openai.codex"));
    let bad = run(
        &input(
            with(complete(), "runtime", s("cursor.cursor")),
            &["github.copilot", "openai.codex"],
            &["github.copilot", "openai.codex"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(bad.status, SetupStatus::Invalid);
    assert!(bad.field_errors.iter().any(|e| e.field_id == "runtime"));

    let zero = run(
        &input(complete(), &[], &[]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(zero.status, SetupStatus::PreparationRequired);
    assert_eq!(zero.answers.runtime, None);
    let none_yet = zero
        .questions
        .iter()
        .find(|q| q.id == "runtime")
        .expect("the runtime question is always asked");
    assert_eq!(none_yet.default, None);
    assert!(none_yet.choices.is_empty());
    let disjoint = run(
        &input(complete(), &["github.copilot"], &["openai.codex"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(disjoint.status, SetupStatus::PreparationRequired);
    assert_eq!(disjoint.answers.runtime, None);
}

#[test]
fn opt_m6_sp4_skills_default_skip() {
    let r = run(
        &input(complete(), &["github.copilot"], &["github.copilot"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(r.status, SetupStatus::Ready);
    assert_eq!(r.answers.skills_target.as_deref(), Some("skip"));
    let target = data_dir()
        .join("skills-target")
        .to_string_lossy()
        .into_owned();
    let unconfirmed = run(
        &input(
            with(complete(), "skillsTarget", s(&target)),
            &["github.copilot"],
            &["github.copilot"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(unconfirmed.status, SetupStatus::PreparationRequired);
    let confirmed = run(
        &input(
            with(
                with(complete(), "skillsTarget", s(&target)),
                "skillsConfirmed",
                JsonValue::Bool(true),
            ),
            &["github.copilot"],
            &["github.copilot"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(confirmed.status, SetupStatus::Ready);
}

#[test]
fn opt_m6_sp10_default_dir_one_confirm() {
    let r = run(
        &input(complete(), &["github.copilot"], &["github.copilot"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(r.status, SetupStatus::Ready);
    assert_eq!(r.answers.confirmed_data_dir, r.answers.data_dir);
    assert_eq!(
        r.answers.confirmed_data_dir.as_deref(),
        Some(data_dir().to_string_lossy().as_ref())
    );
    let other = std::env::temp_dir()
        .join("wefton-opt-m6a")
        .join("other")
        .to_string_lossy()
        .into_owned();
    let changed = run(
        &input(
            with(complete(), "dataDir", s(&other)),
            &["github.copilot"],
            &["github.copilot"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(changed.status, SetupStatus::ConfirmationRequired);
    let exact = run(
        &input(
            with(
                with(complete(), "dataDir", s(&other)),
                "confirmedDataDir",
                s(&other),
            ),
            &["github.copilot"],
            &["github.copilot"],
        ),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(exact.status, SetupStatus::Ready);
}

#[test]
fn opt_m6_sp14_welcome_resumes_to_first_content_screen() {
    assert_eq!(canonical_screen(Screen::Welcome), Screen::Agents);
    assert_eq!(canonical_screen(Screen::Defaults), Screen::Setting);
    let r = run(
        &input(obj(&[]), &[], &[]),
        Screen::Welcome,
        SetupLanguage::En,
    );
    assert_eq!(r.screen, Some(Screen::Agents));
}

#[test]
fn opt_m6_labels_bilingual() {
    for lang in [SetupLanguage::En, SetupLanguage::ZhTw] {
        let merged = run(&input(obj(&[]), &[], &[]), Screen::Welcome, lang.clone());
        assert_eq!(merged.screen, Some(Screen::Agents));
        assert!(!merged.explanation.is_empty());
        let choice = run(
            &input(
                obj(&[("useDefaults", JsonValue::Bool(false))]),
                &["github.copilot", "openai.codex"],
                &["github.copilot", "openai.codex"],
            ),
            Screen::Welcome,
            lang.clone(),
        );
        assert_eq!(ids(&choice), strs(&["runtime", "searchByMeaning"]));
        let runtime = choice
            .questions
            .iter()
            .find(|q| q.id == "runtime")
            .expect("runtime question when two are eligible");
        assert!(!runtime.label.is_empty(), "{lang:?} runtime label");
        assert!(!runtime.explanation.is_empty(), "{lang:?} runtime text");
        let meaning = choice
            .questions
            .iter()
            .find(|q| q.id == "searchByMeaning")
            .expect("meaning question");
        assert!(!meaning.label.is_empty(), "{lang:?} meaning label");
        assert!(!meaning.explanation.is_empty(), "{lang:?} meaning text");
        match lang {
            SetupLanguage::En => {
                assert!(merged.explanation.starts_with("Welcome to Wefton setup."));
                assert_eq!(runtime.label, "Which CLIs do you use?");
                assert!(
                    runtime
                        .explanation
                        .starts_with("Only the CLIs you choose here"),
                    "{}",
                    runtime.explanation
                );
                assert!(
                    runtime.explanation.contains("paid by use"),
                    "{}",
                    runtime.explanation
                );
                assert!(meaning.label.contains("900 MB"), "{}", meaning.label);
                assert!(
                    meaning.explanation.contains("up to about 900 MB"),
                    "{}",
                    meaning.explanation
                );
            }
            SetupLanguage::ZhTw => {
                assert!(merged.explanation.starts_with("歡迎使用 Wefton 設定。"));
                assert_eq!(runtime.label, "你要用哪些 CLI？");
                assert!(
                    runtime.explanation.contains("按用量計費"),
                    "{}",
                    runtime.explanation
                );
                assert!(meaning.label.contains("900 MB"), "{}", meaning.label);
                assert!(
                    meaning.explanation.contains("900 MB"),
                    "{}",
                    meaning.explanation
                );
            }
        }
    }
}

#[test]
fn opt_m6_pi_offered_is_choosable_but_never_prefilled() {
    // An offered Pi stands in the CLI list even with no sign-in ...
    let asked = run(
        &input(obj(&[]), &[], &["pi.pi"]),
        Screen::Welcome,
        SetupLanguage::En,
    );
    let runtime = asked
        .questions
        .iter()
        .find(|q| q.id == "runtime")
        .expect("runtime question");
    assert_eq!(runtime.choices, strs(&["pi.pi"]));
    // ... but no default chooses it: consent is an explicit answer.
    assert_eq!(runtime.default, None);
    assert_eq!(asked.answers.runtime, None);
    let filled = run(
        &input(complete(), &[], &["pi.pi"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(filled.status, SetupStatus::PreparationRequired);
    assert_eq!(filled.answers.runtime, None);
    // A signed-in Pi (a route exists, so consent was given before)
    // still prefills like any other runtime.
    let returning = run(
        &input(complete(), &["pi.pi"], &["pi.pi"]),
        Screen::Review,
        SetupLanguage::En,
    );
    assert_eq!(returning.status, SetupStatus::Ready);
    assert_eq!(returning.answers.runtime.as_deref(), Some("pi.pi"));
}

use wefton_feature_ports::setup::SetupScreen;
use wefton_foundation::core_error::JsonValue;
use wefton_setup_rules::engine::{
    SetupEvaluationInput, SetupStatus, evaluate_setup, setup_defaults,
};
use wefton_setup_rules::i18n::SetupLanguage;
use wefton_setup_rules::meaning_machine::{
    CANNOT_BELOW_DISK_MB, CANNOT_BELOW_MEMORY_MB, MeaningClass, MeaningMachine,
    WEAK_AT_OR_BELOW_CORES, WEAK_AT_OR_BELOW_MEMORY_MB, classify,
};

fn machine() -> MeaningMachine {
    MeaningMachine {
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        cpu_features: vec!["avx2".to_string(), "avx".to_string()],
        total_memory_mb: 8192,
        free_disk_mb: 100_000,
        cores: 8,
    }
}

#[test]
fn classify_fine_weak_and_cannot() {
    assert_eq!(classify(&machine()), MeaningClass::Fine);
    // At or below the measured box: weak.
    for weak in [
        MeaningMachine {
            total_memory_mb: WEAK_AT_OR_BELOW_MEMORY_MB,
            ..machine()
        },
        MeaningMachine {
            cores: WEAK_AT_OR_BELOW_CORES,
            ..machine()
        },
        MeaningMachine {
            cpu_features: vec!["avx".to_string()],
            ..machine()
        },
    ] {
        assert_eq!(classify(&weak), MeaningClass::Weak);
    }
    // Just above the box: fine.
    assert_eq!(
        classify(&MeaningMachine {
            total_memory_mb: WEAK_AT_OR_BELOW_MEMORY_MB + 1,
            cores: WEAK_AT_OR_BELOW_CORES + 1,
            ..machine()
        }),
        MeaningClass::Fine
    );
    // Certainly cannot run: not asked.
    for (cannot, _) in [
        (
            MeaningMachine {
                os: "windows".to_string(),
                ..machine()
            },
            "system",
        ),
        (
            MeaningMachine {
                arch: "aarch64".to_string(),
                ..machine()
            },
            "system",
        ),
        (
            MeaningMachine {
                total_memory_mb: CANNOT_BELOW_MEMORY_MB - 1,
                ..machine()
            },
            "memory",
        ),
        (
            MeaningMachine {
                free_disk_mb: CANNOT_BELOW_DISK_MB - 1,
                ..machine()
            },
            "disk",
        ),
    ] {
        assert!(matches!(classify(&cannot), MeaningClass::CannotRun(_)));
    }
    // Exactly at the cannot floor: asked (the gate is conservative).
    assert_eq!(
        classify(&MeaningMachine {
            total_memory_mb: CANNOT_BELOW_MEMORY_MB,
            free_disk_mb: CANNOT_BELOW_DISK_MB,
            ..machine()
        }),
        MeaningClass::Weak
    );
}

fn input_with(machine: Option<MeaningMachine>, answers: JsonValue) -> SetupEvaluationInput {
    SetupEvaluationInput {
        answers,
        defaults: setup_defaults(&std::env::temp_dir().join("c3-meaning"), None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: machine,
    }
}

fn meaning_question(
    result: &wefton_setup_rules::engine::SetupEngineResult,
) -> &wefton_setup_rules::engine::SetupQuestion {
    result
        .questions
        .iter()
        .find(|q| q.id == "searchByMeaning")
        .unwrap()
}

#[test]
fn cannot_run_machine_is_not_asked_with_one_line_why() {
    for (machine, lang, want) in [
        (
            MeaningMachine {
                os: "windows".to_string(),
                ..machine()
            },
            SetupLanguage::En,
            "published for Linux on 64-bit Intel/AMD processors only",
        ),
        (
            MeaningMachine {
                total_memory_mb: 512,
                ..machine()
            },
            SetupLanguage::En,
            "at least 1 GB of memory",
        ),
        (
            MeaningMachine {
                free_disk_mb: 100,
                ..machine()
            },
            SetupLanguage::En,
            "at least 1 GB of free disk",
        ),
        (
            MeaningMachine {
                os: "windows".to_string(),
                ..machine()
            },
            SetupLanguage::ZhTw,
            "只有 Linux 64 位元",
        ),
    ] {
        let input = input_with(Some(machine), JsonValue::Object(Default::default()));
        let result = evaluate_setup(&input, SetupScreen::Setting, lang).unwrap();
        let question = meaning_question(&result);
        assert!(question.choices.is_empty());
        assert_eq!(question.default.as_deref(), Some("off"));
        let notice = question.notice.as_deref().unwrap_or_default();
        assert!(notice.contains(want), "{notice}");
        assert!(!notice.contains('\n'), "{notice}");
    }
}

#[test]
fn cannot_run_machine_refuses_an_explicit_yes() {
    let answers = JsonValue::Object(
        [(
            "searchByMeaning".to_string(),
            JsonValue::String("on".to_string()),
        )]
        .into(),
    );
    let input = input_with(
        Some(MeaningMachine {
            os: "windows".to_string(),
            ..machine()
        }),
        answers,
    );
    let result = evaluate_setup(&input, SetupScreen::Setting, SetupLanguage::En).unwrap();
    assert_eq!(result.status, SetupStatus::Invalid);
    assert_eq!(result.field_errors.len(), 1);
    assert_eq!(result.field_errors[0].field_id, "searchByMeaning");
    assert_eq!(result.field_errors[0].allowed_values, ["off"]);
}

#[test]
fn cannot_run_machine_quietly_coerces_a_stored_yes() {
    let mut input = input_with(
        Some(MeaningMachine {
            os: "windows".to_string(),
            ..machine()
        }),
        JsonValue::Object(Default::default()),
    );
    input.defaults.search_by_meaning = Some(wefton_setup_rules::engine::OnOffChoice::On);
    let result = evaluate_setup(&input, SetupScreen::Setting, SetupLanguage::En).unwrap();
    assert_ne!(result.status, SetupStatus::Invalid);
    assert_eq!(
        result.answers.search_by_meaning,
        Some(wefton_setup_rules::engine::OnOffChoice::Off)
    );
}

#[test]
fn weak_machine_is_asked_with_the_slow_warning() {
    for (machine, lang, want) in [
        (
            MeaningMachine {
                total_memory_mb: 4096,
                ..machine()
            },
            SetupLanguage::En,
            "may become slow",
        ),
        (
            MeaningMachine {
                cores: 2,
                ..machine()
            },
            SetupLanguage::ZhTw,
            "可能會變慢",
        ),
    ] {
        let input = input_with(Some(machine), JsonValue::Object(Default::default()));
        let result = evaluate_setup(&input, SetupScreen::Setting, lang).unwrap();
        let question = meaning_question(&result);
        assert_eq!(question.choices, ["on", "off"]);
        assert_eq!(question.default.as_deref(), Some("off"));
        let notice = question.notice.as_deref().unwrap_or_default();
        assert!(notice.contains(want), "{notice}");
    }
}

#[test]
fn fine_machine_is_asked_plainly() {
    let input = input_with(Some(machine()), JsonValue::Object(Default::default()));
    let result = evaluate_setup(&input, SetupScreen::Setting, SetupLanguage::En).unwrap();
    let question = meaning_question(&result);
    assert_eq!(question.choices, ["on", "off"]);
    assert!(question.notice.is_none());
}

#[test]
fn break_unknown_machine_is_asked_plainly_not_refused() {
    // Meaning_detect.rs says unreadable becomes 0
    // (unknown) and "the classifier asks plainly rather than guessing".
    // classify() must not call unknown CannotRun: only what certainly
    // cannot run is not asked.
    let unknown = MeaningMachine {
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        cpu_features: vec![],
        total_memory_mb: 0,
        free_disk_mb: 0,
        cores: 0,
    };
    assert!(
        !matches!(classify(&unknown), MeaningClass::CannotRun(_)),
        "unknown (0,0,0) must be asked, got {:?}",
        classify(&unknown)
    );
    assert_eq!(classify(&unknown), MeaningClass::Fine);
    assert!(matches!(
        classify(&MeaningMachine {
            free_disk_mb: 1,
            ..unknown.clone()
        }),
        MeaningClass::CannotRun(_)
    ));
    let input = input_with(Some(unknown), JsonValue::Object(Default::default()));
    let result = evaluate_setup(&input, SetupScreen::Setting, SetupLanguage::En).unwrap();
    let question = meaning_question(&result);
    assert_eq!(
        question.choices,
        ["on", "off"],
        "unknown machine must be asked, got {:?} notice={:?}",
        question.choices,
        question.notice
    );
}

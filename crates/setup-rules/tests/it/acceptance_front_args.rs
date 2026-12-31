use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_setup_rules::engine::SetupVariant;
use wefton_setup_rules::front_args::{
    SetupFront, SetupFrontArgs, SetupOperation, is_removed_flag, setup_arguments_accepted,
    validate_front_args, validate_operation_args,
};

fn args(front: SetupFront) -> SetupFrontArgs {
    SetupFrontArgs {
        front,
        operation: None,
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: None,
        overwrite: false,
        confirmed: false,
    }
}

fn op(operation: SetupOperation) -> SetupFrontArgs {
    let mut a = args(SetupFront::Operation);
    a.operation = Some(operation);
    a
}

fn s(text: &str) -> String {
    text.to_string()
}

fn abs(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(name)
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| s(w)).collect()
}

fn refused(result: Result<(), WeftonError>) -> bool {
    matches!(result, Err(e) if matches!(e.code, ErrorCode::InvalidInput))
}

fn all_operations() -> Vec<SetupOperation> {
    vec![
        SetupOperation::Actions,
        SetupOperation::Describe,
        SetupOperation::Action,
        SetupOperation::AgentsSelect,
        SetupOperation::ImagePrewarm,
        SetupOperation::ImagePrewarmProgress,
        SetupOperation::Skills,
        SetupOperation::SkillsCopy,
        SetupOperation::LoginOptions,
        SetupOperation::LoginTerminal,
        SetupOperation::LoginPrepare,
        SetupOperation::LoginStart,
        SetupOperation::LoginStatus,
        SetupOperation::LoginAnswer,
        SetupOperation::LoginCancel,
        SetupOperation::LoginsRecheck,
        SetupOperation::Discover,
        SetupOperation::PrepareSettings,
        SetupOperation::PrepareProgress,
        SetupOperation::ActionProgress,
        SetupOperation::ResumeClaim,
        SetupOperation::Restart,
        SetupOperation::ApiOptions,
        SetupOperation::ApiTest,
    ]
}

#[test]
fn f1_arguments_accepted_without_positionals() {
    assert!(setup_arguments_accepted(&args(SetupFront::Text), &[]));
}

#[test]
fn f1_arguments_rejected_with_stray_positional() {
    assert!(!setup_arguments_accepted(
        &args(SetupFront::Text),
        &words(&["foo"])
    ));
    let mut json = args(SetupFront::Text);
    json.json = true;
    assert!(!setup_arguments_accepted(&json, &words(&["extra"])));
}

#[test]
fn f2_arguments_rejected_defaults_with_answers_file() {
    let mut a = args(SetupFront::Machine);
    a.defaults = true;
    a.answers_file = Some(std::path::PathBuf::from("f.json"));
    assert!(!setup_arguments_accepted(&a, &[]));
}

#[test]
fn f2_arguments_accepted_defaults_alone() {
    let mut a = args(SetupFront::Machine);
    a.defaults = true;
    assert!(setup_arguments_accepted(&a, &[]));
}

#[test]
fn f2_arguments_accepted_answers_file_alone() {
    let mut a = args(SetupFront::Machine);
    a.answers_file = Some(std::path::PathBuf::from("f.json"));
    assert!(setup_arguments_accepted(&a, &[]));
}

#[test]
fn f1_validate_front_args_accepts_engine_override_flags() {
    let mut a = args(SetupFront::Text);
    a.runtime = Some(s("openai.codex"));
    a.variant = Some(SetupVariant::Browser);
    a.review = Some(s("off"));
    a.sandbox = Some(abs("sandbox.json"));
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
}

#[test]
fn f1_validate_front_args_accepts_lang_on_text_and_ui() {
    for front in [SetupFront::Text, SetupFront::Ui] {
        let mut a = args(front);
        a.lang = Some(s("zh-TW"));
        assert!(matches!(validate_front_args(&a, &[]), Ok(())));
    }
}

#[test]
fn f2_validate_front_args_rejects_stray_positional() {
    assert!(refused(validate_front_args(
        &args(SetupFront::Text),
        &words(&["foo"])
    )));
}

#[test]
fn f2_validate_front_args_rejects_defaults_with_answers() {
    let mut a = args(SetupFront::Machine);
    a.defaults = true;
    a.answers_file = Some(std::path::PathBuf::from("f.json"));
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn f3_validate_front_args_operation_rejects_answers_file() {
    let mut a = op(SetupOperation::Actions);
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
    a.answers_file = Some(std::path::PathBuf::from("y"));
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn f3_validate_front_args_operation_rejects_defaults() {
    let mut a = op(SetupOperation::Actions);
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
    a.defaults = true;
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn f1_validate_front_args_rejects_name_without_operation() {
    let mut a = args(SetupFront::Text);
    a.name = Some(s("x"));
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn f1_validate_front_args_rejects_confirmed_without_operation() {
    let mut a = args(SetupFront::Text);
    a.confirmed = true;
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn f4_validate_front_args_rejects_ui_with_confirmed() {
    let mut a = args(SetupFront::Ui);
    a.lang = Some(s("zh-TW"));
    a.confirmed = true;
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn f24_is_removed_flag_true_for_model_and_effort() {
    assert!(is_removed_flag("--model"));
    assert!(is_removed_flag("--effort"));
}

#[test]
fn f24_is_removed_flag_false_for_retained_flags() {
    for flag in [
        "--runtime",
        "--variant",
        "--review",
        "--cli-updates",
        "--provider",
        "--key-env",
        "--key-target",
        "--sandbox",
        "--no-such-flag",
    ] {
        assert!(!is_removed_flag(flag), "{flag}");
    }
}

#[test]
fn f24_validate_front_args_refuses_removed_flag() {
    assert!(matches!(
        validate_front_args(&args(SetupFront::Text), &[]),
        Ok(())
    ));
    for flag in ["--model", "--effort"] {
        assert!(refused(validate_front_args(
            &args(SetupFront::Text),
            &words(&[flag])
        )));
    }
}

#[test]
fn f3_validate_operation_args_accepts_all_named_operations() {
    let operations = all_operations();
    assert_eq!(operations.len(), 24);
    for operation in operations {
        let mut a = op(operation);
        a.name = Some(s("git"));
        a.runtime = Some(s("github.copilot"));
        a.id = Some(s("abc-123"));
        a.target = Some(abs("skills").to_string_lossy().into_owned());
        a.confirmed = true;
        assert!(matches!(validate_operation_args(&a), Ok(())));
    }
}

#[test]
fn f3_restart_requires_confirmed() {
    let mut a = op(SetupOperation::Restart);
    assert!(refused(validate_operation_args(&a)));
    a.confirmed = true;
    assert!(matches!(validate_operation_args(&a), Ok(())));
}

#[test]
fn f3_agents_select_and_prewarm_require_confirmed() {
    for operation in [SetupOperation::AgentsSelect, SetupOperation::ImagePrewarm] {
        let mut a = op(operation);
        a.runtime = Some(s("github.copilot"));
        a.confirmed = true;
        assert!(matches!(validate_operation_args(&a), Ok(())));
        a.confirmed = false;
        assert!(refused(validate_operation_args(&a)));
    }
}

#[test]
fn f3_skills_copy_requires_confirmed() {
    let mut a = op(SetupOperation::SkillsCopy);
    a.target = Some(abs("skills").to_string_lossy().into_owned());
    a.confirmed = true;
    assert!(matches!(validate_operation_args(&a), Ok(())));
    a.confirmed = false;
    assert!(refused(validate_operation_args(&a)));
    a.confirmed = true;
    a.overwrite = true;
    assert!(matches!(validate_operation_args(&a), Ok(())));
}

#[test]
fn f3_api_test_requires_confirmed() {
    let mut a = op(SetupOperation::ApiTest);
    assert!(refused(validate_operation_args(&a)));
    a.confirmed = true;
    assert!(matches!(validate_operation_args(&a), Ok(())));
}

#[test]
fn f3_describe_name_is_validated() {
    let long = "a".repeat(129);
    for name in ["git", "a.b:c-d_e"] {
        let mut a = op(SetupOperation::Describe);
        a.name = Some(s(name));
        assert!(matches!(validate_operation_args(&a), Ok(())), "{name}");
    }
    for name in ["", "bad name", long.as_str()] {
        let mut a = op(SetupOperation::Describe);
        a.name = Some(s(name));
        assert!(refused(validate_operation_args(&a)), "{name}");
    }
}

#[test]
fn f3_login_ids_are_name_validated() {
    let mut a = op(SetupOperation::LoginStatus);
    a.id = Some(s("abc-123"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
    a.id = Some(s("bad id"));
    assert!(refused(validate_operation_args(&a)));
    a.id = None;
    assert!(refused(validate_operation_args(&a)));
}

#[test]
fn f3_operation_front_requires_operation() {
    assert!(refused(validate_operation_args(&args(
        SetupFront::Operation
    ))));
}

#[test]
fn f3_read_only_operations_need_no_confirmation() {
    for operation in [
        SetupOperation::Actions,
        SetupOperation::Skills,
        SetupOperation::ImagePrewarmProgress,
        SetupOperation::ActionProgress,
        SetupOperation::ResumeClaim,
        SetupOperation::LoginsRecheck,
    ] {
        assert!(matches!(validate_operation_args(&op(operation)), Ok(())));
    }
}

#[test]
fn b15_unconfirmed_discover_is_accepted() {
    let mut a = op(SetupOperation::Discover);
    a.runtime = Some(s("github.copilot"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
}

#[test]
fn e_args_stray_word_forms() {
    let a = args(SetupFront::Text);
    assert!(setup_arguments_accepted(&a, &[]));
    for list in [
        words(&[""]),
        words(&["   "]),
        words(&["\u{e9}"]),
        words(&["foo", "foo"]),
    ] {
        assert!(!setup_arguments_accepted(&a, &list), "{list:?}");
    }
}

#[test]
fn e_args_id_does_not_affect_acceptance() {
    let mut a = args(SetupFront::Machine);
    a.id = Some(s("no-such-login"));
    assert!(setup_arguments_accepted(&a, &[]));
}

#[test]
fn e_front_text_with_id() {
    let mut a = args(SetupFront::Text);
    a.id = Some(s("no-such-login"));
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn e_args_answers_file_forms() {
    let mut a = args(SetupFront::Machine);
    a.answers_file = Some(std::path::PathBuf::new());
    assert!(setup_arguments_accepted(&a, &[]));
    a.defaults = true;
    assert!(!setup_arguments_accepted(&a, &[]));
    a.answers_file = Some(std::path::PathBuf::from("   "));
    assert!(!setup_arguments_accepted(&a, &[]));
    a.answers_file = Some(std::path::PathBuf::from("\u{e9}.json"));
    assert!(!setup_arguments_accepted(&a, &[]));
}

#[test]
fn e_removed_flag_edges() {
    assert!(is_removed_flag("--model"));
    for flag in [
        "",
        "   ",
        "model",
        "--mod\u{e8}l",
        "--model --model",
        "--model=x",
    ] {
        assert!(!is_removed_flag(flag), "{flag:?}");
    }
}

#[test]
fn e_front_machine_defaults_alone() {
    let mut a = args(SetupFront::Machine);
    a.defaults = true;
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
    a.defaults = false;
    a.answers_file = Some(std::path::PathBuf::from("f.json"));
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
}

#[test]
fn e_front_stray_word_forms() {
    assert!(matches!(
        validate_front_args(&args(SetupFront::Text), &[]),
        Ok(())
    ));
    for list in [
        words(&[""]),
        words(&["   "]),
        words(&["\u{e9}"]),
        words(&["--model", "--model"]),
    ] {
        assert!(
            refused(validate_front_args(&args(SetupFront::Text), &list)),
            "{list:?}"
        );
    }
}

#[test]
fn e_front_operation_front_accepts_fields() {
    let mut a = op(SetupOperation::Describe);
    a.name = Some(s("git"));
    a.runtime = Some(s("github.copilot"));
    a.variant = Some(SetupVariant::Plain);
    a.lang = Some(s("zh-TW"));
    a.json = true;
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
}

#[test]
fn e_front_empty_name() {
    let mut a = args(SetupFront::Text);
    a.name = Some(s(""));
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn e_front_blank_name() {
    let mut a = args(SetupFront::Text);
    a.name = Some(s("   "));
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn e_front_operation_front_without_operation() {
    assert!(refused(validate_front_args(
        &args(SetupFront::Operation),
        &[]
    )));
}

#[test]
fn e_front_text_with_operation() {
    let mut a = args(SetupFront::Text);
    a.operation = Some(SetupOperation::Actions);
    assert!(refused(validate_front_args(&a, &[])));
}

#[test]
fn e_front_non_ascii_lang_accepted() {
    let mut a = args(SetupFront::Text);
    a.lang = Some(s("\u{7e41}\u{9ad4}\u{4e2d}\u{6587}"));
    assert!(matches!(validate_front_args(&a, &[]), Ok(())));
}

#[test]
fn e_op_empty_name() {
    let mut a = op(SetupOperation::Describe);
    a.name = Some(s("git"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
    a.name = Some(s(""));
    assert!(refused(validate_operation_args(&a)));
    let mut l = op(SetupOperation::LoginCancel);
    l.id = Some(s(""));
    assert!(refused(validate_operation_args(&l)));
}

#[test]
fn e_op_blank_name() {
    let mut a = op(SetupOperation::Action);
    a.name = Some(s("git"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
    a.name = Some(s("   "));
    assert!(refused(validate_operation_args(&a)));
    let mut l = op(SetupOperation::LoginAnswer);
    l.id = Some(s("   "));
    assert!(refused(validate_operation_args(&l)));
}

#[test]
fn e_op_extra_fields_ignored() {
    let mut a = op(SetupOperation::Actions);
    a.name = Some(s("bad name"));
    a.id = Some(s("bad id"));
    a.target = Some(s("anywhere"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
    let mut d = op(SetupOperation::Describe);
    d.name = Some(s("git"));
    d.id = Some(s("git"));
    assert!(matches!(validate_operation_args(&d), Ok(())));
}

#[test]
fn e_op_unknown_id_accepted() {
    let mut a = op(SetupOperation::LoginStatus);
    a.id = Some(s("no-such-login"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
}

#[test]
fn e_op_non_ascii_name() {
    let mut a = op(SetupOperation::Describe);
    a.name = Some(s("git"));
    assert!(matches!(validate_operation_args(&a), Ok(())));
    a.name = Some(s("g\u{e8}t"));
    assert!(refused(validate_operation_args(&a)));
}

#[test]
fn e_op_name_bound_below_and_at() {
    for len in [127, 128] {
        let mut a = op(SetupOperation::Describe);
        a.name = Some("a".repeat(len));
        assert!(matches!(validate_operation_args(&a), Ok(())), "{len}");
    }
}

#[test]
fn e_op_name_bound_above() {
    let mut a = op(SetupOperation::Describe);
    a.name = Some("a".repeat(129));
    assert!(refused(validate_operation_args(&a)));
}

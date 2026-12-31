//! ACCEPTANCE:

use std::collections::BTreeMap;
use wefton_cli::cli_context::{ContextSource, SavedContext, context_show, has_agent_identity};
use wefton_foundation::core_error::ErrorCode;

fn env_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn saved(actor: Option<&str>, project: Option<&str>) -> SavedContext {
    SavedContext {
        actor: actor.map(str::to_owned),
        project: project.map(str::to_owned),
    }
}

#[test]
fn context_show_precedence_and_sources() {
    let env = env_of(&[
        ("WEFTON_ACTOR", "human:env"),
        ("WEFTON_PROJECT", "env-project"),
    ]);
    let file = saved(Some("human:file"), Some("file-project"));
    let shown = context_show(Some("human:flag"), Some("flag-project"), &env, &file).unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("human:flag"));
    assert_eq!(shown.actor.source, ContextSource::Flag);
    assert_eq!(shown.project.value.as_deref(), Some("flag-project"));
    assert_eq!(shown.project.source, ContextSource::Flag);
    let shown = context_show(None, None, &env, &file).unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("human:env"));
    assert_eq!(shown.actor.source, ContextSource::Env);
    assert_eq!(shown.project.value.as_deref(), Some("env-project"));
    assert_eq!(shown.project.source, ContextSource::Env);
    let shown = context_show(None, None, &env_of(&[]), &file).unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("human:file"));
    assert_eq!(shown.actor.source, ContextSource::File);
    assert_eq!(shown.project.value.as_deref(), Some("file-project"));
    assert_eq!(shown.project.source, ContextSource::File);
    let shown = context_show(Some("human:flag"), None, &env_of(&[]), &saved(None, None)).unwrap();
    assert_eq!(shown.actor.source, ContextSource::Flag);
    assert_eq!(shown.project.value, None);
    assert_eq!(shown.project.source, ContextSource::None);
    let shown = context_show(None, None, &env_of(&[]), &saved(None, None)).unwrap();
    assert_eq!(shown.actor.value, None);
    assert_eq!(shown.actor.source, ContextSource::None);
    assert_eq!(shown.project.value, None);
    assert_eq!(shown.project.source, ContextSource::None);
}

#[test]
fn context_show_refuses_a_model_claim() {
    let env = env_of(&[("WEFTON_ACTOR", "model:atlas")]);
    let error = context_show(None, None, &env, &saved(None, None)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error =
        context_show(Some("model:flag"), None, &env_of(&[]), &saved(None, None)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn context_show_preserves_empty_project_env() {
    let env = env_of(&[("WEFTON_PROJECT", "")]);
    let file = saved(None, Some("file-project"));
    let shown = context_show(None, None, &env, &file).unwrap();
    assert_eq!(shown.project.value.as_deref(), Some(""));
    assert_eq!(shown.project.source, ContextSource::Env);
}

#[test]
fn context_show_agent_suppresses_implicit_actor() {
    let file = saved(Some("human:file"), Some("file-project"));
    for identity in [
        env_of(&[("WEFTON_AGENT_ID", "worker-1")]),
        env_of(&[("WEFTON_AGENT", "worker-1")]),
        env_of(&[("WEFTON_PRINCIPAL", "agent:")]),
        env_of(&[("WEFTON_PRINCIPAL", "agent:worker-1")]),
    ] {
        let mut env = identity.clone();
        env.insert("WEFTON_ACTOR".into(), "human:env".into());
        env.insert("WEFTON_PROJECT".into(), "env-project".into());
        let shown = context_show(None, None, &env, &file).unwrap();
        assert_eq!(shown.actor.value, None, "{env:?}");
        assert_eq!(shown.actor.source, ContextSource::None, "{env:?}");
        let shown = context_show(Some("human:flag"), None, &env, &file).unwrap();
        assert_eq!(shown.actor.value.as_deref(), Some("human:flag"), "{env:?}");
        assert_eq!(shown.actor.source, ContextSource::Flag, "{env:?}");
        assert_eq!(
            shown.project.value.as_deref(),
            Some("env-project"),
            "{env:?}"
        );
        assert_eq!(shown.project.source, ContextSource::Env, "{env:?}");
    }
}

#[test]
fn context_show_validates_explicit_and_applicable_env_actor() {
    for bad in [
        "agent:worker-1",
        "human:",
        "human:   ",
        " human:alice",
        "human:alice ",
        "human:alice\u{0085}",
        "bogus",
        "",
        "human:\u{FEFF}",
        "human:alice\u{FEFF}",
        "model:",
        "model:   ",
    ] {
        let error = context_show(Some(bad), None, &env_of(&[]), &saved(None, None)).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad:?}");
        assert!(
            error.message.contains(
                "WEFTON_ACTOR must be human:<name>; agent actors cannot use terminal defaults"
            ) || error
                .message
                .contains("WEFTON_ACTOR 必須是 human:<name>；agent 不能使用終端機預設值"),
            "{bad:?}: {}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "usage_error".into()
            )),
            "{bad:?}"
        );
    }
    let shown = context_show(Some("human:alice"), None, &env_of(&[]), &saved(None, None)).unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("human:alice"));
    let shown = context_show(
        Some("human:alice bob"),
        None,
        &env_of(&[]),
        &saved(None, None),
    )
    .unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("human:alice bob"));
    let error = context_show(
        None,
        None,
        &env_of(&[("WEFTON_ACTOR", "agent:worker-1")]),
        &saved(None, None),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let shown = context_show(
        None,
        None,
        &env_of(&[("WEFTON_ACTOR", "human:env")]),
        &saved(None, None),
    )
    .unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("human:env"));
    assert_eq!(shown.actor.source, ContextSource::Env);
    let agent = env_of(&[
        ("WEFTON_AGENT_ID", "worker-1"),
        ("WEFTON_ACTOR", "agent:worker-1"),
    ]);
    let shown = context_show(None, None, &agent, &saved(Some("human:file"), None)).unwrap();
    assert_eq!(shown.actor.value, None);
    let shown = context_show(
        None,
        None,
        &env_of(&[]),
        &saved(Some("agent:worker-1"), None),
    )
    .unwrap();
    assert_eq!(shown.actor.value.as_deref(), Some("agent:worker-1"));
    assert_eq!(shown.actor.source, ContextSource::File);
}

#[test]
fn agent_identity_js_truthiness() {
    assert!(!has_agent_identity(&env_of(&[])));
    assert!(!has_agent_identity(&env_of(&[("WEFTON_AGENT_ID", "")])));
    assert!(has_agent_identity(&env_of(&[("WEFTON_AGENT_ID", " ")])));
    assert!(has_agent_identity(&env_of(&[(
        "WEFTON_AGENT_ID",
        "worker-1"
    )])));
    assert!(!has_agent_identity(&env_of(&[("WEFTON_AGENT", "")])));
    assert!(has_agent_identity(&env_of(&[("WEFTON_AGENT", " ")])));
    assert!(has_agent_identity(&env_of(&[("WEFTON_AGENT", "x")])));

    assert!(has_agent_identity(&env_of(&[(
        "WEFTON_PRINCIPAL",
        "agent:"
    )])));
    assert!(has_agent_identity(&env_of(&[(
        "WEFTON_PRINCIPAL",
        "agent:worker-1"
    )])));
    assert!(!has_agent_identity(&env_of(&[(
        "WEFTON_PRINCIPAL",
        "Agent:worker-1"
    )])));
    assert!(!has_agent_identity(&env_of(&[(
        "WEFTON_PRINCIPAL",
        " agent:worker-1"
    )])));
    assert!(!has_agent_identity(&env_of(&[(
        "WEFTON_PRINCIPAL",
        "human:alice"
    )])));
    assert!(!has_agent_identity(&env_of(&[("WEFTON_PRINCIPAL", "")])));
    assert!(!has_agent_identity(&env_of(&[(
        "WEFTON_ACTOR",
        "human:alice"
    )])));
}

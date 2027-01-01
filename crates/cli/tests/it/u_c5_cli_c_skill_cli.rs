use wefton_cli::skill_cli::{
    SkillAddArgs, SkillCommand, SkillListArgs, SkillRemoveArgs, SkillRouteArgs, parse_skill_command,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn parse(list: &[&str]) -> Result<SkillCommand, wefton_foundation::core_error::WeftonError> {
    let words: Vec<String> = list.iter().map(|word| (*word).to_string()).collect();
    parse_skill_command(&words)
}

#[test]
fn every_word_of_the_four_commands_is_read() {
    let add = parse(&[
        "add",
        "./skills/pdf",
        "--project",
        "p1",
        "--for=engineer",
        "--actor",
        "agent:lead",
        "--json",
    ]);
    assert_eq!(
        add.unwrap(),
        SkillCommand::Add(SkillAddArgs {
            folder: "./skills/pdf".into(),
            project: "p1".into(),
            role: Some("worker".into()),
            actor: Some("agent:lead".into()),
            json: true,
        })
    );
    assert_eq!(
        parse(&["remove", "--project", "p1", "pdf"]).unwrap(),
        SkillCommand::Remove(SkillRemoveArgs {
            id: "pdf".into(),
            project: "p1".into(),
            actor: None,
            json: false,
        })
    );
    assert_eq!(
        parse(&["list", "--project", "p1", "--data-dir", "/d"]).unwrap(),
        SkillCommand::List(SkillListArgs {
            project: "p1".into(),
            json: false,
        })
    );
    assert_eq!(
        parse(&["route", "--project", "p1", "--task", "整理表格"]).unwrap(),
        SkillCommand::Route(SkillRouteArgs {
            project: "p1".into(),
            task: "整理表格".into(),
            top: 3,
            json: false,
        })
    );
}

#[test]
fn what_is_wrong_is_named() {
    for (words, named) in [
        (&["add", "--project", "p1"][..], "folder"),
        (&["add", "a", "b", "--project", "p1"], "folder"),
        (&["add", "a"], "--project"),
        (
            &["add", "a", "--project", "p1", "--for", "boss"],
            "reviewer",
        ),
        (&["add", "a", "--project"], "--project"),
        (&["add", "a", "--projekt", "p1"], "--project"),
        (&["remove", "--project", "p1"], "name"),
        (&["list", "extra", "--project", "p1"], "extra"),
        (&["list", "--project", "p1", "--json=1"], "--json"),
        (&["route", "--project", "p1"], "--task"),
        (
            &["route", "--project", "p1", "--task", "t", "--top="],
            "--top",
        ),
        (
            &["route", "--project", "p1", "--task", "t", "--top", "9"],
            "--top",
        ),
        (
            &["route", "--project", "p1", "--task", "t", "--top", "10"],
            "--top",
        ),
        (
            &["route", "--project", "p1", "--task", "t", "--top", "11"],
            "--top",
        ),
        (&["propose"], "add, list, remove or route"),
        (&[], "add, list, remove or route"),
    ] {
        let error = parse(words).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{words:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("usage_error".into())),
            "{words:?}"
        );
        assert!(
            error.message.contains(named),
            "{words:?}: {}",
            error.message
        );
    }
}

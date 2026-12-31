//! The documents say plainly what an agent can read: the project, its tools, the
//! system folders and what was opened, and nothing else of this computer.

#![cfg(target_os = "linux")]

const OLD: [&str; 5] = [
    "can read other places",
    "Other places outside the home folders",
    "see the computer read-only",
    "其他地方讀得到",
    "其他地方它讀得到",
];

#[test]
fn the_documents_say_that_only_what_was_opened_is_there() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for name in [
        "README.md",
        "README.zh-TW.md",
        "SECURITY.md",
        "docs/sandbox.md",
        "docs/sandbox.zh-TW.md",
        "docs/community-runtime.md",
        "docs/community-runtime.zh-TW.md",
    ] {
        let text = std::fs::read_to_string(root.join(name)).unwrap();
        assert!(
            text.contains("wefton home open"),
            "{name}: how more is opened"
        );
        for old in OLD {
            assert!(!text.contains(old), "{name} still says: {old}");
        }
    }
}

#[test]
fn session_entry_tells_leader_how_to_add_a_local_repository() {
    use wefton_foundation::core_error::JsonValue;
    let h = crate::harness::Prod::new();
    let project = "project_1123456789abcdef0123456789abcdef";
    let worker = "agent_1123456789abcdef0123456789abcdef";
    h.seed_review_task(
        project,
        "task_1123456789abcdef0123456789abcdef",
        worker,
        "agent_2123456789abcdef0123456789abcdef",
        "agent_3123456789abcdef0123456789abcdef",
    );
    let outside = tempfile::tempdir().unwrap();
    let source = outside.path().join("source");
    let home = outside.path().join("home");
    std::fs::create_dir_all(source.join(".git")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let repo = h.data_dir().join("worker");
    std::fs::write(
        repo.join("Cargo.toml"),
        format!(
            "[dependencies]\nlocal = {{ path = \"{}\" }}\n",
            source.display()
        ),
    )
    .unwrap();
    let state = h.state_inputs().state.clone();
    state
        .store()
        .update("projects", project, None, &mut |row| {
            row.fields
                .insert("repo".into(), JsonValue::String(repo.display().to_string()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let openings = vec![wefton_isolation_backends::home_openings::Opening {
        project: project.into(),
        task: None,
        path: source,
        by: "human:test".into(),
        at: String::new(),
    }];
    std::fs::write(
        h.data_dir()
            .join(wefton_isolation_backends::home_openings::FILE),
        serde_json::to_vec(&openings).unwrap(),
    )
    .unwrap();
    std::fs::write(
        h.data_dir().join("context.json"),
        r#"{"answers":{"cliUpdates":"off"}}"#,
    )
    .unwrap();
    // The real parser must reject the flag before it can start a runtime.
    let parsed: Vec<String> = [
        "run",
        "--agent",
        worker,
        "--project",
        project,
        "--actor",
        "human:test",
        "--unknown-flag",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert!(wefton_sessions::session_command::parse_session_command(&parsed).is_err());
    // The entry notice still runs before that parser reports the error.
    let output = crate::harness::ext::run_wefton_with_home(
        h.data_dir(),
        &[
            "session",
            "run",
            "--agent",
            worker,
            "--project",
            project,
            "--actor",
            "human:test",
            "--unknown-flag",
        ],
        &home,
    );
    assert!(
        !output.status.success(),
        "the invalid flag must stop the session"
    );
    let messages = state
        .project_store(project)
        .unwrap()
        .list("messages", &|_| true)
        .unwrap();
    let text = format!("{messages:?}");
    assert!(
        text.contains("protocol.file.allow=always") && text.contains("並提交"),
        "{text}"
    );
}

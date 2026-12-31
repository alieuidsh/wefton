use super::*;

fn with_store(fixture: &Fixture, run: impl FnOnce(&dyn wefton_state_ports::store::StorePort)) {
    fixture.with_compose(|services| {
        let state = &services.state_inputs().unwrap().state;
        run(state.project_store(PROJECT).unwrap());
    });
}

fn retired_copy(fixture: &Fixture, agent: &str) -> PathBuf {
    let path = fixture.data.join(format!("worktrees/{PROJECT}/{agent}"));
    Fixture::git(
        &fixture.data,
        &[
            "clone",
            "-q",
            "--no-hardlinks",
            fixture.repo.to_str().unwrap(),
            path.to_str().unwrap(),
        ],
    );
    rv_seed_copy(fixture, agent, &path);
    path
}

fn worktrees(fixture: &Fixture, preview: bool) -> serde_json::Value {
    let mut args = vec!["--only", "worktrees", "--json"];
    if preview {
        args.push("--dry-run");
    }
    let out = fixture.maintenance(&args);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{stdout} {:?}", out.stderr);
    let part = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|row| row["part"] == "worktrees")
        .unwrap();
    assert_eq!(part["ok"], true, "{part}");
    assert_eq!(part["failed"], 0, "{part}");
    part
}

#[test]
fn growth_worktrees_keep_soak_evidence_and_clean_an_unrelated_copy() {
    let fixture = Fixture::new();
    let path = retired_copy(&fixture, &agent_id(51));
    // The soak rehearsal's aged_bounds records only the source of a verify log.
    let log = fixture.data.join("logs/verify/soak-old.log");
    let evidence = InsertRecord {
        id: "soak-aged-log".into(),
        fields: [(
            "checks".into(),
            JsonValue::Array(vec![JsonValue::Object(
                [
                    ("name".into(), text("soak-old")),
                    ("logPath".into(), text(log.to_str().unwrap())),
                ]
                .into(),
            )]),
        )]
        .into(),
    };
    with_store(&fixture, |store| {
        store.insert("tasks", &evidence).unwrap();
    });
    for (preview, removed) in [(true, 1), (false, 1), (false, 0)] {
        let part = worktrees(&fixture, preview);
        assert_eq!(part["removed"], removed, "{part}");
        assert_eq!(part["kept"], 0, "{part}");
        assert_eq!(part["keptTaskCount"], 1, "{part}");
        assert_eq!(
            part["keptTasks"],
            serde_json::json!([
                {"taskId": "soak-aged-log", "reason": "worktree_task_invalid"}
            ])
        );
        assert_eq!(path.exists(), preview);
        with_store(&fixture, |store| {
            let row = store.get("tasks", &evidence.id).unwrap().unwrap();
            assert_eq!(row.fields, evidence.fields);
        });
    }
}

#[test]
fn growth_worktrees_keep_uncertain_owners_until_the_task_is_repaired() {
    let fixture = Fixture::new();
    let owner = agent_id(52);
    let guarded = retired_copy(&fixture, &owner);
    let other = retired_copy(&fixture, &agent_id(53));
    with_store(&fixture, |store| {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "broken-task".into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("state".into(), number(0)),
                        ("assignee".into(), number(1)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    });
    let repair = |field: &str, value: &str| {
        with_store(&fixture, |store| {
            store
                .update("tasks", "broken-task", None, &mut |row| {
                    row.fields.insert(field.into(), text(value));
                    Ok(None)
                })
                .unwrap();
        });
    };
    let unknown = worktrees(&fixture, false);
    assert_eq!(unknown["kept"], 2, "{unknown}");
    assert_eq!(unknown["keptTaskCount"], 1);
    assert!(guarded.exists() && other.exists());
    repair("assignee", &owner);
    for preview in [true, false] {
        let part = worktrees(&fixture, preview);
        assert_eq!(part["kept"], 1, "{part}");
        assert_eq!(part["removed"], 1, "{part}");
        assert_eq!(part["keptTaskCount"], 1);
        assert_eq!(part["keptTasks"][0]["taskId"], "broken-task");
        assert_eq!(part["keptTasks"][0]["reason"], "worktree_task_invalid");
        assert!(guarded.exists());
        assert_eq!(other.exists(), preview);
    }
    repair("state", "DONE");
    let fixed = worktrees(&fixture, false);
    assert_eq!(fixed["removed"], 1, "{fixed}");
    assert!(!guarded.exists());
}

#[test]
fn growth_worktrees_stop_on_an_unreadable_task_store_and_retry_after_repair() {
    let fixture = Fixture::new();
    let path = retired_copy(&fixture, &agent_id(54));
    let db = fixture
        .data
        .join("projects")
        .join(PROJECT)
        .join("wefton.db");
    // A broken body makes the store read itself fail, before it can return a row.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO records(collection,id,version,body) VALUES('tasks','unreadable',1,'{')",
            [],
        )
        .unwrap();
    let out = fixture.maintenance(&["--only", "worktrees", "--json"]);
    assert!(!out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let part: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(part["part"], "worktrees", "{stdout}");
    assert_eq!(part["ok"], false, "{stdout}");
    assert!(path.is_dir());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE records SET body='{}' WHERE collection='tasks' AND id='unreadable'",
            [],
        )
        .unwrap();
    let part = worktrees(&fixture, false);
    assert_eq!(part["keptTaskCount"], 1);
    assert_eq!(part["removed"], 1);
    assert!(!path.exists());
}

#[test]
fn growth_worktrees_tasks_beyond_the_report_limit_still_protect_their_owner() {
    let fixture = Fixture::new();
    let owner = agent_id(55);
    let path = retired_copy(&fixture, &owner);
    with_store(&fixture, |store| {
        for index in 0..17 {
            let mut fields = BTreeMap::new();
            if index == 16 {
                fields.insert("assignee".into(), text(&owner));
                fields.insert("state".into(), text("UNKNOWN"));
            }
            store
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: format!("incomplete-{index:02}"),
                        fields,
                    },
                )
                .unwrap();
        }
    });
    let part = worktrees(&fixture, false);
    assert_eq!(part["keptTaskCount"], 17);
    assert_eq!(part["keptTasks"].as_array().unwrap().len(), 16);
    assert_eq!(part["keptTasksTruncated"], true);
    assert_eq!(part["kept"], 1);
    assert!(path.is_dir());
}

use super::*;
/// Where the worker commits: its own worktree.
fn seat_folder(ctx: &GlobalContext, worker: &str) -> std::path::PathBuf {
    let seat = rows(ctx, "agents")
        .into_iter()
        .find(|row| row.id == worker)
        .expect("the worker is registered");
    match seat.fields.get("worktree") {
        Some(JsonValue::String(path)) => std::path::PathBuf::from(path),
        other => panic!("{worker} has no worktree: {other:?}"),
    }
}

pub(super) fn report(ctx: &GlobalContext, task: &str, worker: &str) {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    let tip = wefton_testkit::git::command()
        .args(["rev-parse", "HEAD"])
        .current_dir(seat_folder(ctx, worker))
        .output()
        .unwrap();
    assert!(tip.status.success());
    let summary = format!(
        "verified\nTASK_REPORT {task}: done tip={}",
        String::from_utf8(tip.stdout).unwrap().trim()
    );
    with_services(ctx, Some(TEST_PROJECT), |_, handles| {
        let BoundService::Messages(messages) = bound_service(handles, ServiceSlot::Messages)?
        else {
            panic!()
        };
        messages.report_task(task, &format!("agent:{worker}"), &[], &[], Some(&summary))
    })
    .unwrap();
}

fn verdict(ctx: &GlobalContext, task: &str, reviewer: &str, result: &str) {
    with_services(ctx, Some(TEST_PROJECT), |_, handles| {
        super::super::review_of(handles)?.record_review(
            task,
            &format!("agent:{reviewer}"),
            reviewer,
            result,
            Some("check the addition"),
            None,
        )
    })
    .unwrap();
}

fn reviewed(ctx: &GlobalContext) -> (String, String, String, String) {
    // The vendor question is answered yes: these tests are about the
    // review mechanics, not the wait.
    set_diversity(ctx, "off");
    let id = plan_id(ctx, &["--file", "src/lib.rs"]);
    let (task, worker) = launch_worker(ctx, &id);
    report(ctx, &task, &worker);
    let review = launch_named(ctx, &id, "reviewer", "reader").unwrap();
    (
        id,
        task,
        worker,
        review["agent_id"].as_str().unwrap().into(),
    )
}

#[test]
fn real_iso_pmg38_rework_poll_order() {
    for poll in [true, false] {
        let (_root, ctx) = project("rework");
        codex_only_registry(&ctx);
        let (id, task, worker, reader) = reviewed(&ctx);
        verdict(&ctx, &task, &reader, "FAIL");
        if poll {
            assert_ne!(
                show_plan(&ctx, &id)["status"],
                "completed",
                "rework is open"
            );
        }
        // The repair is a new commit: the one just failed is not taken again.
        assert!(
            wefton_testkit::git::command()
                .args([
                    "-c",
                    "user.name=worker",
                    "-c",
                    "user.email=worker@wefton.invalid"
                ])
                .args(["commit", "-q", "--allow-empty", "-m", "repair"])
                .current_dir(seat_folder(&ctx, &worker))
                .status()
                .unwrap()
                .success()
        );
        report(&ctx, &task, &worker);
        let shown = show_plan(&ctx, &id);
        assert_eq!(shown["status"], "launched", "revised report needs review");
        assert!(shown["review_history"].to_string().contains("FAIL"));
        let next = launch_named(&ctx, &id, "reviewer", "reader").unwrap();
        assert_eq!(next["agent_id"], reader);
        verdict(&ctx, &task, &reader, "PASS");
        assert_eq!(show_plan(&ctx, &id)["verdict"], "PASS");
    }
}

pub(super) fn invalidate_pass(ctx: &GlobalContext, id: &str, task: &str, reader: &str) {
    verdict(ctx, task, reader, "PASS");
    with_services(ctx, Some(TEST_PROJECT), |set, _| {
        let state = inputs_of(set)?.0;
        let store = state.state.project_store(TEST_PROJECT)?;
        let mut row = store.get("tasks", task)?.unwrap();
        let freshness = wefton_feature_ports::review_freshness::reconcile(
            store,
            &mut row,
            "human:test",
            Some(&"a".repeat(40)),
        )?;
        assert_eq!(freshness.state(), "stale");
        Ok(())
    })
    .unwrap();
    for _ in 0..2 {
        assert_ne!(show_plan(ctx, id)["verdict"], "PASS");
    }
}

#[test]
fn real_iso_pmg38_refresh_error_and_pmg38_review_run() {
    use std::os::unix::fs::PermissionsExt;
    let (_root, ctx) = project("refresh");
    codex_only_registry(&ctx);
    let (id, task, _, reader) = reviewed(&ctx);
    with_services(&ctx, Some(TEST_PROJECT), |set, _| {
        let state = inputs_of(set)?.0.state.as_ref();
        let store = state.project_store(TEST_PROJECT)?;
        let row = store.get("tasks", &task)?.unwrap();
        let request = &row.fields["reviewRequestMessageId"];
        let JsonValue::String(message) = request else {
            panic!("missing request")
        };
        let bound = || {
            store.list("runs", &|row| {
                row.fields.get("requestMessageId") == Some(request)
            })
        };
        let runs = bound()?;
        assert_eq!(runs.len(), 1, "review request must have a queued run");
        assert_eq!(runs[0].fields["agentId"], JsonValue::String(reader.clone()));
        assert_eq!(runs[0].fields["status"], JsonValue::String("queued".into()));
        let replay = wefton_agents::agent_dispatch::queue_review_run(
            state,
            TEST_PROJECT,
            &task,
            &reader,
            message,
            "human:test",
        )?;
        // The dispatch-backed run stores its task on the linked dispatch.
        assert_eq!(replay.task_id.as_deref(), Some(task.as_str()));
        assert_eq!(runs[0].fields["runId"], JsonValue::String(replay.run_id));
        assert_eq!(bound()?.len(), 1);
        Ok(())
    })
    .unwrap();
    verdict(&ctx, &task, &reader, "PASS");
    let path = super::super::plans_path(&ctx);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    let result = run_dispatch(&ctx, &["show", "--plan", &id, "--json"]);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(result.is_err(), "save failure hidden: {result:?}");
    assert_eq!(show_plan(&ctx, &id)["verdict"], "PASS");
    let size = path.metadata().unwrap().len();
    assert_eq!(show_plan(&ctx, &id)["verdict"], "PASS");
    assert_eq!(path.metadata().unwrap().len(), size);
}

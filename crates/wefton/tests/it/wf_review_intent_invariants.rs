use super::*;

const INTENTS: &str = "review-rotation-pending";
fn intent() -> (Root, String) {
    let root = seeded();
    let dir = root.path();
    let store = project_store(dir);
    let v = assign(dir).unwrap();
    let id = v["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    put(
        &store,
        "leases",
        PROJECT,
        [
            ("leaderId", text(LEADER)),
            ("expiresAt", text("2099-12-20T00:00:00.000Z")),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    put(
        &store,
        INTENTS,
        &id,
        [
            ("task_id", text(TASK_PASS)),
            ("from_request", text(&id)),
            ("from_reviewer", text(REVIEWER_A)),
            ("to_reviewer", text(REVIEWER_B)),
            ("revision", task.fields["reportRevision"].clone()),
            ("part", text("p1")),
            ("oid", task.fields["reviewPartsOid"].clone()),
            ("history", JsonValue::Object(BTreeMap::new())),
        ],
    );
    (root, id)
}
fn retry((root, id): &(Root, String)) -> ResultRow {
    let services = services(root.path(), PROJECT);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    wefton_sessions::session_command::recover_review_rotations(&services.handles(), store, PROJECT)
        .map_err(|e| format!("{e:?}"))?;
    let intent = store.get(INTENTS, id).unwrap().unwrap();
    if intent.fields.get("done") == Some(&JsonValue::Bool(true)) {
        Ok(Value::Null)
    } else {
        Err("delivery interrupted".into())
    }
}

#[test]
fn rotation() {
    parallel(
        2,
        intent,
        |(r, _)| (r.path(), PROJECT),
        retry,
        |(r, _), _| {
            let store = project_store(r.path());
            let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
            assert_eq!(task.fields["reviewerAgentId"], text(REVIEWER_B));
            assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B), 1);
        },
        restore,
    );
}

#[test]
fn stale_rotation_retires_without_touching_successor() {
    let pair = intent();
    let dir = pair.0.path();
    let store = project_store(dir);
    let new = store
        .update("tasks", TASK_PASS, None, &mut |t| {
            t.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(None)
        })
        .unwrap()
        .value;
    retry(&pair).unwrap();
    recover(dir, PROJECT);
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(task.version, new.version);
    assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B), 0);
}

/// Takes over 10 s: the command is cut off at each of its write points in turn
/// and run again, on ten lanes.
#[test]
fn partition_assignment() {
    parallel(
        10,
        || {
            let root = auto_seed();
            let set = services(root.path(), PROJECT);
            let coordinator = frozen::reviewer(&set);
            let parts = assignments(coordinator.review_partition_scope(TASK_PASS, 4).unwrap());
            (root, set, coordinator, parts)
        },
        |(r, _, _, _)| (r.path(), PROJECT),
        |(_, _, coordinator, parts)| {
            coordinator
                .assign_partitioned_review(
                    TASK_PASS,
                    "agent:agent_0000000000000000000000000000bb09",
                    parts,
                )
                .map(|_| Value::Null)
                .map_err(|e| format!("{e:?}"))
        },
        |(r, _, _, _), _| {
            let store = project_store(r.path());
            assert_eq!(store.list("review-outbox", &|_| true).unwrap().len(), 2);
            assert!(
                store
                    .get("review-part-dispatch-pending", TASK_PASS)
                    .unwrap()
                    .is_some()
            );
        },
        restore,
    );
}

fn part_verdict(part: &str) {
    parallel(
        if part == "p2" { 2 } else { 1 },
        || {
            let root = auto_seed();
            partition(root.path()).unwrap();
            if part == "p2" {
                submit(root.path(), "p1").unwrap();
            }
            root
        },
        |r| (r.path(), PROJECT),
        |r| submit(r.path(), part),
        |r, _| {
            let db = database(r.path(), PROJECT);
            let before = snapshot(&db);
            submit(r.path(), part).unwrap();
            assert_eq!(before, snapshot(&db));
            let store = project_store(r.path());
            let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
            assert_eq!(task.fields.contains_key("reviews"), part == "p2");
        },
        |_, _| false,
    );
}

#[test]
fn partial_verdict() {
    part_verdict("p1")
}
#[test]
fn final_verdict() {
    part_verdict("p2")
}

#[test]
fn legacy_rotation() {
    let pair = intent();
    retry(&pair).unwrap();
    let dir = pair.0.path();
    let store = project_store(dir);
    let current = store.get(INTENTS, &pair.1).unwrap().unwrap();
    let JsonValue::String(request) = &current.fields["new_request"] else {
        panic!()
    };
    let delivery = store.get("review-outbox", request).unwrap().unwrap();
    store
        .delete("review-outbox", request, Some(delivery.version))
        .unwrap();
    store
        .update(INTENTS, &pair.1, Some(current.version), &mut |row| {
            row.fields.remove("done");
            Ok(None)
        })
        .unwrap();
    recover(dir, PROJECT);
    let adopted = store.get("review-outbox", request).unwrap().unwrap();
    assert_eq!(adopted.fields["runId"], delivery.fields["runId"]);
    assert_eq!(adopted.fields["state"], text("ready"));
    assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B), 1);
}

#[test]
fn pending_outbox() {
    sweep_with_reset(
        || {
            let root = seeded();
            let v = assign(root.path()).unwrap();
            let id = v["review_request"]["message_id"]
                .as_str()
                .unwrap()
                .to_owned();
            let db = database(root.path(), PROJECT);
            assert_eq!(db.execute("DELETE FROM records WHERE collection='runs' AND json_extract(body,'$.requestMessageId')=?1", [&id]).unwrap(),1);
            project_store(root.path())
                .update("review-outbox", &id, None, &mut |row| {
                    row.fields.insert("state".into(), text("pending"));
                    row.fields.remove("runId");
                    Ok(None)
                })
                .unwrap();
            (root, id)
        },
        |(r, _)| (r.path(), PROJECT),
        |(r, id)| {
            let set = services(r.path(), PROJECT);
            let store = set
                .state_inputs()
                .unwrap()
                .state
                .project_store(PROJECT)
                .unwrap();
            wefton::runner_command::recover_reviews(&set.handles(), store, PROJECT)
                .map_err(|e| format!("{e:?}"))?;
            let row = store.get("review-outbox", id).unwrap().unwrap();
            if row.fields.get("state") == Some(&text("ready")) {
                Ok(Value::Null)
            } else {
                Err("outbox deferred".into())
            }
        },
        |(r, _), _| {
            assert_eq!(
                runs_for_task_reviewer(&project_store(r.path()), TASK_PASS, REVIEWER_A),
                1
            )
        },
        restore,
    );
}

// This sweep never mutates the worker repository. Record its real Git reads
// once per fixture and reuse the byte-for-byte results during fault replay.
// Drift, generation changes and the runner cases use the uncached service.
mod frozen {
    use super::*;
    use std::sync::{Arc, Mutex};
    use wefton_contracts::child_env::ChildEnvironment;
    use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    use wefton_foundation::core_error::WeftonError;
    use wefton_review::review_assign::{ReviewCoordinator, review_coordinator};
    type Read = (PathBuf, Vec<String>, ChildEnvironment);
    struct WorkerGit {
        inner: Arc<dyn GitRunPort>,
        reads: Mutex<BTreeMap<Read, GitRunOutput>>,
    }
    impl GitRunPort for WorkerGit {
        fn filling_folder(&self, folder: &Path) -> Result<Box<dyn std::any::Any>, WeftonError> {
            self.inner.filling_folder(folder)
        }
        fn run_git(
            &self,
            cwd: &Path,
            args: &[String],
            env: &ChildEnvironment,
            input: Option<&[u8]>,
            repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            if input.is_some()
                || !args.iter().any(|arg| {
                    matches!(
                        arg.as_str(),
                        "archive"
                            | "rev-parse"
                            | "ls-tree"
                            | "diff"
                            | "cat-file"
                            | "show"
                            | "ls-files"
                    )
                })
            {
                return self.inner.run_git(cwd, args, env, input, repo);
            }
            let key = (cwd.to_owned(), args.to_vec(), env.clone());
            let mut reads = self.reads.lock().unwrap();
            if let Some(result) = reads.get(&key) {
                return Ok(result.clone());
            }
            let result = self.inner.run_git(cwd, args, env, input, repo)?;
            reads.insert(key, result.clone());
            Ok(result)
        }
    }
    pub(super) fn reviewer(set: &wefton_cli::compose::ServiceSet) -> ReviewCoordinator {
        let state = set.state_inputs().unwrap().state.clone();
        let exec = set.execution_inputs().unwrap();
        let git = Arc::new(WorkerGit {
            inner: exec.git_run.clone(),
            reads: Mutex::default(),
        });
        let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
            state.clone(),
            PROJECT.into(),
            exec.clock.clone(),
            git.clone(),
        );
        let handles = set.handles();
        let BoundService::Models(models) = bound_service(&handles, ServiceSlot::Models).unwrap()
        else {
            panic!()
        };
        review_coordinator(
            state,
            handles.clone(),
            handles.clone(),
            Arc::new(copies),
            models,
            handles,
            exec.clock.clone(),
            git,
            std::sync::Arc::new(wefton_testkit::sign_in::NobodySignedOut),
        )
    }
}

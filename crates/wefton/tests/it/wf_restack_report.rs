use super::*;

pub(super) fn restack_report(
    wt: &Path,
    data: &Path,
    factory: &wefton::task_close::CheckEnvFactory,
    store: &dyn StorePort,
) {
    let base = git(wt, &["rev-parse", "HEAD"]);
    let commit = |path: &str| {
        fs::write(wt.join(path), path).unwrap();
        git(wt, &["add", path]);
        git(wt, &["commit", "--no-gpg-sign", "-m", path]);
        git(wt, &["rev-parse", "HEAD"])
    };
    let indentation = |spaces: &str| {
        fs::write(
            wt.join("function.py"),
            format!("def f(x):\n    if x:\n        return 1\n{spaces}return 2\n"),
        )
        .unwrap();
        git(wt, &["add", "function.py"]);
        git(wt, &["commit", "--no-gpg-sign", "-m", "indentation"]);
        git(wt, &["rev-parse", "HEAD"])
    };
    let old_indent = indentation("    ");
    let old = commit("dropped.txt");
    git(wt, &["reset", "--hard", &base]);
    let target = commit("unrelated.txt");
    let new_indent = indentation("        ");
    let tip = commit("changed.txt");
    insert_json(
        store,
        "tasks",
        "t-scope",
        json!({
            "projectId":PROJECT,"state":"IN_PROGRESS","assignee":WORKER,"description":"restack","tier":"T2","reportRevision":1,
            "assignedBase":base,"base":"ffffffffffffffffffffffffffffffffffffffff",
            "restack":{"state":"pending","target":target,"oldBase":base,"reviewed":old}
        }),
    );
    let (_, pre) = run_task_cli(
        data,
        factory,
        &[
            "task",
            "precheck",
            "t-scope",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--tip",
            &tip,
        ],
        None,
    )
    .unwrap();
    let value: Value = serde_json::from_str(&pre).unwrap();
    let receipt = store
        .get("check-receipts", value["receiptId"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.fields.get("base"),
        Some(&JsonValue::String(base.clone()))
    );
    run_task_cli(
        data,
        factory,
        &[
            "task",
            "report",
            "t-scope",
            "--summary",
            &format!("done tip={tip}"),
            "--actor",
            WORKER_ACTOR,
        ],
        None,
    )
    .unwrap();
    let t = store.get("tasks", "t-scope").unwrap().unwrap();
    let scope = wefton_contracts::restack_scope::RestackScope::from_json(&t.fields["restackScope"])
        .unwrap();
    assert!(scope.verify());
    assert_eq!(scope.changed_patches, [new_indent, tip]);
    assert_eq!(scope.dropped_patches, [old_indent, old]);
    assert_eq!(
        scope.changed_files,
        ["changed.txt", "dropped.txt", "function.py"]
    );
    assert_eq!(scope.new_base, target);
}

/// The worker answers a rebase restack with a merge: it is taken, and the
/// scope names what the whole work changes on top of the target.
pub(super) fn restack_report_with_a_merge(
    wt: &Path,
    data: &Path,
    factory: &wefton::task_close::CheckEnvFactory,
    store: &dyn StorePort,
) {
    let base = git(wt, &["rev-parse", "HEAD"]);
    let commit = |path: &str| {
        fs::write(wt.join(path), path).unwrap();
        git(wt, &["add", path]);
        git(wt, &["commit", "--no-gpg-sign", "-m", path]);
        git(wt, &["rev-parse", "HEAD"])
    };
    let old = commit("merged-work.txt");
    git(wt, &["reset", "--hard", &base]);
    let target = commit("merged-target.txt");
    git(wt, &["reset", "--hard", &old]);
    git(
        wt,
        &["merge", "--no-gpg-sign", "--no-ff", "--no-edit", &target],
    );
    let tip = commit("merged-more.txt");
    insert_json(
        store,
        "tasks",
        "t-merged",
        json!({
            "projectId":PROJECT,"state":"IN_PROGRESS","assignee":WORKER,"description":"restack","tier":"T2","reportRevision":1,
            "assignedBase":base,
            "restack":{"state":"pending","target":target,"oldBase":base,"reviewed":old}
        }),
    );
    run_task_cli(
        data,
        factory,
        &[
            "task",
            "precheck",
            "t-merged",
            "--project",
            PROJECT,
            "--actor",
            WORKER_ACTOR,
            "--tip",
            &tip,
        ],
        None,
    )
    .unwrap();
    run_task_cli(
        data,
        factory,
        &[
            "task",
            "report",
            "t-merged",
            "--summary",
            &format!("done tip={tip}"),
            "--actor",
            WORKER_ACTOR,
        ],
        None,
    )
    .unwrap();
    let t = store.get("tasks", "t-merged").unwrap().unwrap();
    let scope = wefton_contracts::restack_scope::RestackScope::from_json(&t.fields["restackScope"])
        .unwrap();
    assert!(scope.verify());
    assert_eq!(scope.changed_patches, [tip]);
    assert_eq!(scope.dropped_patches, [old]);
    assert_eq!(scope.changed_files, ["merged-more.txt", "merged-work.txt"]);
}

struct Drift(
    Arc<dyn CheckEnvironmentPort>,
    PathBuf,
    bool,
    std::sync::atomic::AtomicUsize,
);
impl CheckEnvironmentPort for Drift {
    fn select_execution_profile(
        &self,
        wt: &Path,
        policy: &JsonValue,
        task: &JsonValue,
    ) -> Result<wefton_review::check_plan::ExecutionProfile, WeftonError> {
        if self.2 {
            if self.3.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                open_store(&self.1.join("projects").join(PROJECT)).update(
                    "agents",
                    WORKER,
                    None,
                    &mut |r| {
                        r.fields.insert(
                            "generation".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                27,
                            )),
                        );
                        Ok(None)
                    },
                )?;
            }
        } else {
            open_store(&self.1).update("projects",PROJECT,None,&mut|r|{
                r.fields.insert("policy".into(),wefton_storage::st_state_files::parse_json_text(r#"{"required_checks":["test"],"sandbox_checks":{"test":{"argv":["sh","test.sh"]}}}"#).unwrap());
                Ok(None)
            })?;
        }
        self.0.select_execution_profile(wt, policy, task)
    }
    fn check_executor(
        &self,
        p: &str,
    ) -> Result<Arc<wefton_review::verify_exec::CheckExecutor>, WeftonError> {
        self.0.check_executor(p)
    }
    fn resolve_worktree_head(
        &self,
        wt: &Path,
        whose: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<Option<String>, WeftonError> {
        self.0.resolve_worktree_head(wt, whose)
    }
}
// Changes the reported task while the report's checks have the lock.
struct Meanwhile(Arc<dyn CheckEnvironmentPort>, PathBuf, &'static str, Value);
impl CheckEnvironmentPort for Meanwhile {
    fn select_execution_profile(
        &self,
        wt: &Path,
        policy: &JsonValue,
        task: &JsonValue,
    ) -> Result<wefton_review::check_plan::ExecutionProfile, WeftonError> {
        if self.2.is_empty() {
            fs::write(self.1.join("gap-moved.txt"), "moved\n").unwrap();
            git(&self.1, &["add", "gap-moved.txt"]);
            git(&self.1, &["commit", "--no-gpg-sign", "-m", "moved in gap"]);
        } else {
            open_store(&self.1.join("projects").join(PROJECT)).update(
                "tasks",
                "gap",
                None,
                &mut |row| {
                    row.fields.insert(
                        self.2.into(),
                        wefton_storage::st_state_files::parse_json_text(&self.3.to_string())
                            .unwrap(),
                    );
                    Ok(Some(row.clone()))
                },
            )?;
        }
        self.0.select_execution_profile(wt, policy, task)
    }
    fn check_executor(
        &self,
        p: &str,
    ) -> Result<Arc<wefton_review::verify_exec::CheckExecutor>, WeftonError> {
        self.0.check_executor(p)
    }
    fn resolve_worktree_head(
        &self,
        wt: &Path,
        whose: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<Option<String>, WeftonError> {
        self.0.resolve_worktree_head(wt, whose)
    }
}
fn report_refuses_a_task_changed_in_the_gap(
    data: &Path,
    wt: &Path,
    store: &dyn StorePort,
    tip: &str,
) {
    for (field, value) in [
        ("state", json!("CANCELLED")),
        ("assignee", json!("somebody-else")),
        ("reportRevision", json!(3)),
        ("", json!(null)),
    ] {
        let _ = store.delete("tasks", "gap", None);
        insert_json(
            store,
            "tasks",
            "gap",
            json!({"projectId":PROJECT,"state":"ASSIGNED","assignee":WORKER,"tier":"T2","description":"gap"}),
        );
        let default = env_factory(Arc::new(RecordingCmdBackend::new()));
        let changed = value.clone();
        let moved_wt = wt.to_path_buf();
        let factory: wefton::task_close::CheckEnvFactory = Arc::new(move |dir, state| {
            let target = if field.is_empty() {
                moved_wt.clone()
            } else {
                dir.into()
            };
            Arc::new(Meanwhile(
                default(dir, state),
                target,
                field,
                changed.clone(),
            ))
        });
        let result = run_task_cli(
            data,
            &factory,
            &[
                "task",
                "report",
                "gap",
                "--summary",
                &format!("done tip={tip}"),
                "--actor",
                WORKER_ACTOR,
            ],
            None,
        );
        if field.is_empty() {
            git(wt, &["reset", "--hard", tip]);
        }
        let refused = result.unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("precheck_input_changed".into())),
            "{field}: {refused:?}"
        );
        let row = store.get("tasks", "gap").unwrap().unwrap();
        assert_ne!(
            row.fields["state"],
            JsonValue::String("REPORTED".into()),
            "{field}"
        );
    }
}
pub(super) fn precheck_races(data: &Path, wt: &Path, store: &dyn StorePort) {
    let tip = git(wt, &["rev-parse", "HEAD"]);
    insert_json(
        store,
        "tasks",
        "race",
        json!({"projectId":PROJECT,"state":"ASSIGNED","assignee":WORKER,"tier":"T2","description":"race"}),
    );
    open_store(data)
        .update("projects", PROJECT, None, &mut |r| {
            r.fields
                .insert("policy".into(), JsonValue::Object(Default::default()));
            Ok(None)
        })
        .unwrap();
    report_refuses_a_task_changed_in_the_gap(data, wt, store, &tip);
    // A precheck whose inputs move under it says so. (A report is not refused
    // for that: it runs the checks itself.)
    {
        let generation = true;
        let default = env_factory(Arc::new(RecordingCmdBackend::new()));
        let factory: wefton::task_close::CheckEnvFactory = Arc::new(move |dir, state| {
            Arc::new(Drift(
                default(dir, state),
                dir.into(),
                generation,
                Default::default(),
            ))
        });
        let result = run_task_cli(
            data,
            &factory,
            &[
                "task",
                "precheck",
                "race",
                "--project",
                PROJECT,
                "--actor",
                WORKER_ACTOR,
                "--tip",
                &tip,
            ],
            None,
        );
        assert_eq!(
            result.unwrap_err().details.get("reason"),
            Some(&JsonValue::String("precheck_input_changed".into()))
        );
        assert_eq!(
            store.get("tasks", "race").unwrap().unwrap().fields["state"],
            JsonValue::String("ASSIGNED".into())
        );
    }
}

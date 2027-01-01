use super::*;

/// The old seat must still be idle: a turn that started mid-carry
/// aborts it loudly, restoring the record, instead of carrying torn
/// work. A re-run finishes once the turn ends.
pub(super) fn recheck_idle(
    plan: &CarryPlan,
    found: &Pending,
    version: u64,
) -> Result<(), WeftonError> {
    if seat_occupied(plan.store, plan.project, plan.task_id, &found.from) {
        restore_prev_record(plan, found, version);
        return Err(refused(
            "handover_owner_busy",
            format!(
                "The old seat {} started working mid-carry. Stop that turn, then run the same hand-over again. / 舊席位 {} 在攜帶途中開始工作；請先停止該回合，再重跑同一移交。",
                found.from, found.from,
            ),
            "",
        ));
    }
    Ok(())
}

/// Change the assignee. The move carries this run's marker: only
/// when the row still stands where this run wrote or read it does the
/// assignee change. Otherwise another hand-over took the row first —
/// stop (the route re-reads and either resumes or refuses naming the
/// rival), never move over it. A refused move restores what this
/// hand-over changed (the new seat's branch, the carry record) and
/// returns the move's own error, so a refusal leaves no trace. Returns
/// the row version after the move, for the chained record writes.
pub(super) fn move_task(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    found: &Pending,
    branch_set: bool,
    version: u64,
) -> Result<u64, WeftonError> {
    // No read of our own here: the version this run stood on travels
    // into the move, which compares it under its own lock. A read here
    // could not fence the move — a rival can slip in between — and a
    // read after the move could adopt the rival's version.
    between_guard_and_lock();
    match wefton_messages::task_lifecycle::handover_task(
        tasks,
        plan.task_id,
        actor,
        plan.seat,
        Some(version),
    ) {
        Ok(moved) => Ok(moved.version),
        // A clash is another writer taking the row first — the route
        // re-reads and either resumes or refuses. Nothing of ours is
        // restored: the branch may already be the winner's (a
        // same-seat rival finishing this same hand-over), and the
        // record is the rival's to keep.
        Err(error) if is_clash(&error) => Err(error),
        Err(error) => {
            if branch_set {
                restore_branch_quiet(plan, found);
            }
            restore_prev_record(plan, found, version);
            Err(error)
        }
    }
}

/// A hand-over with no marker in flight (the task already stands with
/// this seat): the move still carries the version this run read, and
/// the lifecycle compares it under its own lock. When the row moved
/// on, another writer took it first — stop so the route re-reads,
/// never move over it.
pub(super) fn move_nocarry(
    plan: &CarryPlan,
    tasks: &wefton_messages::task_lifecycle::TaskLifecycle,
    actor: &str,
    version: u64,
) -> Result<(), WeftonError> {
    wefton_messages::task_lifecycle::handover_task(
        tasks,
        plan.task_id,
        actor,
        plan.seat,
        Some(version),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use std::sync::Arc;

    /// One file store behind both the carry plan and the
    /// lifecycle, so a rival's move advances the same row versions
    /// our move stands on.
    #[derive(Default)]
    struct RaceAudit {
        events: std::sync::Mutex<Vec<String>>,
    }

    impl wefton_state_ports::audit::AuditPort for RaceAudit {
        fn read_tail(
            &self,
            _limit: usize,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }

        fn read_since(
            &self,
            _after_seq: u64,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
            Ok(Vec::new())
        }

        fn append(
            &self,
            event: &wefton_state_ports::audit::SanitizedAuditEvent,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
            let seq = {
                let mut events = self.events.lock().expect("audit");
                events.push(format!("{event:?}"));
                events.len() as u64
            };
            Ok(wefton_state_ports::audit::AuditRecord {
                seq,
                ts: std::time::SystemTime::UNIX_EPOCH,
                actor: String::new(),
                action: String::new(),
                scope: JsonValue::Null,
                correlation_id: JsonValue::Null,
                data: JsonValue::Null,
                prev_hash: String::new(),
                hash: String::new(),
                raw: JsonValue::Null,
            })
        }

        fn verify(
            &self,
            _options: &wefton_state_ports::audit::AuditVerifyOptions,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "audit verify is not available here".into(),
                details: Default::default(),
            })
        }

        fn archive(
            &self,
            _request: &wefton_state_ports::audit::AuditArchiveRequest,
            _on_read: &mut dyn FnMut(u64),
        ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "audit archive is not available here".into(),
                details: Default::default(),
            })
        }
    }

    struct RaceState {
        store: wefton_storage::st_store::FileStore,
        audit: RaceAudit,
        filesystem: wefton_testkit::filesystem::FakeFilesystemPort,
        credentials: wefton_testkit::credentials::FakeCredentialPort,
    }

    impl wefton_state_ports::store::StatePorts for RaceState {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.audit
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.filesystem
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            &self.credentials
        }

        fn project_store(
            &self,
            _project: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(&self.store)
        }
    }

    /// The registry's base: the machine store for `projects`,
    /// the project store for seats.
    struct RaceBase {
        machine: Arc<RaceState>,
        project: Arc<RaceState>,
    }

    impl wefton_state_ports::store::StatePorts for RaceBase {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            &self.machine.store
        }

        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            &self.machine.audit
        }

        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            &self.machine.filesystem
        }

        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            &self.machine.credentials
        }

        fn project_store(
            &self,
            _project: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            Ok(&self.project.store)
        }
    }

    fn race_agent(project: &str) -> BTreeMap<String, JsonValue> {
        BTreeMap::from([
            ("projectId".to_string(), JsonValue::String(project.into())),
            ("role".to_string(), JsonValue::String("worker".into())),
            ("name".to_string(), JsonValue::String("worker".into())),
            ("status".to_string(), JsonValue::String("IDLE".into())),
            (
                "runtimePluginId".to_string(),
                JsonValue::String("openai.codex".into()),
            ),
            (
                "modelId".to_string(),
                JsonValue::String("gpt-5.6-sol".into()),
            ),
            ("effort".to_string(), JsonValue::String("high".into())),
            (
                "createdAt".to_string(),
                JsonValue::String("2026-01-01T00:00:00.000Z".into()),
            ),
            (
                "modelSelection".to_string(),
                JsonValue::Object(BTreeMap::from([
                    ("model".to_string(), JsonValue::String("explicit".into())),
                    ("effort".to_string(), JsonValue::String("explicit".into())),
                ])),
            ),
        ])
    }

    /// The rival completes its hand-over move between our decision
    /// and the lifecycle's lock: our move ends with the clash and the
    /// row stays exactly the rival's. Without the version inside the
    /// lock the move reloads the rival's row and takes the task back.
    #[test]
    fn move_clashes_under_the_lock_when_a_rival_completed_first() {
        use std::sync::Mutex;
        use wefton_state_ports::store::InsertRecord;
        let dir = tempfile::tempdir().expect("tempdir");
        let open = |path: std::path::PathBuf| {
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: path,
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            })
        };
        std::fs::create_dir_all(dir.path().join("projects").join("p1").join("locks"))
            .expect("locks dir");
        let state = Arc::new(RaceState {
            store: open(dir.path().join("projects").join("p1")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        let root = Arc::new(RaceState {
            store: open(dir.path().join("machine")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        for seat in ["w1", "w2", "w3"] {
            state
                .store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: seat.into(),
                        fields: race_agent("project_test"),
                    },
                )
                .expect("seat row");
        }
        let found = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some("a".repeat(40)),
            unfinished: None,
            branch: "wefton/p/w2".to_string(),
            prev_base: None,
            prev_head: None,
            prev_ref: None,
            old_head: None,
            old_folder: "/old".to_string(),
            new_folder: "/new".to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: String::new(),
            prev: None,
        };
        state
            .store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([
                        (
                            "projectId".to_string(),
                            JsonValue::String("project_test".into()),
                        ),
                        (
                            "creator".to_string(),
                            JsonValue::String("human:test".into()),
                        ),
                        (
                            "description".to_string(),
                            JsonValue::String("carry the half work".into()),
                        ),
                        (
                            "acceptanceCriteria".to_string(),
                            JsonValue::Array(vec![JsonValue::String("whole".into())]),
                        ),
                        ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                        ("assignee".to_string(), JsonValue::String("w1".into())),
                        (CARRIED_FIELD.to_string(), found.value("w2")),
                    ]),
                },
            )
            .expect("task row");
        root.store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_test".into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let registry_base: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(RaceBase {
            machine: root.clone(),
            project: state.clone(),
        });
        let clock = Arc::new(wefton_process::clock::NativeClock);
        let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
            registry_base,
            clock.clone(),
        ));
        let review = Arc::new(wefton_feature_ports::compose::service_handles(
            &wefton_feature_ports::compose::service_graph(1).expect("graph"),
        ));
        let root_base: Arc<dyn wefton_state_ports::store::StatePorts> = root.clone();
        let tasks = wefton_messages::task_lifecycle::task_lifecycle(base, agents, review, clock)
            .with_report_root(root_base);
        let plan = CarryPlan {
            store: &state.store,
            root_store: &state.store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        let ours = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row")
            .version;
        let rival_row: Arc<Mutex<Option<wefton_state_ports::store::StoredRecord>>> =
            Arc::new(Mutex::new(None));
        let rival_tasks = tasks.clone();
        let rival_state = state.clone();
        let rival_row_write = rival_row.clone();
        arm_move_stop(move || {
            wefton_messages::task_lifecycle::handover_task(
                &rival_tasks,
                "task_test",
                "human:test",
                "w3",
                None,
            )
            .expect("the rival completes its move");
            let row = rival_state
                .store
                .get("tasks", "task_test")
                .expect("get")
                .expect("row");
            *rival_row_write.lock().expect("stash") = Some(row);
        });
        let error = move_task(&plan, &tasks, "human:test", &found, false, ours)
            .expect_err("stale move clashes");
        assert!(is_clash(&error), "{error:?}");
        let rival = rival_row.lock().expect("stash").clone().expect("rival ran");
        assert_eq!(
            rival.fields.get("assignee"),
            Some(&JsonValue::String("w3".into()))
        );
        let now = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row");
        assert_eq!(
            now, rival,
            "our refused move changed nothing of the rival's row"
        );
    }

    /// A same-seat `--without-work` finish lands between our move's
    /// commit and return: the move still returns the version IT
    /// wrote, so our post-move write clashes and the rival's skipped
    /// record and restored branch stand. With a post-commit
    /// read-back the move would adopt the rival's version and
    /// overwrite the skip with a carried record the branch does not
    /// hold.
    #[test]
    fn move_returns_its_own_version_when_a_same_seat_skip_lands_after_the_commit() {
        use std::sync::Mutex;
        use wefton_state_ports::store::InsertRecord;
        let dir = tempfile::tempdir().expect("tempdir");
        let open = |path: std::path::PathBuf| {
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: path,
                lock_timeout: std::time::Duration::from_secs(10),
                max_cache_bytes: 0,
            })
        };
        std::fs::create_dir_all(dir.path().join("projects").join("p1").join("locks"))
            .expect("locks dir");
        let state = Arc::new(RaceState {
            store: open(dir.path().join("projects").join("p1")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        let root = Arc::new(RaceState {
            store: open(dir.path().join("machine")),
            audit: RaceAudit::default(),
            filesystem: wefton_testkit::filesystem::FakeFilesystemPort::new(),
            credentials: wefton_testkit::credentials::FakeCredentialPort::new(),
        });
        // The new seat's folder: the base the seat stood on, with the
        // carried commit on top. The rival's restore puts it back.
        let seats = dir.path().join("seats");
        let old_folder = seats.join("old");
        let new_folder = seats.join("new");
        for folder in [&old_folder, &new_folder] {
            std::fs::create_dir_all(folder).expect("seat dir");
            said(folder, &["init", "-q"]);
        }
        std::fs::write(new_folder.join("base.txt"), "base\n").expect("write");
        said(&new_folder, &["add", "base.txt"]);
        said(&new_folder, &["commit", "-qm", "base"]);
        let prev_head = said(&new_folder, &["rev-parse", "HEAD"]);
        std::fs::write(new_folder.join("carried.txt"), "carried\n").expect("write");
        said(&new_folder, &["add", "carried.txt"]);
        said(&new_folder, &["commit", "-qm", "carried"]);
        let carried = said(&new_folder, &["rev-parse", "HEAD"]);
        assert_ne!(prev_head, carried, "the restore has work to do");
        std::fs::write(old_folder.join("work.txt"), "half work\n").expect("write");
        said(&old_folder, &["add", "work.txt"]);
        said(&old_folder, &["commit", "-qm", "half work"]);
        for (seat, folder) in [("w1", &old_folder), ("w2", &new_folder)] {
            let mut fields = race_agent("project_test");
            fields.insert(
                "worktree".to_string(),
                JsonValue::String(folder.to_str().expect("utf8").to_string()),
            );
            state
                .store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: seat.into(),
                        fields,
                    },
                )
                .expect("seat row");
        }
        let found = Pending {
            from: "w1".to_string(),
            to: "w2".to_string(),
            kind: "carry".to_string(),
            step: "branch".to_string(),
            carried: Some(carried),
            unfinished: None,
            branch: "wefton/carry-r7".to_string(),
            prev_base: None,
            prev_head: Some(prev_head.clone()),
            prev_ref: None,
            old_head: None,
            old_folder: old_folder.to_str().expect("utf8").to_string(),
            new_folder: new_folder.to_str().expect("utf8").to_string(),
            files: 0,
            skipped: 0,
            ignored_names: Vec::new(),
            ignored_total: 0,
            ignored_capped: false,
            secret_names: Vec::new(),
            secret_total: 0,
            state_note: String::new(),
            word: String::new(),
            prev: None,
        };
        state
            .store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([
                        (
                            "projectId".to_string(),
                            JsonValue::String("project_test".into()),
                        ),
                        (
                            "creator".to_string(),
                            JsonValue::String("human:test".into()),
                        ),
                        (
                            "description".to_string(),
                            JsonValue::String("carry the half work".into()),
                        ),
                        (
                            "acceptanceCriteria".to_string(),
                            JsonValue::Array(vec![JsonValue::String("whole".into())]),
                        ),
                        ("state".to_string(), JsonValue::String("ASSIGNED".into())),
                        ("assignee".to_string(), JsonValue::String("w1".into())),
                        (CARRIED_FIELD.to_string(), found.value("w2")),
                    ]),
                },
            )
            .expect("task row");
        root.store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_test".into(),
                    fields: BTreeMap::new(),
                },
            )
            .expect("project row");
        let base: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let registry_base: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(RaceBase {
            machine: root.clone(),
            project: state.clone(),
        });
        let clock = Arc::new(wefton_process::clock::NativeClock);
        let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
            registry_base,
            clock.clone(),
        ));
        let review = Arc::new(wefton_feature_ports::compose::service_handles(
            &wefton_feature_ports::compose::service_graph(1).expect("graph"),
        ));
        let root_base: Arc<dyn wefton_state_ports::store::StatePorts> = root.clone();
        let tasks = wefton_messages::task_lifecycle::task_lifecycle(base, agents, review, clock)
            .with_report_root(root_base);
        let plan = CarryPlan {
            store: &state.store,
            root_store: &root.store,
            project: "project_test",
            task_id: "task_test",
            seat: "w2",
            without_work: false,
        };
        let ours = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row")
            .version;
        let rival_row: Arc<Mutex<Option<wefton_state_ports::store::StoredRecord>>> =
            Arc::new(Mutex::new(None));
        let hook_state = state.clone();
        let hook_root = root.clone();
        let rival_found = found.clone();
        let rival_row_write = rival_row.clone();
        wefton_messages::task_lifecycle::arm_post_move_commit_stop(move || {
            // The second run of the same seat, finishing with
            // --without-work: its move already landed (ours, under
            // way), so it restores the branch and records the skip.
            let rival_at = hook_state
                .store
                .get("tasks", "task_test")
                .expect("get")
                .expect("row")
                .version;
            let rival_plan = CarryPlan {
                store: &hook_state.store,
                root_store: &hook_root.store,
                project: "project_test",
                task_id: "task_test",
                seat: "w2",
                without_work: true,
            };
            resume_finished(&rival_plan, &rival_found, rival_at)
                .expect("the same-seat --without-work run finishes");
            let row = hook_state
                .store
                .get("tasks", "task_test")
                .expect("get")
                .expect("row");
            *rival_row_write.lock().expect("stash") = Some(row);
        });
        let moved =
            move_task(&plan, &tasks, "human:test", &found, true, ours).expect("our move lands");
        assert_eq!(
            moved,
            ours + 1,
            "the move returns the version it wrote, not the rival's"
        );
        // Our post-move write stands on the move's own version: the
        // rival took the row first, so it clashes and writes nothing.
        let error = match restore_base(&plan, &found, moved) {
            Ok(version) => write_final(
                &plan,
                final_carried_from_pending(&plan, &found).expect("carried value"),
                version,
            )
            .expect_err("the stale post-move write clashes"),
            Err(error) => error,
        };
        assert!(is_clash(&error), "{error:?}");
        let rival = rival_row.lock().expect("stash").clone().expect("rival ran");
        let now = state
            .store
            .get("tasks", "task_test")
            .expect("get")
            .expect("row");
        assert_eq!(
            now, rival,
            "our refused post-move write changed nothing of the rival's row"
        );
        let skipped = matches!(
            now.fields.get(CARRIED_FIELD),
            Some(JsonValue::Object(record)) if record.get("state") == Some(&JsonValue::String("skipped".into()))
        );
        assert!(skipped, "the record is the rival's skip, not our carry");
        assert_eq!(
            said(&new_folder, &["rev-parse", "HEAD"]),
            prev_head,
            "the branch stands restored, agreeing with the skipped record"
        );
    }
}

use super::*;
impl ProcessPort for Rig {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(fixture_error())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let mut m = self.0.lock().unwrap();
        if m.process_failure {
            return Err(fixture_error());
        }
        m.calls
            .push((_request.command.clone(), _request.argv.clone()));
        assert_eq!(_request.deadline.remaining_ms, 5000);
        let path = PathBuf::from(&_request.argv[1]);
        let op = _request.argv[2].as_str();
        let output = if op == "status" {
            if m.dirty.contains(&path) {
                " M uncommitted.txt\n".to_string()
            } else {
                String::new()
            }
        } else if op == "rev-parse" {
            "0123456789abcdef0123456789abcdef01234567\n".to_string()
        } else if op == "branch" {
            if _request.argv.get(3).is_some_and(|arg| arg == "-r") {
                if m.lose_on_branch {
                    "origin/main".into()
                } else {
                    String::new()
                }
            } else if _request
                .argv
                .get(3)
                .is_some_and(|arg| arg == "--show-current")
            {
                m.lost = m.lose_on_branch;
                m.branches.get(&path).cloned().unwrap_or_default()
            } else {
                let name = _request.argv.get(4);
                m.branches.retain(|_, branch| Some(&*branch) != name);
                String::new()
            }
        } else if op == "worktree" {
            let target = PathBuf::from(_request.argv.last().unwrap());
            let target = target
                .strip_prefix("/fixture/data")
                .unwrap_or(&target)
                .to_path_buf();
            m.log.push(format!("delete:{}", target.display()));
            Rig::erase(&mut m, &target);
            String::new()
        } else {
            panic!("unexpected git operation")
        };
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(Cursor::new(Vec::new())),
            stdout: Box::new(Cursor::new(output.into_bytes())),
            stderr: Box::new(Cursor::new(b"fixture stderr".to_vec())),
        })
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fixture_error())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(fixture_error())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(TreeCloseResult {
            interface_revision: _request.interface_revision.clone(),
            schema_version: _request.schema_version,
            request_id: _request.request_id.clone(),
            scope: _request.scope.clone(),
            reason_code: "fixture".into(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: _request.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

impl AgentService for Rig {
    fn roster(&self, _project_id: &str) -> Result<Vec<AgentRosterEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Err(fixture_error())
    }
    fn admitted_work(&self, _project_id: &str) -> Result<Vec<AdmittedWorkSummary>, WeftonError> {
        Err(fixture_error())
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Err(fixture_error())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn wait_agent_lock(
        &self,
        _request: &AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        assert_eq!(_wait, Duration::ZERO);
        assert_eq!(_request.project_id, "p");
        let mut m = self.0.lock().unwrap();
        if let Some(hook) = m.on_lock.take() {
            hook(&mut m)
        }
        if m.deny_lock {
            return Err(fixture_error());
        }
        m.log.push(format!("lock:{}", _request.agent_id));
        Ok(Box::new(Lock {
            rig: self.clone(),
            id: _request.agent_id.clone(),
        }))
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(fixture_error())
    }
    fn list_agent_rows(
        &self,
        project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .records
            .get("agents")
            .into_iter()
            .flatten()
            .filter(|row| row.fields.get("projectId") == Some(&string(project_id)))
            .map(|row| {
                let mut fields = row.fields.clone();
                fields.insert("id".into(), string(&row.id));
                JsonValue::Object(fields)
            })
            .collect())
    }
    fn spawn_agent(
        &self,
        _request: &SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn retire_agent(
        &self,
        _request: &RetireRequest,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(fixture_error())
    }
}

impl AgentLockHandle for Lock {
    fn path(&self) -> std::path::PathBuf {
        PathBuf::from("fixture-lock")
    }
    fn token(&self) -> String {
        "fixture-token".into()
    }
    fn lost(&self) -> bool {
        self.rig.0.lock().unwrap().lost
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push(format!("release:{}", self.id));
        Ok(())
    }
}

pub(super) struct RetentionBarrier(pub(super) Rig);
impl AdvisoryLock for RetentionBarrier {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let mut m = self.0.0.lock().unwrap();
        if let Some(hook) = m.after_barrier.take() {
            hook(&mut m)
        }
        Ok(())
    }
}

use super::*;
impl StatePorts for Rig {
    fn store(&self) -> &dyn StorePort {
        self
    }
    fn audit(&self) -> &dyn AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
}

impl wefton_state_ports::credentials::CredentialPort for Rig {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        Err(fixture_error())
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fixture_error())
    }
}

impl AuditPort for Rig {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let event = sanitized_audit_event_value(_event).clone();
        self.0.lock().unwrap().events.push(event.clone());
        let JsonValue::Object(fields) = event else {
            panic!("audit event must be an object")
        };
        let text = |key: &str| match fields.get(key) {
            Some(JsonValue::String(s)) => s.clone(),
            _ => String::new(),
        };
        Ok(AuditRecord {
            seq: 1,
            ts: UNIX_EPOCH,
            actor: text("actor"),
            action: text("action"),
            scope: fields["scope"].clone(),
            correlation_id: fields["correlationId"].clone(),
            data: fields["data"].clone(),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(fixture_error())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(fixture_error())
    }
}

impl FilesystemPort for Rig {
    fn entry_stat_with_len(&self, path: &Path) -> Result<(EntryStat, u64), WeftonError> {
        let m = self.0.lock().unwrap();
        let bytes = m.files.get(path).ok_or_else(fixture_error)?;
        Ok((
            EntryStat {
                link_count: 1,
                modified: UNIX_EPOCH,
            },
            bytes.len() as u64,
        ))
    }
    fn entry_stat(&self, _path: &std::path::Path) -> Result<EntryStat, WeftonError> {
        Err(fixture_error())
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        if _path.as_os_str().is_empty() {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "empty path".into(),
                details: BTreeMap::new(),
            });
        }
        let m = self.0.lock().unwrap();
        let path = m.links.get(_path).map(PathBuf::as_path).unwrap_or(_path);
        let mut resolved = PathBuf::from("/fixture/data");
        if path.is_absolute() {
            resolved = PathBuf::new();
        }
        for component in path.components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    resolved.pop();
                }
                other => resolved.push(other.as_os_str()),
            }
        }
        Ok(resolved)
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(self.0.lock().unwrap().directories.contains(_path))
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let m = self.0.lock().unwrap();
        if m.links.contains_key(_path) {
            return Err(fixture_error());
        }
        let kind = if m.directories.contains(_path) {
            EntryKind::Directory
        } else if m.files.contains_key(_path) {
            EntryKind::File
        } else {
            return Err(fixture_error());
        };
        Ok(Box::new(Pin(identity(kind))))
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(Boundary {
            rig: self.clone(),
            root: _request.registered_source.clone(),
        }))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<DisposableCopy, WeftonError> {
        Err(fixture_error())
    }
    fn disk_space(&self, _path: &std::path::Path) -> Result<(u64, u64), WeftonError> {
        Err(fixture_error())
    }
}

impl PinnedEntry for Pin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.0.clone())
    }
    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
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
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        Err(fixture_error())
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
        false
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

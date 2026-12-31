use super::*;
impl FilesystemBoundary for Boundary {
    fn identity(&self) -> EntryIdentity {
        identity(EntryKind::Directory)
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn stat(&self, _relative: &std::path::Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let m = self.rig.0.lock().unwrap();
        let path = self.root.join(_relative);
        if m.links.contains_key(&path) {
            return Err(fixture_error());
        }
        Ok(if m.directories.contains(&path) {
            let mut entry = identity(EntryKind::Directory);
            if m.identity_changed {
                entry.inode = 2;
            }
            Some(entry)
        } else if m.files.contains_key(&path) {
            let mut entry = identity(EntryKind::File);
            if m.retention_changed && path.ends_with("run.log") {
                entry.inode = 2;
            }
            Some(entry)
        } else {
            None
        })
    }
    fn list(&self, _relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        self.rig.0.lock().unwrap().listings += 1;
        let m = self.rig.0.lock().unwrap();
        let path = self.root.join(_relative);
        let mut names = BTreeSet::new();
        for entry in m
            .directories
            .iter()
            .chain(m.files.keys())
            .chain(m.links.keys())
        {
            if entry.parent() == Some(path.as_path())
                && let Some(name) = entry.file_name()
            {
                names.insert(PathBuf::from(name));
            }
        }
        Ok(names.into_iter().collect())
    }
    fn list_entries(&self, _relative: &std::path::Path) -> Result<Vec<ListedEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn list_entries_bounded(
        &self,
        relative: &Path,
        max_entries: usize,
        max_name_bytes: usize,
    ) -> Result<Vec<ListedEntry>, WeftonError> {
        use wefton_state_ports::filesystem::ListedKind;
        let names = self.list(relative)?;
        let size: usize = names
            .iter()
            .map(|name| name.as_os_str().as_encoded_bytes().len())
            .sum();
        if names.len() > max_entries || size > max_name_bytes {
            return Err(fixture_error());
        }
        names
            .into_iter()
            .map(|name| {
                let kind = match self.stat(&relative.join(&name))? {
                    Some(identity) if identity.kind == EntryKind::Directory => {
                        ListedKind::Directory
                    }
                    Some(identity) if identity.kind == EntryKind::File => ListedKind::File,
                    _ => ListedKind::Other,
                };
                Ok(ListedEntry { name, kind })
            })
            .collect()
    }
    fn read(&self, _relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        self.rig.0.lock().unwrap().unbounded_reads += 1;
        self.rig
            .0
            .lock()
            .unwrap()
            .files
            .get(&self.root.join(_relative))
            .cloned()
            .ok_or_else(fixture_error)
    }
    fn read_bounded(&self, relative: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        let mut m = self.rig.0.lock().unwrap();
        m.sidecar_budget += max_bytes;
        let bytes = m
            .files
            .get(&self.root.join(relative))
            .ok_or_else(fixture_error)?;
        Ok(bytes[..bytes.len().min(max_bytes)].to_vec())
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, WeftonError> {
        Ok(self
            .rig
            .0
            .lock()
            .unwrap()
            .links
            .get(&self.root.join(_relative))
            .cloned())
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn remove_link(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn remove_tree(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn remove_tree_expect(
        &self,
        _relative: &std::path::Path,
        _expected: &EntryIdentity,
    ) -> Result<bool, WeftonError> {
        assert_eq!(_expected, &identity(EntryKind::Directory));
        let mut m = self.rig.0.lock().unwrap();
        let mut current = identity(EntryKind::Directory);
        if m.identity_changed {
            current.inode = 2;
        }
        if _expected != &current {
            return Ok(false);
        }
        let path = self.root.join(_relative);
        m.log.push(format!("delete:{}", path.display()));
        let existed = m.directories.contains(&path);
        Rig::erase(&mut m, &path);
        Ok(existed)
    }
    fn acquire_owned(
        &self,
        relative: &std::path::Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        if !self.rig.0.lock().unwrap().retention_owned {
            return Err(fixture_error());
        }
        Ok(Box::new(RetentionOwned {
            rig: self.rig.clone(),
            path: self.root.join(relative),
        }))
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.rig.0.lock().unwrap().faults.open -= 1;
        Ok(())
    }
}

struct RetentionOwned {
    rig: Rig,
    path: PathBuf,
}
impl RenameDestination for RetentionOwned {}
impl OwnedEntry for RetentionOwned {
    fn file_metadata(&self) -> Result<(std::time::SystemTime, u64), WeftonError> {
        let m = self.rig.0.lock().unwrap();
        Ok((
            UNIX_EPOCH,
            m.files.get(&self.path).ok_or_else(fixture_error)?.len() as u64,
        ))
    }
    fn identity(&self) -> EntryIdentity {
        identity(EntryKind::File)
    }
    fn write(&mut self, _: &[u8], _: u32) -> Result<(), WeftonError> {
        Err(fixture_error())
    }
    fn rename(&mut self, _: &mut dyn RenameDestination) -> Result<(), WeftonError> {
        Err(fixture_error())
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let mut memory = self.rig.0.lock().unwrap();
        if memory.retention_crash {
            return Err(fixture_error());
        }
        memory.files.remove(&self.path);
        memory.log.push("removed".into());
        Ok(())
    }
}

impl PinnedEntry for Pin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.0.clone())
    }
    fn check(&self) -> Result<(), WeftonError> {
        let faults = &self.1.0.lock().unwrap().faults;
        if faults.recheck && faults.open > 0 {
            return Err(r15::recheck_error());
        }
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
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
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| {
                let JsonValue::Object(fields) = event else {
                    return None;
                };
                let seq = index as u64 + 1;
                if seq <= after_seq {
                    return None;
                }
                let (Some(JsonValue::String(actor)), Some(JsonValue::String(action))) =
                    (fields.get("actor"), fields.get("action"))
                else {
                    return None;
                };
                Some(AuditRecord {
                    seq,
                    ts: UNIX_EPOCH,
                    actor: actor.clone(),
                    action: action.clone(),
                    scope: fields["scope"].clone(),
                    correlation_id: fields["correlationId"].clone(),
                    data: fields["data"].clone(),
                    prev_hash: String::new(),
                    hash: String::new(),
                    raw: event.clone(),
                })
            })
            .collect())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        if self.0.lock().unwrap().audit_failure {
            return Err(fixture_error());
        }
        let event = sanitized_audit_event_value(_event).clone();
        if self.0.lock().unwrap().fail_outcome
            && matches!(&event, JsonValue::Object(fields) if fields.get("action") == Some(&string("cleanup.outcome")))
        {
            return Err(fixture_error());
        }
        if matches!(&event, JsonValue::Object(fields) if fields.get("action") == Some(&string("cleanup.intent")))
        {
            let mut memory = self.0.lock().unwrap();
            memory.identity_changed = memory.changed_on_intent;
            memory.lost = memory.lose_on_intent;
        }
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

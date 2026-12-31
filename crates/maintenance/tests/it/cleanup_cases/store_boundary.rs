use super::*;
impl StorePort for Rig {
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        unreachable!("commit_audited: not used by this unit")
    }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let mut m = self.0.lock().unwrap();
        m.reads += 1;
        m.log.push(format!("read:{_id}"));
        if m.reactivate
            && _collection == "agents"
            && let Some(rows) = m.records.get_mut("agents")
        {
            for row in rows {
                if row.id == _id {
                    row.fields.insert("status".into(), string("BUSY"));
                }
            }
        }
        Ok(m.records
            .get(_collection)
            .and_then(|rows| rows.iter().find(|r| r.id == _id))
            .cloned())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let mut m = self.0.lock().unwrap();
        m.reads += 1;
        Ok(m.records
            .get(_collection)
            .into_iter()
            .flatten()
            .filter(|r| _predicate(r))
            .cloned()
            .collect())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.0.lock().unwrap().writes += 1;
        Err(fixture_error())
    }
}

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
            Some(identity(EntryKind::Directory))
        } else if m.files.contains_key(&path) {
            Some(identity(EntryKind::File))
        } else {
            None
        })
    }
    fn list(&self, _relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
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
    fn read(&self, _relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .files
            .get(&self.root.join(_relative))
            .cloned()
            .ok_or_else(fixture_error)
    }
    fn read_bounded(
        &self,
        _relative: &std::path::Path,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, WeftonError> {
        Err(fixture_error())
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
        let path = self.root.join(_relative);
        m.log.push(format!("delete:{}", path.display()));
        let existed = m.directories.contains(&path);
        Rig::erase(&mut m, &path);
        Ok(existed)
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.rig
            .0
            .lock()
            .unwrap()
            .log
            .push("filesystem_mutation_attempt".into());
        Err(fixture_error())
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
        Ok(())
    }
}

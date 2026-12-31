use super::*;

impl FilesystemPort for Rig {
    fn entry_stat(&self, path: &std::path::Path) -> Result<EntryStat, WeftonError> {
        if self.0.lock().unwrap().metadata_error {
            return Err(fixture_error());
        }
        if self.0.lock().unwrap().files.contains_key(path) {
            Ok(EntryStat {
                link_count: 1,
                modified: UNIX_EPOCH,
            })
        } else {
            Err(fixture_error())
        }
    }
    fn entry_stat_with_len(&self, path: &std::path::Path) -> Result<(EntryStat, u64), WeftonError> {
        if self.0.lock().unwrap().metadata_error {
            return Err(fixture_error());
        }
        let m = self.0.lock().unwrap();
        if let Some(bytes) = m.files.get(path) {
            Ok((
                EntryStat {
                    link_count: 1,
                    modified: if m.fresh_report && path.ends_with("victim.md") {
                        UNIX_EPOCH + Duration::from_secs(99 * 86_400)
                    } else {
                        UNIX_EPOCH
                    },
                },
                bytes.len() as u64,
            ))
        } else {
            Err(fixture_error())
        }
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
        Ok(Box::new(Pin(identity(kind), self.clone())))
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        self.0.lock().unwrap().faults.open += 1;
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

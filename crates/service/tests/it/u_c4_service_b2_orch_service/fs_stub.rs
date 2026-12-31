use super::*;

impl FilesystemPort for FakeStatePorts {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Ok(wefton_state_ports::filesystem::EntryStat {
            link_count: 1,
            modified: std::time::UNIX_EPOCH,
        })
    }

    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        Ok(path.to_path_buf())
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.fs_checked.push(path.to_path_buf());
        Ok(Box::new(FakePinned {
            identity: default_identity(),
        }))
    }

    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(FakeBoundary {
            shared: self.shared.clone(),
        }))
    }
}

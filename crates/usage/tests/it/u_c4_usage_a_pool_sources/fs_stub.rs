use super::*;

impl FilesystemPort for MemFs {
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
    fn entry_stat(&self, _: &std::path::Path) -> Result<EntryStat, WeftonError> {
        Err(err_unsupported())
    }

    fn real_path(&self, _: &std::path::Path) -> Result<PathBuf, WeftonError> {
        Err(err_unsupported())
    }

    fn readable_dir(&self, _: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        _: &std::path::Path,
        _: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Ok(Box::new(MemPin))
    }

    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(err_unsupported())
    }
}

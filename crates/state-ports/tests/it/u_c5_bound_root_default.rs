use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};

struct OldFake;
impl FilesystemPort for OldFake {
    fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
        panic!("unexpected old method")
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        panic!("unexpected old method")
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        panic!("unexpected old method")
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        panic!("unexpected old method")
    }
    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        panic!("unexpected old method")
    }
    fn allocate_disposable_copy(
        &self,
        _: &AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<DisposableCopy, WeftonError> {
        panic!("unexpected old method")
    }
}

#[test]
fn old_fake_refuses_without_calling_other_methods() {
    let old: &dyn FilesystemPort = &OldFake;
    assert_eq!(
        old.bound_data_root(),
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "bound data root identity is unavailable".to_string(),
            details: Default::default()
        })
    );
}

use std::path::Path;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, CredentialFileMetadata, DisposableCopy, EntryStat, FilesystemBoundary,
    FilesystemPort, PinnedEntry,
};
type Res<T> = Result<T, WeftonError>;

pub struct ReadableDirFs(pub wefton_host_state::fs_boundary::HostFilesystemAdapter);
impl FilesystemPort for ReadableDirFs {
    fn credential_file_metadata(&self, path: &Path) -> Res<CredentialFileMetadata> {
        self.0.credential_file_metadata(path)
    }
    fn entry_stat(&self, path: &Path) -> Res<EntryStat> {
        self.0.entry_stat(path)
    }
    fn bound_data_root(&self) -> Res<std::path::PathBuf> {
        self.0.bound_data_root()
    }
    fn real_path(&self, path: &Path) -> Res<std::path::PathBuf> {
        self.0.real_path(path)
    }
    fn probe_path(&self, path: &Path) -> Res<Option<(std::path::PathBuf, bool)>> {
        self.0.probe_path(path)
    }
    fn readable_dir(&self, path: &Path) -> Res<bool> {
        Ok(std::fs::read_dir(path).is_ok())
    }
    fn checked_path(&self, path: &Path, allow_missing: bool) -> Res<Box<dyn PinnedEntry>> {
        self.0.checked_path(path, allow_missing)
    }
    fn acquire(&self, request: &AcquisitionRequest) -> Res<Box<dyn FilesystemBoundary>> {
        self.0.acquire(request)
    }
    fn allocate_disposable_copy(
        &self,
        source: &AcquisitionRequest,
        cwd: &Path,
        parent: &Path,
    ) -> Res<DisposableCopy> {
        self.0.allocate_disposable_copy(source, cwd, parent)
    }
    fn disk_space(&self, path: &Path) -> Res<(u64, u64)> {
        self.0.disk_space(path)
    }
}

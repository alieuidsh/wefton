use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
};

pub(crate) fn sample_scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "user-1".into(),
        data_dir_identity: "data-1".into(),
        project_id: None,
    }
}

pub(crate) struct FakePinned;

impl PinnedEntry for FakePinned {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        })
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

pub(crate) struct FakeOwned;

impl wefton_state_ports::filesystem::RenameDestination for FakeOwned {}

impl OwnedEntry for FakeOwned {
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: 1,
            inode: 2,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }
    fn write(&mut self, _bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        Ok(())
    }
    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) struct FakeBoundary {
    pub(crate) root: PathBuf,
    pub(crate) created: Arc<Mutex<Vec<PathBuf>>>,
}

impl FilesystemBoundary for FakeBoundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: 1,
            inode: 1,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Ok(Box::new(FakePinned))
    }
    fn stat(&self, _relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        Ok(None)
    }
    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Ok(Vec::new())
    }
    fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
        Ok(Vec::new())
    }
    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Ok(Box::new(FakeOwned))
    }
    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.created.lock().unwrap().push(self.root.join(relative));
        Ok(Box::new(FakeOwned))
    }
    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Ok(Box::new(FakeOwned))
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        unreachable!("read_link: not used by this unit")
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        unreachable!("create_symlink: not used by this unit")
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        unreachable!("remove_link: not used by this unit")
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        unreachable!("remove_tree: not used by this unit")
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(crate) use wefton_testkit::{FakeAudit, FakeCredentialPort};

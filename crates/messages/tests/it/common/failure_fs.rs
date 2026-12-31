use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, EntryStat, FilesystemBoundary, FilesystemPort,
    LeaseOptions, OwnedEntry, PinnedEntry,
};

pub(super) const DEVICE: u64 = 9;

#[derive(Default)]
pub(super) struct Model {
    pub(super) dirs: BTreeMap<PathBuf, u64>,
    pub(super) files: BTreeMap<PathBuf, Vec<u8>>,
    pub(super) next_inode: u64,
    pub(super) events: Vec<&'static str>,
    pub(super) fail_lock: bool,
    pub(super) fail_stat: bool,
}

pub(super) type Shared = Arc<Mutex<Model>>;

pub(super) fn new_model() -> Shared {
    let mut model = Model::default();
    model.dirs.insert(PathBuf::from("."), 1);
    model.next_inode = 2;
    Arc::new(Mutex::new(model))
}

struct DirPin;

impl PinnedEntry for DirPin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(EntryIdentity {
            device: DEVICE,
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

pub(super) struct Boundary {
    pub(super) model: Shared,
}

pub(super) fn full(rel: &Path) -> PathBuf {
    PathBuf::from(".").join(rel)
}

fn inode_of(model: &Model, path: &Path) -> Option<u64> {
    if model.dirs.contains_key(path) {
        return model.dirs.get(path).copied();
    }
    if model.files.contains_key(path) {
        return Some(path_to_inode(path));
    }
    None
}

fn path_to_inode(path: &Path) -> u64 {
    path.components().count() as u64 + 100
}

impl FilesystemBoundary for Boundary {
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
            device: DEVICE,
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
        Ok(Box::new(DirPin))
    }
    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let path = full(relative);
        let m = self.model.lock().expect("lock");
        if m.fail_stat {
            return Err(port_err());
        }
        Ok(inode_of(&m, &path).map(|inode| EntryIdentity {
            device: DEVICE,
            inode,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: if m.dirs.contains_key(&path) {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
        }))
    }
    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Ok(Vec::new())
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        let path = full(relative);
        let mut m = self.model.lock().expect("lock");
        m.events.push("read");
        m.files.get(&path).cloned().ok_or_else(port_err)
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = full(relative);
        let mut m = self.model.lock().expect("lock");
        m.events.push("write");
        m.files.insert(path.clone(), bytes.to_vec());
        let inode = path_to_inode(&path);
        Ok(Box::new(OwnedFile {
            model: Arc::clone(&self.model),
            path,
            inode,
        }))
    }
    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.create_directory(relative)
    }
    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = full(relative);
        let mut m = self.model.lock().expect("lock");
        let inode = m.next_inode;
        m.next_inode += 1;
        m.dirs.insert(path.clone(), inode);
        Ok(Box::new(OwnedFile {
            model: Arc::clone(&self.model),
            path,
            inode,
        }))
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(port_err())
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let path = full(relative);
        let m = self.model.lock().expect("lock");
        let Some(inode) = inode_of(&m, &path) else {
            return Err(port_err());
        };
        if expected.inode != inode {
            return Err(port_err());
        }
        Ok(Box::new(OwnedFile {
            model: Arc::clone(&self.model),
            path,
            inode,
        }))
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub(super) struct OwnedFile {
    pub(super) model: Shared,
    pub(super) path: PathBuf,
    pub(super) inode: u64,
}

impl wefton_state_ports::filesystem::RenameDestination for OwnedFile {}

impl OwnedEntry for OwnedFile {
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: DEVICE,
            inode: self.inode,
            birth_time: std::time::SystemTime::UNIX_EPOCH,
            kind: if self
                .model
                .lock()
                .expect("lock")
                .dirs
                .contains_key(&self.path)
            {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
        }
    }
    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        let mut m = self.model.lock().expect("lock");
        m.events.push("write");
        m.files.insert(self.path.clone(), bytes.to_vec());
        Ok(())
    }
    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let mut m = self.model.lock().expect("lock");
        m.files.remove(&self.path);
        m.dirs.remove(&self.path);
        Ok(())
    }
}

pub(super) struct FakeFs {
    pub(super) model: Shared,
}

impl FilesystemPort for FakeFs {
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        Ok(PathBuf::from("/bound-data"))
    }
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
    fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> {
        Err(port_err())
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(port_err())
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(port_err())
    }
    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        if path == Path::new("/bound-data") {
            Ok(Box::new(DirPin))
        } else {
            Err(port_err())
        }
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        if request.registered_source == Path::new("/bound-data") {
            Ok(Box::new(Boundary {
                model: Arc::clone(&self.model),
            }))
        } else {
            Err(port_err())
        }
    }
}

fn port_err() -> WeftonError {
    wefton_error(
        ErrorCode::Unsupported,
        "port stub",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

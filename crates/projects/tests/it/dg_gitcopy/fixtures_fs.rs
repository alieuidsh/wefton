use super::fixtures_ports::unused;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::SystemTime;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::EntryIdentity;
use wefton_state_ports::filesystem::EntryKind;
use wefton_state_ports::filesystem::FilesystemBoundary;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::filesystem::ListedEntry;
use wefton_state_ports::filesystem::ListedKind;
use wefton_state_ports::filesystem::OwnedEntry;
use wefton_state_ports::filesystem::PinnedEntry;

#[derive(Debug, Clone)]
struct MemNode {
    identity: EntryIdentity,
    bytes: Option<Vec<u8>>,
    link_to: Option<PathBuf>,
}

struct MemFsInner {
    root: PathBuf,
    nodes: HashMap<PathBuf, MemNode>,
    next_inode: u64,
}

#[derive(Clone)]
pub(crate) struct MemFs {
    inner: Arc<Mutex<MemFsInner>>,
}

impl MemFs {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            inner: Arc::new(Mutex::new(MemFsInner {
                root: root.to_owned(),
                nodes: HashMap::new(),
                next_inode: 1,
            })),
        }
    }

    fn identity_locked(inner: &mut MemFsInner, kind: EntryKind) -> EntryIdentity {
        let inode = inner.next_inode;
        inner.next_inode += 1;
        EntryIdentity {
            device: 7,
            inode,
            birth_time: SystemTime::UNIX_EPOCH,
            kind,
        }
    }

    pub(crate) fn mkdir(&self, path: &Path) -> EntryIdentity {
        let mut inner = self.inner.lock().unwrap();
        if let Some(node) = inner.nodes.get(path) {
            return node.identity.clone();
        }
        let identity = Self::identity_locked(&mut inner, EntryKind::Directory);
        inner.nodes.insert(
            path.to_owned(),
            MemNode {
                identity: identity.clone(),
                bytes: None,
                link_to: None,
            },
        );
        identity
    }

    pub(crate) fn write_file(&self, path: &Path, bytes: &[u8]) -> EntryIdentity {
        let mut inner = self.inner.lock().unwrap();
        if let Some(node) = inner.nodes.get_mut(path) {
            node.bytes = Some(bytes.to_vec());
            return node.identity.clone();
        }
        let identity = Self::identity_locked(&mut inner, EntryKind::File);
        inner.nodes.insert(
            path.to_owned(),
            MemNode {
                identity: identity.clone(),
                bytes: Some(bytes.to_vec()),
                link_to: None,
            },
        );
        identity
    }

    pub(crate) fn swap_identity(&self, path: &Path, kind: EntryKind) -> EntryIdentity {
        let mut inner = self.inner.lock().unwrap();
        let identity = Self::identity_locked(&mut inner, kind);
        let node = inner.nodes.get_mut(path).expect("fixture path exists");
        node.identity = identity.clone();
        node.link_to = Some(PathBuf::from("/elsewhere"));
        identity
    }

    pub(crate) fn remove_subtree(&self, path: &Path) {
        let mut inner = self.inner.lock().unwrap();
        let prefix = format!("{}{}", path.to_string_lossy(), std::path::MAIN_SEPARATOR);
        inner
            .nodes
            .retain(|key, _| key != path && !key.to_string_lossy().starts_with(&prefix));
    }

    pub(crate) fn present(&self, path: &Path) -> bool {
        self.inner.lock().unwrap().nodes.contains_key(path)
    }

    pub(crate) fn read_bytes(&self, path: &Path) -> Vec<u8> {
        self.inner
            .lock()
            .unwrap()
            .nodes
            .get(path)
            .and_then(|node| node.bytes.clone())
            .expect("fixture file exists")
    }

    fn lookup(&self, path: &Path) -> Option<EntryIdentity> {
        self.inner
            .lock()
            .unwrap()
            .nodes
            .get(path)
            .map(|node| node.identity.clone())
    }
}

struct MemPin {
    fs: MemFs,
    path: PathBuf,
    identity: EntryIdentity,
}

impl PinnedEntry for MemPin {
    fn identity(&self) -> Option<EntryIdentity> {
        self.fs.lookup(&self.path)
    }

    fn check(&self) -> Result<(), WeftonError> {
        if self.fs.lookup(&self.path) == Some(self.identity.clone()) {
            Ok(())
        } else {
            Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "fixture entry changed under pin".into(),
                details: BTreeMap::from([("reason".into(), JsonValue::String("EUNSAFE".into()))]),
            })
        }
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct MemOwned {
    fs: MemFs,
    path: PathBuf,
    identity: EntryIdentity,
}

impl wefton_state_ports::filesystem::RenameDestination for MemOwned {}

impl OwnedEntry for MemOwned {
    fn identity(&self) -> EntryIdentity {
        self.identity.clone()
    }

    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        self.fs.write_file(&self.path, bytes);
        Ok(())
    }

    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(unused("MemOwned::rename"))
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        self.fs.remove_subtree(&self.path);
        Ok(())
    }
}

struct MemBoundary {
    fs: MemFs,
    root: PathBuf,
}

impl MemBoundary {
    fn full(&self, relative: &Path) -> PathBuf {
        self.root.join(relative)
    }

    fn children(&self, relative: &Path) -> Vec<(PathBuf, ListedKind)> {
        let full = self.full(relative);
        let inner = self.fs.inner.lock().unwrap();
        let mut out = Vec::new();
        for (path, node) in inner.nodes.iter() {
            let Ok(suffix) = path.strip_prefix(&full) else {
                continue;
            };
            if suffix.components().count() != 1 || suffix.as_os_str().is_empty() {
                continue;
            }
            let kind = if node.link_to.is_some() {
                ListedKind::Symlink
            } else if node.bytes.is_some() {
                ListedKind::File
            } else {
                ListedKind::Directory
            };
            out.push((suffix.to_path_buf(), kind));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

impl FilesystemBoundary for MemBoundary {
    fn identity(&self) -> EntryIdentity {
        self.fs.lookup(&self.root).expect("fixture root exists")
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused("MemBoundary::lease"))
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        Ok(self.fs.lookup(&self.full(relative)))
    }

    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Err(unused("MemBoundary::list"))
    }

    fn list_entries(&self, relative: &Path) -> Result<Vec<ListedEntry>, WeftonError> {
        Ok(self
            .children(relative)
            .into_iter()
            .map(|(name, kind)| ListedEntry { name, kind })
            .collect())
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        self.fs
            .inner
            .lock()
            .unwrap()
            .nodes
            .get(&self.full(relative))
            .and_then(|node| node.bytes.clone())
            .ok_or_else(|| unused("MemBoundary::read"))
    }

    fn read_bounded(&self, relative: &Path, _max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        self.read(relative)
    }

    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.full(relative);
        let identity = self.fs.write_file(&full, bytes);
        Ok(Box::new(MemOwned {
            fs: self.fs.clone(),
            path: full,
            identity,
        }))
    }

    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let full = self.full(relative);
        let identity = self.fs.mkdir(&full);
        Ok(Box::new(MemOwned {
            fs: self.fs.clone(),
            path: full,
            identity,
        }))
    }

    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Ok(self
            .fs
            .inner
            .lock()
            .unwrap()
            .nodes
            .get(&self.full(relative))
            .and_then(|node| node.link_to.clone()))
    }

    fn create_symlink(
        &self,
        relative: &Path,
        target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        let full = self.full(relative);
        let mut inner = self.fs.inner.lock().unwrap();
        let identity = MemFs::identity_locked(&mut inner, EntryKind::File);
        inner.nodes.insert(
            full,
            MemNode {
                identity,
                bytes: None,
                link_to: Some(target.to_owned()),
            },
        );
        Ok(())
    }

    fn remove_link(&self, relative: &Path) -> Result<(), WeftonError> {
        self.fs.remove_subtree(&self.full(relative));
        Ok(())
    }

    fn remove_tree(&self, relative: &Path) -> Result<(), WeftonError> {
        self.fs.remove_subtree(&self.full(relative));
        Ok(())
    }

    fn remove_tree_expect(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
    ) -> Result<bool, WeftonError> {
        let full = self.full(relative);
        match self.fs.lookup(&full) {
            None => Ok(false),
            Some(identity) if identity == *expected => {
                self.fs.remove_subtree(&full);
                Ok(true)
            }
            Some(_) => Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "fixture identity mismatch on remove".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("identity_mismatch".into()),
                )]),
            }),
        }
    }

    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(unused("MemBoundary::acquire_owned"))
    }

    fn new_child_destination(
        &self,
        _relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        Err(unused("MemBoundary::new_child_destination"))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl FilesystemPort for MemFs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(unused("MemFs::allocate_disposable_copy"))
    }

    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let identity = self.lookup(path).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "fixture path missing".into(),
            details: BTreeMap::from([("reason".into(), JsonValue::String("not_found".into()))]),
        })?;
        Ok(Box::new(MemPin {
            fs: self.clone(),
            path: path.to_owned(),
            identity,
        }))
    }

    fn acquire(
        &self,
        request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        match self.lookup(&request.registered_source) {
            Some(identity) if identity == request.authorized_identity => {
                Ok(Box::new(MemBoundary {
                    fs: self.clone(),
                    root: request.registered_source.clone(),
                }))
            }
            _ => Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "fixture acquisition refused".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("acquire_refused".into()),
                )]),
            }),
        }
    }

    fn entry_stat(
        &self,
        path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        if self.present(path) {
            Ok(wefton_state_ports::filesystem::EntryStat {
                link_count: 1,
                modified: SystemTime::UNIX_EPOCH,
            })
        } else {
            Err(unused("MemFs::entry_stat"))
        }
    }

    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        Ok(self.inner.lock().unwrap().root.join("data"))
    }

    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(unused("MemFs::real_path"))
    }

    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        Ok(self
            .lookup(path)
            .is_some_and(|identity| identity.kind == EntryKind::Directory))
    }
}

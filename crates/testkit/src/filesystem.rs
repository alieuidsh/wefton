use crate::locks::{FakeOwnedEntry, FakePinnedEntry};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, CredentialFileMetadata, EntryIdentity, EntryKind, EntryStat,
    FilesystemBoundary, FilesystemPort, LeaseOptions, ListedEntry, ListedKind, OwnedEntry,
    PinnedEntry, RenameDestination,
};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

fn file_identity() -> EntryIdentity {
    EntryIdentity {
        device: 7,
        inode: 9,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::File,
    }
}

fn dir_identity() -> EntryIdentity {
    EntryIdentity {
        device: 7,
        inode: 7,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::Directory,
    }
}

pub struct FakeBoundary {
    files: Mutex<BTreeMap<std::path::PathBuf, Vec<u8>>>,
    dirs: Mutex<BTreeSet<std::path::PathBuf>>,
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
}

impl FakeBoundary {
    pub fn new() -> Self {
        FakeBoundary {
            files: Mutex::new(BTreeMap::new()),
            dirs: Mutex::new(BTreeSet::from([std::path::PathBuf::new()])),
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
        }
    }

    pub fn write_file(&self, relative: &std::path::Path, bytes: &[u8]) {
        self.files
            .lock()
            .expect("fake boundary")
            .insert(relative.to_path_buf(), bytes.to_vec());
    }

    pub fn read_file(&self, relative: &std::path::Path) -> Option<Vec<u8>> {
        self.files
            .lock()
            .expect("fake boundary")
            .get(relative)
            .cloned()
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake boundary") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake boundary") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake boundary"))
    }

    fn note(&self, line: String) {
        self.seen.lock().expect("fake boundary").push(line);
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake boundary").clone()
    }
}

impl Default for FakeBoundary {
    fn default() -> Self {
        Self::new()
    }
}

impl FilesystemBoundary for FakeBoundary {
    fn identity(&self) -> EntryIdentity {
        dir_identity()
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.note("FilesystemBoundary::validate_for_launch".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(())
    }

    fn lease(
        &self,
        relative: &std::path::Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.note(format!("FilesystemBoundary::lease:{}", relative.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        let identity = if self
            .files
            .lock()
            .expect("fake boundary")
            .contains_key(relative)
        {
            file_identity()
        } else {
            dir_identity()
        };
        Ok(Box::new(FakePinnedEntry::new(identity)))
    }

    fn stat(&self, relative: &std::path::Path) -> Result<Option<EntryIdentity>, WeftonError> {
        self.note(format!("FilesystemBoundary::stat:{}", relative.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        if self
            .files
            .lock()
            .expect("fake boundary")
            .contains_key(relative)
        {
            return Ok(Some(file_identity()));
        }
        if self.dirs.lock().expect("fake boundary").contains(relative) {
            return Ok(Some(dir_identity()));
        }
        Ok(None)
    }

    fn list(&self, relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        self.note(format!("FilesystemBoundary::list:{}", relative.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        let mut out: BTreeSet<std::path::PathBuf> = BTreeSet::new();
        for path in self.files.lock().expect("fake boundary").keys() {
            if let Ok(rest) = path.strip_prefix(relative)
                && let Some(first) = rest.components().next()
            {
                out.insert(std::path::PathBuf::from(first.as_os_str()));
            }
        }
        Ok(out.into_iter().collect())
    }

    fn list_entries(&self, relative: &std::path::Path) -> Result<Vec<ListedEntry>, WeftonError> {
        self.note(format!(
            "FilesystemBoundary::list_entries:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(self
            .list(relative)?
            .into_iter()
            .map(|name| ListedEntry {
                kind: ListedKind::File,
                name,
            })
            .collect())
    }

    fn read(&self, relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        self.note(format!("FilesystemBoundary::read:{}", relative.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.files
            .lock()
            .expect("fake boundary")
            .get(relative)
            .cloned()
            .ok_or_else(|| unsupported("read missing file"))
    }

    fn create_file(
        &self,
        relative: &std::path::Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.note(format!(
            "FilesystemBoundary::create_file:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.write_file(relative, bytes);
        Ok(Box::new(FakeOwnedEntry::file()))
    }

    fn create_directory(
        &self,
        relative: &std::path::Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.note(format!(
            "FilesystemBoundary::create_directory:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.dirs
            .lock()
            .expect("fake boundary")
            .insert(relative.to_path_buf());
        Ok(Box::new(FakeOwnedEntry::directory()))
    }

    fn read_link(
        &self,
        relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, WeftonError> {
        self.note(format!(
            "FilesystemBoundary::read_link:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(None)
    }

    fn create_symlink(
        &self,
        relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        self.note(format!(
            "FilesystemBoundary::create_symlink:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("create_symlink"))
    }

    fn remove_link(&self, relative: &std::path::Path) -> Result<(), WeftonError> {
        self.note(format!(
            "FilesystemBoundary::remove_link:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("remove_link"))
    }

    fn remove_tree(&self, relative: &std::path::Path) -> Result<(), WeftonError> {
        self.note(format!(
            "FilesystemBoundary::remove_tree:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.files
            .lock()
            .expect("fake boundary")
            .retain(|path, _| path != relative && path.strip_prefix(relative).is_err());
        Ok(())
    }

    fn acquire_owned(
        &self,
        relative: &std::path::Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.note(format!(
            "FilesystemBoundary::acquire_owned:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(Box::new(FakeOwnedEntry::file()))
    }

    fn new_child_destination(
        &self,
        relative: &std::path::Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        self.note(format!(
            "FilesystemBoundary::new_child_destination:{}",
            relative.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("new_child_destination"))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct FakeFilesystemPort {
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
    echo_real_path: std::sync::atomic::AtomicBool,
    readable_dir: std::sync::atomic::AtomicBool,
}

impl FakeFilesystemPort {
    pub fn new() -> Self {
        FakeFilesystemPort {
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
            echo_real_path: std::sync::atomic::AtomicBool::new(true),
            readable_dir: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn set_echo_real_path(&self, echo: bool) {
        self.echo_real_path
            .store(echo, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn set_readable_dir(&self, readable: bool) {
        self.readable_dir
            .store(readable, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake fs") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake fs") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake fs"))
    }

    fn note(&self, line: String) {
        self.seen.lock().expect("fake fs").push(line);
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake fs").clone()
    }
}

impl Default for FakeFilesystemPort {
    fn default() -> Self {
        Self::new()
    }
}

impl FilesystemPort for FakeFilesystemPort {
    fn entry_stat(&self, path: &std::path::Path) -> Result<EntryStat, WeftonError> {
        self.note(format!("FilesystemPort::entry_stat:{}", path.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("entry_stat"))
    }

    fn real_path(&self, path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        self.note(format!("FilesystemPort::real_path:{}", path.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        if self
            .echo_real_path
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(path.to_path_buf());
        }
        Err(unsupported("real_path"))
    }

    fn readable_dir(&self, path: &std::path::Path) -> Result<bool, WeftonError> {
        self.note(format!("FilesystemPort::readable_dir:{}", path.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(self.readable_dir.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn checked_path(
        &self,
        path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.note(format!("FilesystemPort::checked_path:{}", path.display()));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("checked_path"))
    }

    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        self.note(format!(
            "FilesystemPort::acquire:{}",
            request.registered_source.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("acquire"))
    }

    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        self.note("FilesystemPort::allocate_disposable_copy".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn credential_file_metadata(
        &self,
        _path: &std::path::Path,
    ) -> Result<CredentialFileMetadata, WeftonError> {
        self.note("FilesystemPort::credential_file_metadata".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("credential_file_metadata"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_echoes_real_path_by_default() {
        let fs = FakeFilesystemPort::new();
        let path = std::path::Path::new("/data/x");
        assert_eq!(fs.real_path(path).unwrap(), path);
        assert!(!fs.readable_dir(path).unwrap());
        fs.set_readable_dir(true);
        assert!(fs.readable_dir(path).unwrap());
        fs.set_echo_real_path(false);
        assert!(fs.real_path(path).is_err());
        assert_eq!(
            fs.take_seen(),
            vec![
                "FilesystemPort::real_path:/data/x",
                "FilesystemPort::readable_dir:/data/x",
                "FilesystemPort::readable_dir:/data/x",
                "FilesystemPort::real_path:/data/x",
            ]
        );
    }

    #[test]
    fn boundary_reads_seeded_files() {
        let boundary = FakeBoundary::new();
        boundary.write_file(std::path::Path::new("a/b.txt"), b"data");
        assert_eq!(
            boundary.read(std::path::Path::new("a/b.txt")).unwrap(),
            b"data"
        );
        assert_eq!(
            boundary.list(std::path::Path::new("a")).unwrap(),
            vec![std::path::PathBuf::from("b.txt")]
        );
        assert!(
            boundary
                .stat(std::path::Path::new("a/b.txt"))
                .unwrap()
                .is_some()
        );
        assert!(
            boundary
                .stat(std::path::Path::new("nope"))
                .unwrap()
                .is_none()
        );
        assert!(boundary.read(std::path::Path::new("nope")).is_err());
        boundary.remove_tree(std::path::Path::new("a")).unwrap();
        assert!(boundary.read(std::path::Path::new("a/b.txt")).is_err());
    }
}

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    EntryIdentity, FilesystemBoundary, LeaseOptions, ListedEntry, ListedKind, OwnedEntry,
    PinnedEntry, RenameDestination,
};

#[derive(Default)]
struct Fake(AtomicUsize);

impl Fake {
    fn called(&self) -> ! {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected boundary call")
    }
}

impl FilesystemBoundary for Fake {
    fn identity(&self) -> EntryIdentity {
        self.called()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.called()
    }
    fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.called()
    }
    fn stat(&self, _: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        self.called()
    }
    fn list(&self, _: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.called()
    }
    fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> {
        self.called()
    }
    fn read_bounded(&self, _: &Path, _: usize) -> Result<Vec<u8>, WeftonError> {
        self.called()
    }
    fn create_file(&self, _: &Path, _: &[u8], _: u32) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.called()
    }
    fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.called()
    }
    fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, WeftonError> {
        self.called()
    }
    fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> {
        self.called()
    }
    fn remove_link(&self, _: &Path) -> Result<(), WeftonError> {
        self.called()
    }
    fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> {
        self.called()
    }
    fn remove_tree_expect(&self, _: &Path, _: &EntryIdentity) -> Result<bool, WeftonError> {
        self.called()
    }
    fn acquire_owned(
        &self,
        _: &Path,
        _: &EntryIdentity,
        _: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.called()
    }
    fn new_child_destination(&self, _: &Path) -> Result<Box<dyn RenameDestination>, WeftonError> {
        self.called()
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.called()
    }
}

#[test]
fn default_list_entries_fails_without_other_calls() {
    let fake = Fake::default();
    let boundary: &dyn FilesystemBoundary = &fake;
    let error = boundary.list_entries(Path::new("directory")).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("list_entries"));
    assert!(error.details.is_empty());
    assert_eq!(fake.0.load(Ordering::SeqCst), 0);
}

#[test]
fn listed_entries_retain_names_and_all_kinds() {
    let kinds = [
        ListedKind::File,
        ListedKind::Directory,
        ListedKind::Symlink,
        ListedKind::Other,
    ];
    for kind in kinds {
        let entry = ListedEntry {
            name: PathBuf::from("child"),
            kind: kind.clone(),
        };
        assert_eq!(entry.name, Path::new("child"));
        assert_eq!(entry.kind, kind);
    }
}

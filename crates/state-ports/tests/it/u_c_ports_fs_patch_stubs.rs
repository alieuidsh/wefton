use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
    RenameDestination,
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

fn identity() -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 2,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::File,
    }
}

fn refusal(message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

#[test]
fn file_mode_default_error() {
    let error = Fake::default()
        .file_mode(Path::new("child"), &identity())
        .unwrap_err();
    assert!(
        error == refusal("file mode unavailable", "file_mode_unavailable"),
        "file mode default refusal"
    );
}

#[test]
fn bounded_inventory_default_error() {
    let error = Fake::default()
        .list_entries_bounded(Path::new("child"), 10, 256)
        .unwrap_err();
    assert!(
        error
            == refusal(
                "bounded patch inventory unavailable",
                "patch_inventory_unavailable"
            ),
        "inventory default refusal"
    );
}

#[test]
fn file_mode_default_makes_no_calls() {
    let fake = Fake::default();
    let error = fake.file_mode(Path::new("child"), &identity()).unwrap_err();
    assert!(
        error == refusal("file mode unavailable", "file_mode_unavailable"),
        "file mode default refusal"
    );
    assert_eq!(fake.0.load(Ordering::SeqCst), 0);
}

#[test]
fn bounded_inventory_default_makes_no_calls() {
    let fake = Fake::default();
    let error = fake
        .list_entries_bounded(Path::new("child"), 10, 256)
        .unwrap_err();
    assert!(
        error
            == refusal(
                "bounded patch inventory unavailable",
                "patch_inventory_unavailable"
            ),
        "inventory default refusal"
    );
    assert_eq!(fake.0.load(Ordering::SeqCst), 0);
}

#[test]
fn bounded_inventory_quota_extremes_refuse_equally() {
    let fake = Fake::default();
    let low = fake
        .list_entries_bounded(Path::new("child"), 0, 0)
        .unwrap_err();
    let high = fake
        .list_entries_bounded(Path::new("child"), usize::MAX, usize::MAX)
        .unwrap_err();
    let expected = refusal(
        "bounded patch inventory unavailable",
        "patch_inventory_unavailable",
    );
    assert!(low == expected, "zero quotas give the default refusal");
    assert!(
        high == expected,
        "maximum quotas give the same default refusal"
    );
    assert_eq!(fake.0.load(Ordering::SeqCst), 0);
}

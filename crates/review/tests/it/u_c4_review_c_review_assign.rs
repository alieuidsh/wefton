use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::review_assign::read_focus_file;
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
};

struct Boundary {
    calls: AtomicUsize,
    bytes: Vec<u8>,
    failure: Option<ErrorCode>,
}

impl Boundary {
    fn with_bytes(bytes: Vec<u8>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            bytes,
            failure: None,
        }
    }
}
fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unavailable".to_string(),
        details: BTreeMap::new(),
    }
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        EntryIdentity {
            device: 0,
            inode: 0,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn stat(&self, _: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn list(&self, _: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn read_bounded(&self, _: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(code) = self.failure {
            return Err(WeftonError {
                code,
                message: "fixture failure".to_string(),
                details: BTreeMap::new(),
            });
        }
        if self.bytes.len() > max_bytes {
            return Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: "limit".to_string(),
                details: BTreeMap::new(),
            });
        }
        Ok(self.bytes.clone())
    }
    fn create_file(&self, _: &Path, _: &[u8], _: u32) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn remove_link(&self, _: &Path) -> Result<(), WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn acquire_owned(
        &self,
        _: &Path,
        _: &EntryIdentity,
        _: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
}

#[test]
fn focus_file_secrets_are_scrubbed() {
    let planted = "sk-ant-api03-123456789012345678901234567890";
    let boundary = Boundary::with_bytes(format!("focus {planted}").into_bytes());
    let text = read_focus_file(&boundary, Path::new("focus.txt")).unwrap();
    assert!(!text.contains(planted));
    assert!(text.starts_with("focus "));
}

#[test]
fn r17_review_assign_bom() {
    let boundary = Boundary::with_bytes("\u{feff}hello focus".as_bytes().to_vec());
    let text = read_focus_file(&boundary, Path::new("focus.txt")).expect("valid focus");
    assert_eq!(text, "hello focus");
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn r17_review_assign_focus_non_utf8() {
    let boundary = Boundary::with_bytes(vec![0xff]);
    let err = read_focus_file(&boundary, Path::new("focus.txt")).expect_err("invalid UTF-8");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("--focus-file") && err.message.contains("focus.txt"));
    assert!(
        err.details.get("reason") == Some(&JsonValue::String("focus_invalid_utf8".to_string())),
        "reason"
    );
}

#[test]
fn r17_review_assign_focus_unreadable() {
    let mut boundary = Boundary::with_bytes(Vec::new());
    boundary.failure = Some(ErrorCode::NotFound);
    let err = read_focus_file(&boundary, Path::new("missing.txt")).expect_err("missing file");
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(err.message.contains("--focus-file") && err.message.contains("missing.txt"));
    boundary.failure = Some(ErrorCode::IoError);
    let err = read_focus_file(&boundary, Path::new("missing.txt")).expect_err("unreadable file");
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(err.message.contains("--focus-file") && err.message.contains("missing.txt"));
}

#[test]
fn focus_bounds_and_escape() {
    let boundary = Boundary::with_bytes("😀".repeat(4000).into_bytes());
    assert_eq!(
        read_focus_file(&boundary, Path::new("focus.txt"))
            .expect("boundary")
            .encode_utf16()
            .count(),
        8000
    );
    let excess = Boundary::with_bytes("😀".repeat(4001).into_bytes());
    assert_eq!(
        read_focus_file(&excess, Path::new("focus.txt"))
            .expect_err("excess")
            .code,
        ErrorCode::InvalidInput
    );
    let big = Boundary::with_bytes(vec![b'a'; 24_005]);
    assert_eq!(
        read_focus_file(&big, Path::new("focus.txt"))
            .expect_err("oversized")
            .code,
        ErrorCode::LimitExceeded
    );
    let escaped = Boundary::with_bytes(Vec::new());
    let path = Path::new("..").join("focus.txt");
    assert_eq!(
        read_focus_file(&escaped, &path).expect_err("escape").code,
        ErrorCode::Forbidden
    );
    assert_eq!(escaped.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn focus_empty_path_is_forbidden() {
    let boundary = Boundary::with_bytes(Vec::new());
    let err = read_focus_file(&boundary, Path::new("")).expect_err("empty path");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn focus_symlink_refused_by_boundary() {
    let mut boundary = Boundary::with_bytes(Vec::new());
    boundary.failure = Some(ErrorCode::Forbidden);
    let err = read_focus_file(&boundary, Path::new("link.txt")).expect_err("unsafe leaf");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 1);
}

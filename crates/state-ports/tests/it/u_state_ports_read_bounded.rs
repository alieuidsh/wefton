use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    EntryIdentity, FilesystemBoundary, LeaseOptions, OwnedEntry, PinnedEntry,
};

fn error(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "Bounded read failed".to_string(),
        details: BTreeMap::new(),
    }
}

fn validate_relative(path: &Path) -> Result<(), WeftonError> {
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Normal(_)))
        || components.any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(error(ErrorCode::Forbidden));
    }
    Ok(())
}

macro_rules! other_boundary_methods {
    () => {
        fn identity(&self) -> EntryIdentity {
            unimplemented!()
        }
        fn validate_for_launch(&self) -> Result<(), WeftonError> {
            unimplemented!()
        }
        fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            unimplemented!()
        }
        fn stat(&self, _: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
            unimplemented!()
        }
        fn list(&self, _: &Path) -> Result<Vec<PathBuf>, WeftonError> {
            unimplemented!()
        }
        fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> {
            unimplemented!()
        }
        fn create_file(
            &self,
            _: &Path,
            _: &[u8],
            _: u32,
        ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unimplemented!()
        }
        fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unimplemented!()
        }
        fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, WeftonError> {
            unimplemented!()
        }
        fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> {
            unimplemented!()
        }
        fn remove_link(&self, _: &Path) -> Result<(), WeftonError> {
            unimplemented!()
        }
        fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> {
            unimplemented!()
        }
        fn acquire_owned(
            &self,
            _: &Path,
            _: &EntryIdentity,
            _: &str,
        ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
            unimplemented!()
        }
        fn close(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    };
}

struct MemoryBoundary(BTreeMap<PathBuf, Vec<u8>>);

impl FilesystemBoundary for MemoryBoundary {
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
    other_boundary_methods!();

    fn read_bounded(&self, relative: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        validate_relative(relative)?;
        let bytes = self
            .0
            .get(relative)
            .ok_or_else(|| error(ErrorCode::NotFound))?;
        if bytes.len() > max_bytes {
            return Err(error(ErrorCode::LimitExceeded));
        }
        Ok(bytes.clone())
    }
}

struct DefaultBoundary;

impl FilesystemBoundary for DefaultBoundary {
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
    other_boundary_methods!();
}

fn fixture() -> MemoryBoundary {
    MemoryBoundary(BTreeMap::from([(
        PathBuf::from("file"),
        b"secret".to_vec(),
    )]))
}

#[test]
fn exact_limit_succeeds_including_empty_file() {
    let boundary = fixture();
    assert_eq!(
        boundary.read_bounded(Path::new("file"), 6).unwrap(),
        b"secret"
    );
    let empty = MemoryBoundary(BTreeMap::from([(PathBuf::from("empty"), Vec::new())]));
    assert!(
        empty
            .read_bounded(Path::new("empty"), 0)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn one_byte_over_limit_is_rejected_without_content() {
    let err = fixture().read_bounded(Path::new("file"), 5).unwrap_err();
    assert_eq!(err.code, ErrorCode::LimitExceeded);
    assert!(!err.message.contains("secret"));
    assert!(err.details.is_empty());
}

#[test]
fn missing_file_is_not_found() {
    let err = fixture()
        .read_bounded(Path::new("missing"), 10)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn unsafe_relative_paths_are_forbidden() {
    for path in ["", ".", "..", "../file", "dir/../file", "/file"] {
        let err = fixture().read_bounded(Path::new(path), 10).unwrap_err();
        assert_eq!(err.code, ErrorCode::Forbidden, "{path:?}");
    }
}

#[test]
fn default_boundary_fails_closed() {
    let err = DefaultBoundary
        .read_bounded(Path::new("file"), 6)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
}

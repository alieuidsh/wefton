use std::path::PathBuf;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::host_filesystem_adapter;
use wefton_state_ports::filesystem::FilesystemPort;

struct Fixture {
    path: PathBuf,
    _dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create fixture");
        let path = dir.path().canonicalize().expect("canonical fixture");
        Self { path, _dir: dir }
    }
}
// Io_error carries the cause (and the OS number when the OS
// gave one) so refusals up the stack can name both.
fn error_cause(code: ErrorCode, cause: &str, os_error: Option<i64>) -> WeftonError {
    use wefton_foundation::core_error::JsonNumber;
    let mut details = std::collections::BTreeMap::new();
    details.insert("cause".to_string(), JsonValue::String(cause.to_string()));
    if let Some(number) = os_error {
        details.insert(
            "os_error".to_string(),
            JsonValue::Number(JsonNumber::from_i64(number)),
        );
    }
    WeftonError {
        code,
        message: "checked path could not be opened".to_string(),
        details,
    }
}
fn assert_changed(result: Result<PathBuf, WeftonError>, at: &std::path::Path) {
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.details["reason"], JsonValue::String("EUNSAFE".into()));
    assert_eq!(error.details["cause"], JsonValue::String("changed".into()));
    let path = at.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    assert_eq!(error.details["path"], JsonValue::String(path.into()));
    assert!(error.message.contains("項目已變更"), "{}", error.message);
}

#[test]
fn lazy_retry_canonical_root_clone_and_replacement() {
    let f = Fixture::new();
    let root = f.path.join("data");
    let adapter = host_filesystem_adapter(&root).expect("constructor accepts absent root");
    let clone = adapter.clone();
    assert_eq!(
        adapter.bound_data_root(),
        Err(error_cause(ErrorCode::NotFound, "not_found", Some(2)))
    );
    std::fs::write(&root, b"file").expect("create file");
    assert_eq!(
        adapter.bound_data_root(),
        Err(error_cause(ErrorCode::IoError, "io_error", None))
    );
    std::fs::remove_file(&root).expect("remove file");
    std::fs::create_dir(&root).expect("create directory");
    assert_eq!(adapter.bound_data_root(), Ok(root.clone()));
    assert_eq!(clone.bound_data_root(), Ok(root.clone()));
    assert_eq!(adapter, clone);
    std::fs::rename(&root, f.path.join("old")).expect("move root");
    std::fs::create_dir(&root).expect("replace root");
    assert_changed(adapter.bound_data_root(), &root);
    assert_changed(clone.bound_data_root(), &root);
}

#[test]
fn each_adapter_returns_only_its_selected_root() {
    let f = Fixture::new();
    let inside = f.path.join("inside");
    let outside = f.path.join("outside");
    std::fs::create_dir(&inside).expect("inside");
    std::fs::create_dir(&outside).expect("outside");
    let a = host_filesystem_adapter(&inside).expect("a");
    let b = host_filesystem_adapter(&outside).expect("b");
    let equal = host_filesystem_adapter(&f.path).expect("equal");
    assert_eq!(a.bound_data_root(), Ok(inside));
    assert_eq!(b.bound_data_root(), Ok(outside));
    assert_eq!(equal.bound_data_root(), Ok(f.path.clone()));
}

#[cfg(unix)]
#[test]
fn selected_symlink_pins_target_and_retarget_is_refused() {
    let f = Fixture::new();
    let one = f.path.join("one");
    let two = f.path.join("two");
    let alias = f.path.join("alias");
    std::fs::create_dir(&one).expect("one");
    std::fs::create_dir(&two).expect("two");
    crate::link_fixture::fixture_link(
        &one,
        &alias,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("UNVERIFIED: symlink creation failed");
    let a = host_filesystem_adapter(&alias).expect("adapter");
    assert_eq!(a.bound_data_root(), Ok(one));
    std::fs::remove_file(&alias).expect("remove symlink");
    crate::link_fixture::fixture_link(
        &two,
        &alias,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("UNVERIFIED: symlink retarget failed");
    assert_changed(a.bound_data_root(), &alias);
}

#[cfg(unix)]
#[test]
fn bound_alias_retargeted_to_file_is_unsafe_without_mutation() {
    let f = Fixture::new();
    let root = f.path.join("root");
    let file = f.path.join("file");
    let alias = f.path.join("alias");
    std::fs::create_dir(&root).expect("root");
    std::fs::write(&file, b"keep").expect("file");
    crate::link_fixture::fixture_link(
        &root,
        &alias,
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .expect("UNVERIFIED: create link");
    let adapter = host_filesystem_adapter(&alias).expect("adapter");
    assert_eq!(adapter.bound_data_root(), Ok(root));
    std::fs::remove_file(&alias).expect("remove link");
    crate::link_fixture::fixture_link(
        &file,
        &alias,
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("UNVERIFIED: retarget link");
    let before = (
        std::fs::read(&file).expect("read"),
        std::fs::read_link(&alias).expect("link"),
    );
    assert_changed(adapter.bound_data_root(), &alias);
    assert_eq!(
        (
            std::fs::read(&file).expect("read"),
            std::fs::read_link(&alias).expect("link")
        ),
        before
    );
}

#[test]
fn disappearance_and_parent_replacement_never_rebind() {
    let f = Fixture::new();
    let parent = f.path.join("parent");
    let root = parent.join("root");
    std::fs::create_dir_all(&root).expect("root");
    let adapter = host_filesystem_adapter(&root).expect("adapter");
    assert_eq!(adapter.bound_data_root(), Ok(root.clone()));
    std::fs::rename(&parent, f.path.join("old")).expect("move ancestor");
    let mut before = std::fs::read_dir(&f.path)
        .expect("names")
        .map(|e| e.expect("entry").file_name())
        .collect::<Vec<_>>();
    before.sort();
    assert_changed(adapter.bound_data_root(), &parent);
    let mut after = std::fs::read_dir(&f.path)
        .expect("names")
        .map(|e| e.expect("entry").file_name())
        .collect::<Vec<_>>();
    after.sort();
    assert_eq!(after, before);
    std::fs::create_dir_all(&root).expect("replace ancestor");
    assert_changed(adapter.bound_data_root(), &parent);
}

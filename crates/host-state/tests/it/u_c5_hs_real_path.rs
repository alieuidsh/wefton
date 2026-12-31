use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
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

    fn dir(&self, path: &str) -> PathBuf {
        let path = self.path.join(path);
        std::fs::create_dir_all(&path).expect("create fixture directory");
        path
    }

    fn file(&self, path: &str, content: &[u8]) -> PathBuf {
        let path = self.path.join(path);
        std::fs::write(&path, content).expect("write fixture");
        path
    }

    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn visit(base: &Path, dir: &Path, entries: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).expect("snapshot directory") {
                let path = entry.expect("snapshot entry").path();
                let name = path
                    .strip_prefix(base)
                    .expect("fixture entry")
                    .to_path_buf();
                let metadata = std::fs::symlink_metadata(&path).expect("snapshot metadata");
                if wefton_host_state::fs_boundary::is_link(&metadata) {
                    let target = std::fs::read_link(&path).expect("snapshot link");
                    entries.push((name, format!("link:{target:?}").into_bytes()));
                } else if metadata.is_dir() {
                    entries.push((name, b"directory".to_vec()));
                    visit(base, &path, entries);
                } else {
                    entries.push((name, std::fs::read(path).expect("snapshot bytes")));
                }
            }
        }
        let mut entries = Vec::new();
        visit(&self.path, &self.path, &mut entries);
        entries.sort();
        entries
    }
}

fn adapter(root: &Path) -> impl FilesystemPort + Clone {
    host_filesystem_adapter(root).expect("bind fixture root")
}

fn error(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "checked path could not be opened".to_string(),
        details: Default::default(),
    }
}

// Io_error carries the cause (and the OS number when the OS
// gave one) so refusals up the stack can name both.
fn error_cause(code: ErrorCode, cause: &str, os_error: Option<i64>) -> WeftonError {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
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

fn link(target: &Path, path: &Path, directory: bool) -> Result<(), WeftonError> {
    use wefton_host_state::fs_boundary::{FileFallback, LinkKind};
    if directory {
        return crate::link_fixture::security_redirect(target, path).map(|_| ());
    }
    crate::link_fixture::fixture_link(target, path, LinkKind::File(FileFallback::FailClosed))
        .map(|_| ())
}

fn subprocess(case: &str, fixture: &Fixture, cwd: &Path) {
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .arg("--exact")
        .arg(format!("u_c5_hs_real_path::{case}"))
        .arg("--nocapture")
        .env("WEFTON_REAL_PATH_CHILD", &fixture.path)
        .env("WEFTON_DATA_DIR", fixture.path.join("environment"))
        .current_dir(cwd)
        .status()
        .expect("start isolated test process");
    assert!(status.success(), "isolated test process failed: {status}");
}

#[test]
fn case_1() {
    if let Some(root) = std::env::var_os("WEFTON_REAL_PATH_CHILD") {
        let root = PathBuf::from(root).join("R");
        assert_eq!(adapter(&root).real_path(Path::new(".")), Ok(root.clone()));
        return;
    }
    let fixture = Fixture::new();
    fixture.dir("R");
    let cwd = fixture.dir("W");
    fixture.dir("environment");
    let before = fixture.snapshot();
    subprocess("case_1", &fixture, &cwd);
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_2() {
    if let Some(root) = std::env::var_os("WEFTON_REAL_PATH_CHILD") {
        let root = PathBuf::from(root);
        let result = adapter(&root.join("R")).real_path(Path::new("child/file"));
        assert_eq!(result, Ok(root.join("R/child/file")));
        assert_ne!(result, Ok(root.join("W/child/file")));
        return;
    }
    let fixture = Fixture::new();
    fixture.dir("R/child");
    let cwd = fixture.dir("W/child").parent().expect("cwd").to_path_buf();
    fixture.file("R/child/file", b"R");
    fixture.file("W/child/file", b"W");
    let before = fixture.snapshot();
    subprocess("case_2", &fixture, &cwd);
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_3() {
    let fixture = Fixture::new();
    let root = fixture.dir("R/child").parent().expect("root").to_path_buf();
    let file = fixture.file("R/child/file", b"contents");
    let alias = fixture.path.join("L");
    link(&root, &alias, true).unwrap_or_else(|error| {
        panic!("UNVERIFIED: case 3 directory link creation failed: {error:?}")
    });
    let before = fixture.snapshot();
    let fs = adapter(&alias);
    assert_eq!(fs.real_path(Path::new(".")), Ok(root));
    assert_eq!(fs.real_path(Path::new("child/file")), Ok(file));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_4() {
    let fixture = Fixture::new();
    let root = fixture.dir("R");
    let before = fixture.snapshot();
    assert_eq!(
        adapter(&root).real_path(Path::new("missing")),
        Err(error_cause(ErrorCode::NotFound, "not_found", Some(2)))
    );
    let missing = fixture.path.join("missing-root");
    assert_eq!(
        adapter(&missing).real_path(Path::new(".")),
        Err(error_cause(ErrorCode::NotFound, "not_found", Some(2)))
    );
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_5() {
    let fixture = Fixture::new();
    let root = fixture.dir("R");
    fixture.dir("O");
    let outside = fixture.file("O/file", b"outside");
    let target = Path::new("..").join("O").join("file");
    let link_path = root.join("link");
    let linked =
        crate::link_fixture::file_link_created(link(&target, &link_path, false), &link_path);
    if linked {
        assert_eq!(
            std::fs::canonicalize(&link_path).expect("follow link"),
            outside
        );
    }
    let before = fixture.snapshot();
    let fs = adapter(&root);
    assert_eq!(fs.real_path(&outside), Ok(outside.clone()));
    assert_eq!(
        adapter(&fixture.path.join("missing")).real_path(&outside),
        Ok(outside.clone())
    );
    assert_eq!(fs.real_path(Path::new("../O/file")), Ok(outside.clone()));
    assert_eq!(
        fs.real_path(Path::new("link")),
        if linked {
            Ok(outside)
        } else {
            Err(error(ErrorCode::NotFound))
        }
    );
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_6() {
    if let Some(root) = std::env::var_os("WEFTON_REAL_PATH_CHILD") {
        let root = PathBuf::from(root);
        let root_one = root.join("R1");
        let root_two = root.join("R2");
        let one = adapter(&root_one);
        let two = adapter(&root_two);
        let clone = one.clone();
        let first = one.real_path(Path::new("."));
        let second = two.real_path(Path::new("."));
        assert_eq!(first, Ok(root.join("R1")));
        assert_eq!(second, Ok(root.join("R2")));
        assert_ne!(first, second);
        assert_eq!(clone.real_path(Path::new(".")), first);
        assert_eq!(two.real_path(Path::new(".")), second);
        return;
    }
    let fixture = Fixture::new();
    fixture.dir("R1");
    fixture.dir("R2");
    let cwd = fixture.dir("W");
    let before = fixture.snapshot();
    subprocess("case_6", &fixture, &cwd);
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_7() {
    let fixture = Fixture::new();
    let root = fixture.dir("R");
    let blocker = fixture.file("R/blocker", b"file");
    let before = fixture.snapshot();
    assert_eq!(
        adapter(&root).real_path(Path::new("blocker/child")),
        Err(error_cause(ErrorCode::IoError, "not_a_directory", Some(20))),
    );
    assert_eq!(
        adapter(&blocker).real_path(Path::new(".")),
        Err(error_cause(ErrorCode::IoError, "io_error", None))
    );
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_9() {
    let fixture = Fixture::new();
    let root = fixture.dir("R/child").parent().expect("root").to_path_buf();
    let before = fixture.snapshot();
    let fs = adapter(&root);
    assert_eq!(
        fs.real_path(Path::new("child/../child/.")),
        Ok(root.join("child"))
    );
    assert_eq!(fs.real_path(Path::new("child/")), Ok(root.join("child")));
    let filesystem_root = root.ancestors().last().expect("filesystem root");
    assert_eq!(
        fs.real_path(filesystem_root),
        Ok(filesystem_root.canonicalize().expect("canonical root")),
    );
    assert_eq!(fixture.snapshot(), before);
}

#[cfg(windows)]
fn case_9_drive_and_unc_paths(root: &Path) -> (PathBuf, PathBuf) {
    use std::path::{Component, Prefix};

    let mut components = root.components();
    let drive = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => char::from(drive),
            _ => panic!("UNVERIFIED: fixture is not on a drive: {root:?}"),
        },
        _ => panic!("UNVERIFIED: fixture has no drive prefix: {root:?}"),
    };
    let mut drive_path = PathBuf::from(format!("{drive}:\\"));
    let mut unc_path = PathBuf::from(format!(r"\\localhost\{drive}$\"));
    for component in components {
        if let Component::Normal(part) = component {
            drive_path.push(part);
            unc_path.push(part);
        }
    }
    (drive_path, unc_path)
}

#[cfg(windows)]
#[test]
fn case_9_windows_drive() {
    let fixture = Fixture::new();
    fixture.dir("child");
    fixture.file("child/file", b"drive fixture");
    let before = fixture.snapshot();
    let (drive, _) = case_9_drive_and_unc_paths(&fixture.path);
    let spelled = drive.join(r"child\..\child\.\");
    let expected = std::fs::canonicalize(drive.join("child")).expect("canonical drive path");
    assert_eq!(adapter(&fixture.path).real_path(&spelled), Ok(expected));
    assert_eq!(fixture.snapshot(), before);
}

#[cfg(windows)]
#[test]
fn case_9_windows_unc() {
    let fixture = Fixture::new();
    fixture.dir("child");
    fixture.file("child/file", b"UNC fixture");
    let before = fixture.snapshot();
    let (_, unc) = case_9_drive_and_unc_paths(&fixture.path);
    let expected = std::fs::canonicalize(unc.join("child")).unwrap_or_else(|error| {
        panic!("UNVERIFIED: UNC administrative share unavailable: {error}")
    });
    let spelled = unc.join(r"child\..\child\.\");
    assert_eq!(adapter(&fixture.path).real_path(&spelled), Ok(expected));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn case_10_empty() {
    let fixture = Fixture::new();
    let before = fixture.snapshot();
    assert_eq!(
        adapter(&fixture.path).real_path(Path::new("")),
        Err(error_cause(ErrorCode::NotFound, "not_found", None))
    );
    assert_eq!(fixture.snapshot(), before);
}

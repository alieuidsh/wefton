use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use wefton_artifacts::native_release::staging_sweep::{
    STALE_AFTER, StagingSweepOptions, StagingSweepReport, staging_child_path, sweep_staging,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, FilesystemBoundary, OwnedEntry, RenameDestination,
};

fn refusal(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.into(),
        details: Default::default(),
    }
}

struct FakeBoundary {
    unbounded: AtomicU64,
    names: AtomicU64,
    root: PathBuf,
    births: HashMap<PathBuf, SystemTime>,
    fresh: SystemTime,
}

struct FakeOwned {
    path: PathBuf,
    identity: EntryIdentity,
}

impl RenameDestination for FakeOwned {}

impl OwnedEntry for FakeOwned {
    fn identity(&self) -> EntryIdentity {
        self.identity.clone()
    }

    fn write(&mut self, _bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        Err(refusal("unused"))
    }

    fn rename(&mut self, _destination: &mut dyn RenameDestination) -> Result<(), WeftonError> {
        Err(refusal("unused"))
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        std::fs::remove_file(&self.path).map_err(|_| refusal("remove failed"))
    }
}

impl FakeBoundary {
    fn absolute(&self, relative: &Path) -> PathBuf {
        self.root.join(relative)
    }

    fn identity_for(&self, relative: &Path, kind: EntryKind, birth: SystemTime) -> EntryIdentity {
        let mut hasher = DefaultHasher::new();
        relative.to_string_lossy().hash(&mut hasher);
        EntryIdentity {
            device: 7,
            inode: hasher.finish(),
            birth_time: birth,
            kind,
        }
    }

    fn current(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let absolute = self.absolute(relative);
        let metadata = match std::fs::symlink_metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(refusal("stat failed")),
        };
        if metadata.file_type().is_symlink() {
            return Err(refusal("symlink refused"));
        }
        let kind = if metadata.is_dir() {
            EntryKind::Directory
        } else if metadata.is_file() {
            EntryKind::File
        } else {
            return Err(refusal("special refused"));
        };
        let birth = self.births.get(relative).copied().unwrap_or(self.fresh);
        Ok(Some(self.identity_for(relative, kind, birth)))
    }

    fn remove_recursively(&self, absolute: &Path) -> std::io::Result<()> {
        let metadata = std::fs::symlink_metadata(absolute)?;
        if metadata.file_type().is_symlink() || metadata.is_file() {
            return std::fs::remove_file(absolute);
        }
        if metadata.is_dir() {
            for entry in std::fs::read_dir(absolute)? {
                self.remove_recursively(&entry?.path())?;
            }
            return std::fs::remove_dir(absolute);
        }
        Err(std::io::Error::other("special file"))
    }
}

impl FilesystemBoundary for FakeBoundary {
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: 7,
            inode: 1,
            birth_time: self.fresh,
            kind: EntryKind::Directory,
        }
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(refusal("unused"))
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        self.current(relative)
    }

    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.unbounded.fetch_add(1, Ordering::Relaxed);
        let read =
            std::fs::read_dir(self.absolute(relative)).map_err(|_| refusal("list failed"))?;
        let mut out = Vec::new();
        for entry in read {
            let entry = entry.map_err(|_| refusal("list failed"))?;
            out.push(PathBuf::from(entry.file_name()));
        }
        out.sort();
        Ok(out)
    }

    fn list_entries_bounded(
        &self,
        relative: &Path,
        limit: usize,
        _: usize,
    ) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
        use wefton_state_ports::filesystem::{ListedEntry, ListedKind};
        let mut result = Vec::new();
        for entry in std::fs::read_dir(self.absolute(relative)).unwrap() {
            self.names.fetch_add(1, Ordering::Relaxed);
            if result.len() >= limit {
                let mut err = refusal("inventory limit");
                err.code = ErrorCode::LimitExceeded;
                return Err(err);
            }
            result.push(ListedEntry {
                name: entry.unwrap().file_name().into(),
                kind: ListedKind::Other,
            });
        }
        Ok(result)
    }

    fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
        Err(refusal("unused"))
    }

    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(refusal("unused"))
    }

    fn create_directory(&self, _relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(refusal("unused"))
    }

    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        let absolute = self.absolute(relative);
        let metadata = std::fs::symlink_metadata(&absolute).map_err(|_| refusal("link failed"))?;
        if metadata.file_type().is_symlink() {
            Ok(Some(
                std::fs::read_link(&absolute).map_err(|_| refusal("link failed"))?,
            ))
        } else {
            Ok(None)
        }
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(refusal("unused"))
    }

    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(refusal("unused"))
    }

    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(refusal("unused"))
    }

    fn remove_tree_expect(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
    ) -> Result<bool, WeftonError> {
        match self.current(relative)? {
            Some(actual) if actual == *expected => {
                self.remove_recursively(&self.absolute(relative))
                    .map_err(|_| refusal("remove failed"))?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
        ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        if ownership_ref.is_empty() {
            return Err(refusal("empty ownership ref"));
        }
        match self.current(relative)? {
            Some(actual) if actual == *expected && actual.kind == EntryKind::File => {
                Ok(Box::new(FakeOwned {
                    path: self.absolute(relative),
                    identity: actual,
                }))
            }
            _ => Err(refusal("ownership mismatch")),
        }
    }

    fn new_child_destination(
        &self,
        _relative: &Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        Err(refusal("unused"))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct Fixture {
    boundary: FakeBoundary,
    root: wefton_testkit::TempDir,
    now: SystemTime,
}

fn fixture(suffix: &str) -> Fixture {
    let now = SystemTime::now();
    let root = wefton_testkit::TempDir::new(&format!("wefton-dg-staging-{suffix}"));
    Fixture {
        boundary: FakeBoundary {
            unbounded: AtomicU64::new(0),
            names: AtomicU64::new(0),
            root: root.to_path_buf(),
            births: HashMap::new(),
            fresh: now,
        },
        root,
        now,
    }
}

fn never_live(_: &Path) -> bool {
    false
}

fn default_options() -> StagingSweepOptions {
    StagingSweepOptions::default()
}

impl Fixture {
    fn staging_dir(&self, runtime: &str) -> PathBuf {
        let dir = self.root.join("runtimes").join(runtime).join("staging");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn old_op(&mut self, runtime: &str, op: &str) -> PathBuf {
        let dir = self.staging_dir(runtime).join(op);
        std::fs::create_dir_all(&dir).unwrap();
        self.boundary.births.insert(
            staging_child_path(runtime, op),
            self.now - (STALE_AFTER + Duration::from_secs(60)),
        );
        dir
    }

    fn fresh_op(&mut self, runtime: &str, op: &str) -> PathBuf {
        let dir = self.staging_dir(runtime).join(op);
        std::fs::create_dir_all(&dir).unwrap();
        self.boundary.births.insert(
            staging_child_path(runtime, op),
            self.now - Duration::from_secs(60),
        );
        dir
    }

    fn temp_file(&mut self, runtime: &str, name: &str, age: Duration) -> PathBuf {
        let path = self.staging_dir(runtime).join(name);
        std::fs::write(&path, b"download").unwrap();
        self.boundary
            .births
            .insert(staging_child_path(runtime, name), self.now - age);
        path
    }

    fn sweep(
        &self,
        is_live: &dyn Fn(&Path) -> bool,
        options: &StagingSweepOptions,
    ) -> StagingSweepReport {
        sweep_staging(&self.boundary, self.now, is_live, options).unwrap()
    }
}

fn old_age() -> Duration {
    STALE_AFTER + Duration::from_secs(60)
}

#[cfg(unix)]
fn make_symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn make_symlink(target: &Path, link: &Path) {
    std::os::windows::fs::symlink_dir(target, link).unwrap();
}

fn symlink_privilege_available() -> bool {
    #[cfg(not(windows))]
    {
        true
    }
    #[cfg(windows)]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(symlink_privilege_probe)
    }
}

#[cfg(windows)]
fn symlink_privilege_probe() -> bool {
    let base = std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
    std::fs::create_dir(&base).expect("create symlink probe directory");
    std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
    std::fs::create_dir(base.join("target-dir")).expect("create symlink probe target directory");
    let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
        .and_then(|()| std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link")));
    std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
    match result {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("unexpected symlink probe failure: {error}"),
    }
}

#[test]
fn old_staging_dir_removed() {
    let mut fixture = fixture("old-removed");
    let op = "op 1 測試";
    let dir = fixture.old_op("openai.codex", op);
    std::fs::create_dir_all(dir.join("codex-extracted")).unwrap();
    std::fs::write(dir.join("codex-extracted").join("codex"), b"bin").unwrap();
    std::fs::write(dir.join(".wefton-http-11-22"), b"part").unwrap();
    let other = fixture.old_op("other.rt", "op-9");
    std::fs::write(other.join("archive"), b"data").unwrap();

    let report = fixture.sweep(&never_live, &default_options());

    assert_eq!(report.removed_dirs.len(), 2, "{report:?}");
    assert!(
        report.removed_dirs.contains(
            &staging_child_path("openai.codex", op)
                .to_string_lossy()
                .into_owned()
        )
    );
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(!dir.exists(), "stale staging dir must be gone");
    assert!(!other.exists(), "stale staging dir must be gone");
    assert!(fixture.root.join("runtimes").join("openai.codex").exists());
}

#[test]
fn fresh_staging_dir_kept() {
    let mut fixture = fixture("fresh-kept");
    let dir = fixture.fresh_op("openai.codex", "op-fresh");
    std::fs::write(dir.join(".wefton-http-3-4"), b"part").unwrap();
    fixture.boundary.births.insert(
        staging_child_path("openai.codex", ".wefton-http-3-4"),
        fixture.now - Duration::from_secs(30),
    );

    let report = fixture.sweep(&never_live, &default_options());

    assert!(report.removed_dirs.is_empty(), "{report:?}");
    assert!(report.removed_files.is_empty(), "{report:?}");
    assert_eq!(report.kept_fresh.len(), 1, "{report:?}");
    assert!(dir.exists(), "fresh staging dir must be kept");
    assert!(dir.join(".wefton-http-3-4").exists());
}

#[test]
fn locked_staging_dir_kept() {
    let mut fixture = fixture("locked-kept");
    let dir = fixture.old_op("openai.codex", "op-live");
    std::fs::write(dir.join(".wefton-http-5-6"), b"part").unwrap();
    let wanted = staging_child_path("openai.codex", "op-live");

    let report = fixture.sweep(&|path: &Path| path == wanted, &default_options());

    assert!(report.removed_dirs.is_empty(), "{report:?}");
    assert!(report.removed_files.is_empty(), "{report:?}");
    assert_eq!(report.kept_live.len(), 1, "{report:?}");
    assert!(dir.exists(), "held staging dir must be kept");
    assert!(dir.join(".wefton-http-5-6").exists());
}

#[test]
fn installed_runtime_dir_untouched() {
    let mut fixture = fixture("installed-untouched");
    let version = fixture
        .root
        .join("runtimes")
        .join("openai.codex")
        .join("versions")
        .join("v1");
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(version.join("codex"), b"bin").unwrap();
    std::fs::write(version.join("libdep"), b"dep").unwrap();
    let current = fixture
        .root
        .join("runtimes")
        .join("openai.codex")
        .join("current");
    std::fs::write(&current, b"v1").unwrap();
    let fresh = fixture.fresh_op("openai.codex", "op-new");

    let report = fixture.sweep(&never_live, &default_options());

    assert!(report.removed_dirs.is_empty(), "{report:?}");
    assert!(report.removed_files.is_empty(), "{report:?}");
    assert!(version.join("codex").exists());
    assert!(version.join("libdep").exists());
    assert!(current.exists());
    assert!(fresh.exists());
}

#[test]
fn other_names_untouched() {
    let mut fixture = fixture("other-names");
    let keepers = [
        "notes.txt",
        ".wefton-http-backup",
        "wefton-http-1-2",
        ".wefton-http-abc",
        ".wefton-http-12-",
        ".wefton-http--5",
        ".wefton-http-1-2-3",
    ];
    for name in keepers {
        fixture.temp_file("openai.codex", name, old_age());
    }
    let removed = fixture.temp_file("openai.codex", ".wefton-http-123-456", old_age());
    let fresh = fixture.temp_file("openai.codex", ".wefton-http-7-8", Duration::from_secs(30));

    let report = fixture.sweep(&never_live, &default_options());

    assert_eq!(report.removed_files.len(), 1, "{report:?}");
    assert!(!removed.exists(), "stale temp file must be gone");
    assert!(fresh.exists(), "fresh temp file must be kept");
    for name in keepers {
        assert!(
            fixture.staging_dir("openai.codex").join(name).exists(),
            "non-candidate {name} must be kept"
        );
    }
    assert!(
        report.skipped.len() >= keepers.len(),
        "non-candidates must be reported skipped: {report:?}"
    );
}

#[test]
fn symlink_escape_skipped() {
    if !symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let mut fixture = fixture("symlink-escape");
    let outside = fixture.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("precious"), b"keep").unwrap();
    let staging = fixture.staging_dir("openai.codex");
    fixture.boundary.births.insert(
        staging_child_path("openai.codex", "link-op"),
        fixture.now - old_age(),
    );
    make_symlink(&outside, &staging.join("link-op"));
    let victim = fixture.old_op("openai.codex", "victim");
    make_symlink(&outside.join("precious"), &victim.join("evil"));

    let report = fixture.sweep(&never_live, &default_options());

    let link = staging.join("link-op");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "staging symlink child must be skipped, not followed"
    );
    assert!(
        outside.join("precious").exists(),
        "outside target must survive"
    );
    assert!(!victim.exists(), "stale dir must be gone");
    assert!(
        report.skipped.contains(
            &staging_child_path("openai.codex", "link-op")
                .to_string_lossy()
                .into_owned()
        ),
        "{report:?}"
    );
}

#[test]
fn dry_run_reports_without_removing() {
    let mut fixture = fixture("dry-run");
    let dir = fixture.old_op("openai.codex", "op-old");
    let temp = fixture.temp_file("openai.codex", ".wefton-http-9-10", old_age());

    let options = StagingSweepOptions {
        dry_run: true,
        ..default_options()
    };
    let report = fixture.sweep(&never_live, &options);

    assert!(report.dry_run);
    assert_eq!(report.removed_dirs.len(), 1, "{report:?}");
    assert_eq!(report.removed_files.len(), 1, "{report:?}");
    assert!(dir.exists(), "dry run must not remove the staging dir");
    assert!(temp.exists(), "dry run must not remove the temp file");
}

#[test]
fn enumeration_bound_stops_early() {
    let mut fixture = fixture("bound-hit");
    for index in 0..6 {
        fixture.old_op("openai.codex", &format!("op-{index}"));
    }

    let options = StagingSweepOptions {
        max_entries: 3,
        ..default_options()
    };
    let report = fixture.sweep(&never_live, &options);

    assert!(report.bound_hit, "bound must be reported: {report:?}");
    assert_eq!(report.entries_scanned, 3, "{report:?}");
    assert!(report.removed_dirs.len() < 6, "{report:?}");
}

#[test]
fn crartifacts_32_bounded_sweep() {
    let mut fixture = fixture("limited");
    for i in 0..10 {
        fixture.old_op("tool", &format!("op-{i}"));
    }
    for max_entries in [0, 1, 3] {
        let result = fixture.sweep(
            &never_live,
            &StagingSweepOptions {
                max_entries,
                ..default_options()
            },
        );
        assert_eq!(fixture.boundary.unbounded.load(Ordering::Relaxed), 0);
        assert_eq!(
            fixture.boundary.names.swap(0, Ordering::Relaxed),
            match max_entries {
                0 => 0,
                1 => 1,
                _ => 4,
            }
        );
        assert!(result.bound_hit && result.entries_scanned <= max_entries);
        assert!(result.removed_dirs.len() <= max_entries.saturating_sub(1));
    }
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    let root = fixture.root.canonicalize().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let pinned = fs.checked_path(&root, false).unwrap();
    let live = fs
        .acquire(&AcquisitionRequest {
            registered_source: root,
            authorized_identity: pinned.identity().unwrap(),
        })
        .unwrap();
    let report = sweep_staging(
        live.as_ref(),
        fixture.now,
        &never_live,
        &StagingSweepOptions {
            max_entries: 3,
            ..default_options()
        },
    )
    .unwrap();
    assert!(report.bound_hit && report.removed_dirs.is_empty());
    drop((live, pinned));
}

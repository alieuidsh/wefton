#[path = "../../host-state/tests/it/link_fixture/mod.rs"]
mod link_fixture;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{AdvisoryLock, LockOptions, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, acquire_file_lock, open_file_store};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Roots {
    base: PathBuf,
    r: PathBuf,
    s: PathBuf,
    w: PathBuf,
}

impl Roots {
    fn new() -> Self {
        for _ in 0..100 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let base =
                std::env::temp_dir().join(format!("wefton-bound-{}-{n}", std::process::id()));
            match std::fs::create_dir(&base) {
                Ok(()) => {
                    let roots = Self {
                        r: base.join("R"),
                        s: base.join("S"),
                        w: base.join("W"),
                        base,
                    };
                    for root in [&roots.r, &roots.s, &roots.w] {
                        std::fs::create_dir(root).expect("create root fixture");
                    }
                    return roots;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create fixture: {error}"),
            }
        }
        panic!("could not allocate an unused fixture")
    }
}

impl Drop for Roots {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn options() -> LockOptions {
    LockOptions {
        timeout: Duration::ZERO,
        stale_after: Duration::ZERO,
    }
}

fn store(root: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: root.to_path_buf(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    })
}

fn lock(store: &FileStore, name: impl AsRef<Path>) -> Box<dyn AdvisoryLock> {
    store
        .acquire_file_lock(name.as_ref(), &options())
        .unwrap_or_else(|error| panic!("expected lock, got {:?} {:?}", error.code, error.details))
}

fn exact(mut error: WeftonError, code: ErrorCode, reason: &str, retryable: Option<bool>) {
    if let Some(JsonValue::String(path)) = error.details.remove("path") {
        assert!(
            !path.is_empty() && !Path::new(&path).is_absolute(),
            "{path}"
        );
    }
    let mut details =
        BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]);
    if let Some(retryable) = retryable {
        details.insert("retryable".to_string(), JsonValue::Bool(retryable));
    }
    assert_eq!(error.code, code);
    assert_eq!(error.details, details);
}

fn refused(
    store: &FileStore,
    name: impl AsRef<Path>,
    code: ErrorCode,
    reason: &str,
    retryable: Option<bool>,
) {
    let (store, name) = (store.clone(), name.as_ref().to_path_buf());
    let outcome = std::thread::spawn({
        let name = name.clone();
        move || store.acquire_file_lock(&name, &options()).map(|_| ())
    })
    .join()
    .expect("contender thread");
    match outcome {
        Err(error) => exact(error, code, reason, retryable),
        Ok(()) => panic!("expected refusal for {name:?}"),
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (char, Vec<u8>)> {
    fn visit(root: &Path, relative: &Path, result: &mut BTreeMap<PathBuf, (char, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(root.join(relative))
            .expect("snapshot directory")
            .collect::<Result<_, _>>()
            .expect("snapshot entries");
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = relative.join(entry.file_name());
            let kind = entry.metadata().expect("snapshot type");
            if wefton_host_state::fs_boundary::is_link(&kind) {
                let target = std::fs::read_link(entry.path()).expect("snapshot link");
                result.insert(path, ('l', target.to_string_lossy().as_bytes().to_vec()));
            } else if kind.is_dir() {
                result.insert(path.clone(), ('d', Vec::new()));
                visit(root, &path, result);
            } else if kind.is_file() {
                result.insert(
                    path,
                    ('f', std::fs::read(entry.path()).expect("snapshot file")),
                );
            } else {
                result.insert(path, ('s', Vec::new()));
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, Path::new(""), &mut result);
    result
}

fn stable(roots: &Roots) -> [BTreeMap<PathBuf, (char, Vec<u8>)>; 3] {
    [snapshot(&roots.r), snapshot(&roots.s), snapshot(&roots.w)]
}

#[test]
fn case_1_bound_root_clone_and_unrelated_cwd() {
    const CHILD: &str = "WEFTON_BOUND_ROOT_CASE_1";
    if let Some(root) = std::env::var_os(CHILD) {
        let store = store(Path::new(&root));
        let held = lock(&store, "locks/audit-obligations.lock");
        assert!(
            Path::new(&root)
                .join("locks/audit-obligations.lock")
                .is_file()
        );
        assert!(!Path::new("locks/audit-obligations.lock").exists());
        drop(held);
        return;
    }
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("locks")).expect("locks");
    let before = stable(&roots);
    let adapter = store(&roots.r);
    let clone = adapter.clone();
    assert_eq!(
        stable(&roots),
        before,
        "constructor must not create entries"
    );
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "case_1_bound_root_clone_and_unrelated_cwd"])
        .current_dir(&roots.w)
        .env(CHILD, &roots.r)
        .env("WEFTON_BOUND_UNRELATED_ENV", "changed")
        .status()
        .expect("child test");
    assert!(status.success());
    assert_eq!(
        std::fs::read(roots.r.join("locks/audit-obligations.lock"))
            .expect("child created and released the bound lock"),
        b""
    );
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
    let held = lock(&adapter, "locks/audit-obligations.lock");
    drop(held);
    let held = lock(&clone, "locks/audit-obligations.lock");
    drop(held);
    assert_eq!(
        std::fs::read(roots.r.join("locks/audit-obligations.lock")).expect("lock bytes"),
        b""
    );
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_2_root_scope_and_absolute_relative_exclusion() {
    let roots = Roots::new();
    for root in [&roots.r, &roots.s] {
        std::fs::create_dir(root.join("locks")).expect("locks");
    }
    let r = store(&roots.r);
    let s = store(&roots.s);
    let first = lock(&r, "locks/a.lock");
    let other = lock(&s, "locks/a.lock");
    refused(
        &r,
        roots.r.join("locks/a.lock"),
        ErrorCode::IoError,
        "lock_timeout",
        Some(true),
    );
    drop(first);
    let absolute = lock(&r, roots.r.join("locks/a.lock"));
    refused(
        &r,
        "locks/a.lock",
        ErrorCode::IoError,
        "lock_timeout",
        Some(true),
    );
    drop(absolute);
    drop(other);
    drop(lock(&r, "locks/a.lock"));
    assert_eq!(
        std::fs::read(roots.r.join("locks/a.lock")).expect("released token"),
        b""
    );
    assert_eq!(
        std::fs::read(roots.s.join("locks/a.lock")).expect("released token"),
        b""
    );
    assert!(snapshot(&roots.w).is_empty());
}

#[test]
fn case_3_syntax_and_preliminary_containment() {
    let roots = Roots::new();
    let sibling = roots.base.join("R-sibling");
    std::fs::create_dir(&sibling).expect("sibling");
    let adapter = store(&roots.r);
    let before = stable(&roots);
    for name in ["", ".", "..", "a/../b", "a/./b", "a//b", "a/", "./a"] {
        refused(
            &adapter,
            name,
            ErrorCode::InvalidInput,
            "lock_path_invalid",
            None,
        );
        assert_eq!(stable(&roots), before);
    }
    for path in [roots.s.join("locks/a.lock"), sibling.join("locks/a.lock")] {
        refused(&adapter, path, ErrorCode::Forbidden, "EUNSAFE", None);
        assert_eq!(stable(&roots), before);
    }
    assert!(snapshot(&sibling).is_empty());
    #[cfg(windows)]
    for name in [
        r"a\\b",
        r"a\.\b",
        r"a\..\b",
        r"a\",
        r"C:relative",
        r"\rooted",
    ] {
        refused(
            &adapter,
            name,
            ErrorCode::InvalidInput,
            "lock_path_invalid",
            None,
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        drop(lock(&adapter, r"literal\backslash"));
        let nonunicode = std::ffi::OsString::from_vec(vec![b'n', 0xff]);
        drop(lock(&adapter, PathBuf::from(nonunicode.clone())));
        assert!(roots.r.join(nonunicode).is_file());
        assert!(roots.r.join(r"literal\backslash").is_file());
    }
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_4_invalid_configuration_and_replaced_bound_root() {
    let roots = Roots::new();
    let before = stable(&roots);
    for dir in [PathBuf::new(), PathBuf::from("data")] {
        let adapter = store(&dir);
        for _ in 0..2 {
            refused(
                &adapter,
                "a.lock",
                ErrorCode::InvalidInput,
                "lock_path_invalid",
                None,
            );
        }
        assert_eq!(stable(&roots), before);
    }
    #[cfg(windows)]
    {
        let adapter = store(Path::new(r"\rooted"));
        refused(
            &adapter,
            "a.lock",
            ErrorCode::InvalidInput,
            "lock_path_invalid",
            None,
        );
    }
    let adapter = store(&roots.r);
    let clone = adapter.clone();
    drop(lock(&adapter, "existing.lock"));
    std::fs::rename(&roots.r, roots.base.join("old-R")).expect("move original root");
    std::fs::create_dir(&roots.r).expect("replacement root");
    let replaced = stable(&roots);
    refused(&clone, "new.lock", ErrorCode::Forbidden, "EUNSAFE", None);
    assert_eq!(stable(&roots), replaced);
    assert!(snapshot(&roots.r).is_empty());
}

#[test]
fn case_5_linked_parent_leaf_and_contained_alias() {
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("inside")).expect("inside");
    std::fs::write(roots.s.join("target"), b"outside").expect("outside data");
    std::fs::write(roots.r.join("inside/target"), b"inside").expect("inside data");
    link_fixture::security_redirect(&roots.s, &roots.r.join("escape")).expect("escape fixture");
    link_fixture::security_redirect(&roots.r.join("inside"), &roots.r.join("alias"))
        .expect("contained alias fixture");
    #[cfg(unix)]
    link_fixture::fixture_link(
        roots.s.join("target"),
        roots.r.join("leaf"),
        wefton_host_state::fs_boundary::LinkKind::File(
            wefton_host_state::fs_boundary::FileFallback::FailClosed,
        ),
    )
    .expect("file link fixture");
    #[cfg(windows)]
    link_fixture::security_redirect(&roots.s, &roots.r.join("leaf"))
        .expect("junction leaf fixture");
    let before = stable(&roots);
    let adapter = store(&roots.r);
    for name in [
        PathBuf::from("escape/a.lock"),
        roots.r.join("escape/a.lock"),
        PathBuf::from("alias/a.lock"),
        roots.r.join("alias/../not-created.lock"),
        PathBuf::from("leaf"),
    ] {
        refused(&adapter, name, ErrorCode::Forbidden, "EUNSAFE", None);
        assert_eq!(stable(&roots), before);
    }
    drop(lock(&adapter, roots.r.join("inside/../safe.lock")));
    assert_eq!(
        std::fs::read(roots.r.join("safe.lock")).expect("safe lock"),
        b""
    );
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_6_existing_hard_link_is_refused_without_mutation() {
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("locks")).expect("locks");
    std::fs::write(roots.s.join("original"), b"outside-owned-bytes").expect("original");
    std::fs::hard_link(roots.s.join("original"), roots.r.join("locks/hard.lock"))
        .unwrap_or_else(|error| panic!("UNVERIFIED: hard link fixture: {error}"));
    let before = stable(&roots);
    let adapter = store(&roots.r);
    for path in [
        PathBuf::from("locks/hard.lock"),
        roots.r.join("locks/hard.lock"),
    ] {
        refused(&adapter, path, ErrorCode::Forbidden, "EUNSAFE", None);
        assert_eq!(stable(&roots), before);
    }
    drop(lock(&adapter, "locks/single.lock"));
    assert_eq!(
        std::fs::read(roots.s.join("original")).expect("original"),
        b"outside-owned-bytes"
    );
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_7_missing_root_parent_and_absolute_primitive() {
    let roots = Roots::new();
    let adapter = store(&roots.r);
    let before = stable(&roots);
    refused(
        &adapter,
        "locks/a.lock",
        ErrorCode::IoError,
        "lock_open_failed",
        Some(false),
    );
    assert_eq!(stable(&roots), before);
    let missing = store(&roots.base.join("missing"));
    refused(
        &missing,
        "a.lock",
        ErrorCode::IoError,
        "lock_open_failed",
        Some(false),
    );
    assert_eq!(stable(&roots), before);
    match acquire_file_lock(Path::new("relative.lock"), &options()) {
        Err(error) => exact(
            error,
            ErrorCode::InvalidInput,
            "lock_path_not_absolute",
            None,
        ),
        Ok(_) => panic!("relative primitive must be refused"),
    }
    assert_eq!(stable(&roots), before);
    let held =
        acquire_file_lock(&roots.r.join("absolute.lock"), &options()).expect("absolute primitive");
    drop(held);
    assert!(roots.r.join("absolute.lock").is_file());
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_8_inventory_names_remain_at_their_existing_locations() {
    let roots = Roots::new();
    for parent in ["message-failures", "budget", "budget/p1"] {
        std::fs::create_dir(roots.r.join(parent)).expect("parent");
    }
    let before = stable(&roots);
    let adapter = store(&roots.r);
    for name in [
        "message-failures/m1.json.lock",
        "review-copy-sequences.lock",
        "budget/p1/reservations.jsonl.lock",
        "usage-pool-sources.lock",
    ] {
        let held = lock(&adapter, name);
        refused(
            &adapter,
            name,
            ErrorCode::IoError,
            "lock_timeout",
            Some(true),
        );
        drop(held);
        assert_eq!(
            std::fs::read(roots.r.join(name)).expect("persistent lock"),
            b""
        );
        assert!(!roots.w.join(name).exists());
        assert!(!roots.r.join("locks").join(name).exists());
    }
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_9_directory_leaf_is_refused() {
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("locks")).expect("locks");
    std::fs::create_dir(roots.r.join("locks/not-regular.lock")).expect("directory leaf");
    let before = stable(&roots);
    let adapter = store(&roots.r);
    for path in [
        PathBuf::from("locks/not-regular.lock"),
        roots.r.join("locks/not-regular.lock"),
    ] {
        refused(&adapter, path, ErrorCode::Forbidden, "EUNSAFE", None);
        assert_eq!(stable(&roots), before);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn case_9_fifo_leaf_is_refused_without_blocking() {
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("locks")).expect("locks");
    let status = std::process::Command::new("mkfifo")
        .arg(roots.r.join("locks/fifo.lock"))
        .status()
        .unwrap_or_else(|error| panic!("UNVERIFIED: FIFO fixture: {error}"));
    assert!(status.success(), "UNVERIFIED: FIFO fixture failed");
    let before = stable(&roots);
    let adapter = store(&roots.r);
    refused(
        &adapter,
        "locks/fifo.lock",
        ErrorCode::Forbidden,
        "EUNSAFE",
        None,
    );
    assert_eq!(stable(&roots), before);
}

#[test]
fn case_10_synthetic_builder_outputs_are_not_repaired() {
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("locks")).expect("locks");
    std::fs::create_dir(roots.r.join("budget")).expect("budget");
    std::fs::create_dir(roots.r.join("budget/p1")).expect("project budget");
    let adapter = store(&roots.r);
    let before = stable(&roots);
    for name in [
        "locks/project-p/../q.lock",
        "locks/project-p/../q.lock",
        "locks/./project-project_00000000000000000000000000000000.lock",
        "budget/./reservations.jsonl.lock",
    ] {
        refused(
            &adapter,
            name,
            ErrorCode::InvalidInput,
            "lock_path_invalid",
            None,
        );
        assert_eq!(stable(&roots), before);
    }
    for name in [
        "locks/project-p1.lock",
        "locks/project-project_00000000000000000000000000000000.lock",
        "budget/p1/reservations.jsonl.lock",
    ] {
        drop(lock(&adapter, name));
        assert!(roots.r.join(name).is_file());
    }
    assert_eq!(snapshot(&roots.s), before[1]);
    assert_eq!(snapshot(&roots.w), before[2]);
}

#[test]
fn case_11_synthetic_nul_builder_outputs_before_and_after_binding() {
    let roots = Roots::new();
    std::fs::create_dir(roots.r.join("locks")).expect("locks");
    std::fs::create_dir(roots.r.join("budget")).expect("budget");
    let adapter = store(&roots.r);
    let nul = "p\0q";
    let names = [
        ("NUL-msg-send-request", format!("locks/project-{nul}.lock")),
        ("NUL-msg-send-envelope", format!("locks/project-{nul}.lock")),
        (
            "NUL-task-lifecycle-project",
            format!("locks/project-{nul}.lock"),
        ),
        ("NUL-approval-project", format!("locks/project-{nul}.lock")),
        ("NUL-intake-project", format!("locks/project-{nul}.lock")),
        (
            "NUL-orchestration-kind",
            format!("locks/{nul}-project_00000000000000000000000000000000.lock"),
        ),
        (
            "NUL-budget-project",
            format!("budget/{nul}/reservations.jsonl.lock"),
        ),
    ];
    for bound in [false, true] {
        if bound {
            drop(lock(&adapter, "binding.lock"));
        }
        let before = stable(&roots);
        for (label, name) in &names {
            refused(
                &adapter,
                name,
                ErrorCode::InvalidInput,
                "lock_path_invalid",
                None,
            );
            assert_eq!(stable(&roots), before, "{label}");
        }
    }
    let hex = |text: &str| {
        text.as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for byte in nul.bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    }
    let names = [
        format!("locks/guidance-audit-{}.lock", hex(nul)),
        format!(
            "locks/gpu-window-audit-{}.lock",
            hex(&format!("{}:{nul}", nul.len()))
        ),
        format!("message-failures/{hash:032x}.json.lock"),
        "review-copy-sequences.lock".to_string(),
        format!("locks/approval-audit-{}.lock", hex(nul)),
        "usage-pool-sources.lock".to_string(),
    ];
    std::fs::create_dir(roots.r.join("message-failures")).expect("message failures");
    for name in names {
        assert!(!name.as_bytes().contains(&0));
        for _ in 0..2 {
            let held = lock(&adapter, &name);
            #[cfg(not(windows))]
            let token = std::fs::read(roots.r.join(&name)).expect("held token");
            #[cfg(not(windows))]
            assert!(!token.is_empty());
            #[cfg(windows)]
            let token_len = std::fs::metadata(roots.r.join(&name))
                .expect("held token metadata")
                .len();
            #[cfg(windows)]
            assert!(token_len > 0);
            held.touch().expect("owner token verified");
            #[cfg(not(windows))]
            assert_eq!(
                std::fs::read(roots.r.join(&name)).expect("touched token"),
                token
            );
            #[cfg(windows)]
            assert_eq!(
                std::fs::metadata(roots.r.join(&name))
                    .expect("touched token metadata")
                    .len(),
                token_len
            );
            held.release().expect("release owner");
            assert_eq!(
                std::fs::read(roots.r.join(&name)).expect("released control"),
                b""
            );
        }
    }
}

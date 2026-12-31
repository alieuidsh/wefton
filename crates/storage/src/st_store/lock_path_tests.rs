thread_local! {
    static ROOT_OPENS: RefCell<Vec<(super::Identity, PathBuf, u64)>> = const { RefCell::new(Vec::new()) };
    static INSPECTION_OPENS: RefCell<Vec<(super::Identity, PathBuf, u64)>> = const { RefCell::new(Vec::new()) };
}
pub(super) fn trace_root_open(
    root: &std::fs::File,
    name: &Path,
    flags: rustix::fs::ResolveFlags,
) -> Result<(), super::OpenError> {
    let identity = super::identity(root, false).map_err(super::OpenError::Refused)?;
    ROOT_OPENS.with(|trace| {
        trace
            .borrow_mut()
            .push((identity, name.to_path_buf(), flags.bits()))
    });
    Ok(())
}
pub(super) fn trace_inspect_open(
    root: &std::fs::File,
    name: &Path,
    flags: rustix::fs::ResolveFlags,
) -> Result<(), super::OpenError> {
    let identity = super::identity(root, false).map_err(super::OpenError::Refused)?;
    INSPECTION_OPENS.with(|trace| {
        trace
            .borrow_mut()
            .push((identity, name.to_path_buf(), flags.bits()))
    });
    Ok(())
}
fn assert_root_open(store: &super::FileStore) -> std::io::Result<()> {
    let root = store
        .lock_root
        .lock()
        .map_err(|_| std::io::Error::other("poisoned"))?;
    let identity = root
        .as_ref()
        .and_then(|r| r.lineage.last())
        .ok_or_else(|| std::io::Error::other("root missing"))?
        .identity;
    ROOT_OPENS.with(|trace| {
        let trace = trace.borrow();
        let flags = rustix::fs::ResolveFlags::BENEATH
            | rustix::fs::ResolveFlags::NO_SYMLINKS
            | rustix::fs::ResolveFlags::NO_MAGICLINKS;
        assert_eq!(
            trace.as_slice(),
            &[(identity, PathBuf::from("locks/a.lock"), flags.bits())]
        );
    });
    Ok(())
}

use super::{Phase, acquire_inner, unsafe_path};
use crate::st_store::{FileStoreOptions, open_file_store};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::LockOptions;

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        for _ in 0..100 {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("wefton-root-unit-{}-{index}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store(root: &Path) -> super::FileStore {
    open_file_store(FileStoreOptions {
        dir: root.to_path_buf(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    })
}

fn options() -> LockOptions {
    LockOptions {
        timeout: Duration::ZERO,
        stale_after: Duration::ZERO,
    }
}

fn assert_error(result: Result<super::FileLock, WeftonError>, code: ErrorCode, reason: &str) {
    match result {
        Err(error) => {
            assert_eq!(error.code, code);
            assert_eq!(
                error.details,
                std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String(reason.to_string()),
                )])
            );
        }
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn concurrent_creation_rechecks_the_existing_leaf() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    std::fs::create_dir_all(root.join("locks"))?;
    let adapter = store(&root);
    let created = Cell::new(false);
    let result = acquire_inner(
        &adapter,
        Path::new("locks/race.lock"),
        &LockOptions {
            timeout: Duration::from_secs(1),
            stale_after: Duration::ZERO,
        },
        || {
            if !created.replace(true) {
                std::fs::write(root.join("locks/race.lock"), b"").unwrap();
            }
            Ok(())
        },
        &|_| {},
    );
    assert!(
        result.is_ok(),
        "concurrent regular-file creation: {result:?}"
    );
    Ok(())
}

#[test]
fn concurrent_symlink_creation_remains_refused() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    std::fs::create_dir_all(root.join("locks"))?;
    let outside = scratch.0.join("outside");
    std::fs::write(&outside, b"unchanged")?;
    let adapter = store(&root);
    let created = Cell::new(false);
    let result = acquire_inner(
        &adapter,
        Path::new("locks/race.lock"),
        &LockOptions {
            timeout: Duration::from_secs(1),
            stale_after: Duration::ZERO,
        },
        || {
            if !created.replace(true) {
                std::os::unix::fs::symlink(&outside, root.join("locks/race.lock")).unwrap();
            }
            Ok(())
        },
        &|_| {},
    );
    assert_error(result, ErrorCode::Forbidden, "EUNSAFE");
    assert_eq!(std::fs::read(outside)?, b"unchanged");
    Ok(())
}

#[test]
fn synthetic_syntax_phase_has_no_inspection_before_and_after_binding() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    std::fs::create_dir(&root)?;
    let adapter = store(&root);
    let events = RefCell::new(Vec::new());
    let observe = |event| events.borrow_mut().push(event);
    let callback = Cell::new(false);
    for dir in [PathBuf::new(), PathBuf::from("data")] {
        assert_error(
            acquire_inner(
                &store(&dir),
                Path::new("a.lock"),
                &options(),
                || Ok(()),
                &observe,
            ),
            ErrorCode::InvalidInput,
            "lock_path_invalid",
        );
        assert!(events.borrow().is_empty());
    }
    let names = [
        "".to_string(),
        "a//b".to_string(),
        "a/./b".to_string(),
        "locks/project-p/../q.lock".to_string(),
        "locks/project-p/../q.lock".to_string(),
        "locks/./project-project_00000000000000000000000000000000.lock".to_string(),
        "budget/./reservations.jsonl.lock".to_string(),
        "locks/project-p\0q.lock".to_string(),
        "locks/project-p\0q.lock".to_string(),
        "locks/project-p\0q.lock".to_string(),
        "locks/project-p\0q.lock".to_string(),
        "locks/project-p\0q.lock".to_string(),
        "locks/p\0q-project_00000000000000000000000000000000.lock".to_string(),
        "budget/p\0q/reservations.jsonl.lock".to_string(),
    ];
    for bound in [false, true] {
        if bound {
            let held = acquire_inner(
                &adapter,
                Path::new("good.lock"),
                &options(),
                || Ok(()),
                &observe,
            );
            assert!(held.is_ok());
            drop(held);
            assert!(events.borrow().contains(&Phase::Inspect));
            assert!(events.borrow().contains(&Phase::Create));
            assert!(events.borrow().contains(&Phase::Write));
            events.borrow_mut().clear();
        }
        for name in &names {
            assert_error(
                acquire_inner(
                    &adapter,
                    Path::new(name),
                    &options(),
                    || {
                        callback.set(true);
                        Ok(())
                    },
                    &observe,
                ),
                ErrorCode::InvalidInput,
                "lock_path_invalid",
            );
            assert!(events.borrow().is_empty());
            assert!(!callback.get());
        }
        assert_error(
            acquire_inner(
                &adapter,
                &scratch.0.join("outside/a.lock"),
                &options(),
                || Ok(()),
                &observe,
            ),
            ErrorCode::Forbidden,
            "EUNSAFE",
        );
        assert!(events.borrow().is_empty());
    }
    Ok(())
}

#[test]
fn synthetic_nested_acquisition_does_not_hold_initialization_mutex() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    std::fs::create_dir(&root)?;
    let adapter = store(&root);
    let first = acquire_inner(
        &adapter,
        Path::new("first.lock"),
        &options(),
        || {
            let guard = adapter.lock_root.try_lock().map_err(|_| unsafe_path())?;
            drop(guard);
            let other = acquire_inner(
                &adapter,
                Path::new("second.lock"),
                &options(),
                || Ok(()),
                &|_| {},
            )?;
            drop(other);
            Ok(())
        },
        &|_| {},
    );
    assert!(first.is_ok());
    drop(first);
    assert_eq!(std::fs::read(root.join("first.lock"))?, b"");
    assert_eq!(std::fs::read(root.join("second.lock"))?, b"");
    Ok(())
}

#[test]
fn synthetic_busy_initialization_honors_zero_wait() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let adapter = store(&scratch.0);
    let guard = adapter
        .lock_root
        .lock()
        .map_err(|_| std::io::Error::other("poisoned"))?;
    let result = acquire_inner(
        &adapter,
        Path::new("a.lock"),
        &options(),
        || Ok(()),
        &|_| {},
    );
    match result {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(
                error.details,
                std::collections::BTreeMap::from([
                    (
                        "reason".to_string(),
                        JsonValue::String("lock_timeout".to_string())
                    ),
                    ("retryable".to_string(), JsonValue::Bool(true)),
                ])
            );
        }
        Ok(_) => panic!("expected timeout while initialization is busy"),
    }
    drop(guard);
    assert_eq!(std::fs::read_dir(&scratch.0)?.count(), 0);
    Ok(())
}

#[test]
fn synthetic_hard_link_checks_the_open_lock_handle_before_write() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::fs::write(outside.join("original"), b"unchanged")?;
    if let Err(error) = std::fs::hard_link(outside.join("original"), root.join("a.lock")) {
        panic!("UNVERIFIED: hard-link fixture: {error}");
    }
    let adapter = store(&root);
    let events = RefCell::new(Vec::new());
    let result = acquire_inner(
        &adapter,
        Path::new("a.lock"),
        &options(),
        || Ok(()),
        &|event| events.borrow_mut().push(event),
    );
    assert_error(result, ErrorCode::Forbidden, "EUNSAFE");
    assert!(events.borrow().contains(&Phase::Inspect));
    assert!(events.borrow().contains(&Phase::LinkCount));
    assert!(!events.borrow().contains(&Phase::Create));
    assert!(!events.borrow().contains(&Phase::Write));
    assert_eq!(std::fs::read(root.join("a.lock"))?, b"unchanged");
    assert_eq!(std::fs::read(outside.join("original"))?, b"unchanged");
    assert_eq!(std::fs::read_dir(&root)?.count(), 1);
    assert_eq!(std::fs::read_dir(&outside)?.count(), 1);
    Ok(())
}

#[test]
fn injected_parent_swap_outside_root_does_not_create_outside() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::fs::create_dir(root.join("locks"))?;
    let store = store(&root);
    let events = RefCell::new(Vec::new());
    let mut after_swap = snapshot(&scratch.0)?;
    for (path, _) in &mut after_swap {
        if path == Path::new("root/locks") {
            *path = PathBuf::from("outside/moved");
        }
    }
    after_swap.sort();
    ROOT_OPENS.with(|trace| trace.borrow_mut().clear());
    let result = acquire_inner(
        &store,
        Path::new("locks/a.lock"),
        &options(),
        || {
            std::fs::rename(root.join("locks"), outside.join("moved"))
                .map_err(|_| unsafe_path())?;
            Ok(())
        },
        &|event| events.borrow_mut().push(event),
    );
    assert_error(result, ErrorCode::Forbidden, "EUNSAFE");
    assert_root_open(&store)?;
    assert_eq!(snapshot(&scratch.0)?, after_swap);
    assert!(!outside.join("moved/a.lock").exists());
    assert_eq!(std::fs::read_dir(outside.join("moved"))?.count(), 0);
    assert!(!events.borrow().contains(&Phase::Write));
    Ok(())
}

#[test]
fn injected_parent_swap_inside_root_leaves_at_most_one_empty_leaf() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::fs::create_dir(root.join("locks"))?;
    let store = store(&root);
    let events = RefCell::new(Vec::new());
    let after_swap = RefCell::new(Vec::new());
    ROOT_OPENS.with(|trace| trace.borrow_mut().clear());
    let result = acquire_inner(
        &store,
        Path::new("locks/a.lock"),
        &options(),
        || {
            std::fs::rename(root.join("locks"), root.join("moved")).map_err(|_| unsafe_path())?;
            std::fs::create_dir(root.join("locks")).map_err(|_| unsafe_path())?;
            *after_swap.borrow_mut() = snapshot(&scratch.0).map_err(|_| unsafe_path())?;
            Ok(())
        },
        &|event| events.borrow_mut().push(event),
    );
    assert_error(result, ErrorCode::Forbidden, "EUNSAFE");
    assert_root_open(&store)?;
    let mut expected = after_swap.borrow().clone();
    expected.push((PathBuf::from("root/locks/a.lock"), Vec::new()));
    expected.sort();
    assert_eq!(snapshot(&scratch.0)?, expected);
    assert_eq!(std::fs::read_dir(&outside)?.count(), 0);
    assert_eq!(std::fs::read_dir(root.join("moved"))?.count(), 0);
    let files: Vec<_> = std::fs::read_dir(root.join("locks"))?.collect::<Result<_, _>>()?;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file_name(), "a.lock");
    assert_eq!(std::fs::read(files[0].path())?, b"");
    assert!(!events.borrow().contains(&Phase::Write));
    Ok(())
}

fn snapshot(path: &Path) -> std::io::Result<Vec<(PathBuf, Vec<u8>)>> {
    fn visit(base: &Path, path: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) -> std::io::Result<()> {
        for item in std::fs::read_dir(path)? {
            let item = item?;
            let path = item.path();
            let rel = path
                .strip_prefix(base)
                .map_err(std::io::Error::other)?
                .to_path_buf();
            let ty = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata.file_type(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if ty.is_dir() {
                out.push((rel, Vec::new()));
                visit(base, &path, out)?;
            } else if ty.is_file() {
                out.push((rel, std::fs::read(&path)?));
            } else {
                out.push((rel, b"special".to_vec()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(path, path, &mut out)?;
    out.sort();
    Ok(out)
}

#[test]
fn unavailable_capability_all_accepted_names_and_errnos() -> std::io::Result<()> {
    use std::os::unix::ffi::OsStringExt;
    let names: Vec<PathBuf> = [
        "locks/audit-obligations.lock",
        "locks/a.lock",
        "locks/single.lock",
        "message-failures/m1.json.lock",
        "review-copy-sequences.lock",
        "budget/p1/reservations.jsonl.lock",
        "usage-pool-sources.lock",
        "locks/project-p.lock",
        "locks/project-q.lock",
        "locks/project-project_00000000000000000000000000000000.lock",
        "budget/p1/reservations.jsonl.lock",
        "locks/guidance-audit-700071.lock",
        "locks/gpu-window-audit-333a700071.lock",
        "message-failures/0123456789abcdef0123456789abcdef.json.lock",
        "review-copy-sequences.lock",
        "locks/approval-audit-700071.lock",
        "usage-pool-sources.lock",
        "locks/literal\\backslash.lock",
    ]
    .into_iter()
    .map(PathBuf::from)
    .chain(std::iter::once(PathBuf::from(
        std::ffi::OsString::from_vec(b"locks/nonunicode-\xff.lock".to_vec()),
    )))
    .collect();
    for errno in [libc::ENOSYS, libc::EINVAL] {
        for name in &names {
            let scratch = Scratch::new()?;
            let root = scratch.0.join("root");
            std::fs::create_dir_all(root.join("locks"))?;
            std::fs::create_dir_all(root.join("budget/p1"))?;
            std::fs::create_dir(root.join("message-failures"))?;
            if name == Path::new("locks/single.lock") {
                std::fs::write(root.join(name), b"preserved")?;
            }
            let before = snapshot(&scratch.0)?;
            let adapter = store(&root);
            let late = Cell::new(false);
            let events = RefCell::new(Vec::new());
            let result = super::acquire_with_capability(
                &adapter,
                name,
                &options(),
                || {
                    late.set(true);
                    Ok(())
                },
                &|phase| events.borrow_mut().push(phase),
                &|root, _| {
                    super::capability_with(root, |_| Err(std::io::Error::from_raw_os_error(errno)))
                },
            );
            assert_error(
                result,
                ErrorCode::Unsupported,
                "filesystem_boundary_unavailable",
            );
            assert!(!late.get(), "late injection ran: {name:?}");
            assert!(!events.borrow().contains(&Phase::Create));
            assert!(!events.borrow().contains(&Phase::Write));
            assert_eq!(snapshot(&scratch.0)?, before, "{name:?} errno {errno}");
            assert!(
                adapter
                    .lock_root
                    .lock()
                    .map_err(|_| std::io::Error::other("poisoned"))?
                    .is_some()
            );
        }
    }
    Ok(())
}

#[test]
fn unavailable_binding_replacement_and_each_nul_request() -> std::io::Result<()> {
    let names = [
        "locks/project-p\0q.lock",
        "locks/project-p\0q.lock",
        "locks/project-p\0q.lock",
        "locks/project-p\0q.lock",
        "locks/project-p\0q.lock",
        "locks/p\0q-project_00000000000000000000000000000000.lock",
        "budget/p\0q/reservations.jsonl.lock",
    ];
    for name in names {
        let scratch = Scratch::new()?;
        let root = scratch.0.join("root");
        std::fs::create_dir_all(root.join("locks"))?;
        std::fs::create_dir(root.join("budget"))?;
        let adapter = store(&root);
        let events = RefCell::new(Vec::new());
        let probe = |root: &std::fs::File, _| {
            super::capability_with(root, |_| {
                Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
            })
        };
        let callback = Cell::new(false);
        let run_nul = |s: &super::FileStore| {
            events.borrow_mut().clear();
            assert_error(
                super::acquire_with_capability(
                    s,
                    Path::new(name),
                    &options(),
                    || {
                        callback.set(true);
                        Ok(())
                    },
                    &|p| events.borrow_mut().push(p),
                    &probe,
                ),
                ErrorCode::InvalidInput,
                "lock_path_invalid",
            );
            assert!(events.borrow().is_empty());
            assert!(!callback.get());
        };
        let before = snapshot(&scratch.0)?;
        run_nul(&adapter);
        assert_eq!(snapshot(&scratch.0)?, before);
        assert_error(
            super::acquire_with_capability(
                &adapter,
                Path::new("binding.lock"),
                &options(),
                || Ok(()),
                &|_| {},
                &probe,
            ),
            ErrorCode::Unsupported,
            "filesystem_boundary_unavailable",
        );
        assert!(
            adapter
                .lock_root
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .is_some()
        );
        assert_eq!(snapshot(&scratch.0)?, before);
        run_nul(&adapter);
        assert_eq!(snapshot(&scratch.0)?, before);
        std::fs::rename(&root, scratch.0.join("old"))?;
        std::fs::create_dir(&root)?;
        let replaced = snapshot(&scratch.0)?;
        assert_error(
            super::acquire_with_capability(
                &adapter,
                Path::new("binding.lock"),
                &options(),
                || Ok(()),
                &|_| {},
                &probe,
            ),
            ErrorCode::Forbidden,
            "EUNSAFE",
        );
        assert_eq!(snapshot(&scratch.0)?, replaced);
    }
    Ok(())
}

#[test]
fn unavailable_capability_preserves_earlier_refusals() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::os::unix::fs::symlink(&outside, root.join("escape"))?;
    let adapter = store(&root);
    let called = Cell::new(false);
    let probe = |_: &std::fs::File, _| {
        called.set(true);
        Ok(false)
    };
    let before = snapshot(&scratch.0)?;
    for (name, code, reason) in [
        (
            PathBuf::from("a/../b"),
            ErrorCode::InvalidInput,
            "lock_path_invalid",
        ),
        (outside.join("x.lock"), ErrorCode::Forbidden, "EUNSAFE"),
        (
            PathBuf::from("escape/a.lock"),
            ErrorCode::Forbidden,
            "EUNSAFE",
        ),
    ] {
        let phases = RefCell::new(Vec::new());
        assert_error(
            super::acquire_with_capability(
                &adapter,
                &name,
                &options(),
                || Ok(()),
                &|phase| phases.borrow_mut().push(phase),
                &probe,
            ),
            code,
            reason,
        );
        assert!(!called.get());
        assert_eq!(snapshot(&scratch.0)?, before);
    }
    assert!(matches!(
        super::open_error(
            std::io::Error::from_raw_os_error(libc::EACCES),
            Path::new("a.lock")
        ),
        super::OpenError::Retry
    ));
    Ok(())
}

#[test]
fn injected_parent_swap_outside_root_with_symlink_is_refused() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::fs::create_dir(root.join("locks"))?;
    let store = store(&root);
    let events = RefCell::new(Vec::new());
    let result = acquire_inner(
        &store,
        Path::new("locks/a.lock"),
        &options(),
        || {
            std::fs::rename(root.join("locks"), outside.join("moved"))
                .map_err(|_| unsafe_path())?;
            if let Err(error) =
                std::os::unix::fs::symlink(outside.join("moved"), root.join("locks"))
            {
                panic!("UNVERIFIED: symlink fixture: {error}");
            }
            Ok(())
        },
        &|event| events.borrow_mut().push(event),
    );
    assert_error(result, ErrorCode::Forbidden, "EUNSAFE");
    assert!(!outside.join("moved/a.lock").exists());
    assert_eq!(std::fs::read_dir(outside.join("moved"))?.count(), 0);
    assert!(!events.borrow().contains(&Phase::Write));
    Ok(())
}

#[test]
fn existing_leaf_inspections_use_retained_root_and_whole_name() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    std::fs::create_dir_all(root.join("locks"))?;
    std::fs::write(root.join("locks/a.lock"), b"")?;
    let adapter = store(&root);
    INSPECTION_OPENS.with(|trace| trace.borrow_mut().clear());
    let held = acquire_inner(
        &adapter,
        Path::new("locks/a.lock"),
        &options(),
        || Ok(()),
        &|_| {},
    )
    .map_err(|_| std::io::Error::other("ordinary acquisition refused"))?;
    drop(held);
    let guard = adapter
        .lock_root
        .lock()
        .map_err(|_| std::io::Error::other("poisoned"))?;
    let identity = guard
        .as_ref()
        .and_then(|r| r.lineage.last())
        .ok_or_else(|| std::io::Error::other("root absent"))?
        .identity;
    let flags = rustix::fs::ResolveFlags::BENEATH
        | rustix::fs::ResolveFlags::NO_SYMLINKS
        | rustix::fs::ResolveFlags::NO_MAGICLINKS;
    INSPECTION_OPENS.with(|trace| {
        let trace = trace.borrow();
        assert!(trace.len() >= 3);
        for item in trace.iter() {
            assert_eq!(
                item,
                &(identity, PathBuf::from("locks/a.lock"), flags.bits())
            );
        }
    });
    assert_eq!(std::fs::read(root.join("locks/a.lock"))?, b"");
    Ok(())
}

#[test]
fn six_conforming_controls_report_exact_owner_token_on_reacquire() -> std::io::Result<()> {
    let scratch = Scratch::new()?;
    let root = scratch.0.join("root");
    std::fs::create_dir_all(root.join("locks"))?;
    std::fs::create_dir(root.join("message-failures"))?;
    let adapter = store(&root);
    let nul = "p\0q";
    let hex = |text: &str| {
        text.as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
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
    for name in names {
        for _ in 0..2 {
            let held = acquire_inner(&adapter, Path::new(&name), &options(), || Ok(()), &|_| {})
                .map_err(|_| std::io::Error::other("control acquisition refused"))?;
            assert!(!held.inner._token.is_empty());
            #[cfg(not(windows))]
            assert_eq!(
                std::fs::read(root.join(&name))?,
                held.inner._token.as_bytes()
            );
            #[cfg(windows)]
            wefton_state_ports::store::AdvisoryLock::touch(&held)
                .map_err(|_| std::io::Error::other("owner token verification failed"))?;
            wefton_state_ports::store::AdvisoryLock::release(Box::new(held))
                .map_err(|_| std::io::Error::other("release refused"))?;
            assert_eq!(std::fs::read(root.join(&name))?, b"");
        }
    }
    Ok(())
}

#[test]
fn lock_sweep_race_waiter_retries() {
    let root = tempfile::tempdir().unwrap();
    let adapter = store(root.path());
    let name = Path::new("message-failures/orphan.json.lock");
    let path = root.path().join(name);
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    let sweep = std::fs::File::create(&path).unwrap();
    sweep.try_lock().unwrap();
    let links = Cell::new(0);
    let writes = Cell::new(0);
    let lock = acquire_inner(
        &adapter,
        name,
        &LockOptions {
            timeout: Duration::from_secs(2),
            ..options()
        },
        || Ok(()),
        &|phase| match phase {
            Phase::LinkCount => {
                links.set(links.get() + 1);
                if links.get() == 2 {
                    // The waiter opened the leaf. Finish the orphan sweep while
                    // still holding the original, then let the waiter continue.
                    std::fs::remove_file(&path).unwrap();
                    sweep.unlock().unwrap();
                }
            }
            Phase::Write => writes.set(writes.get() + 1),
            _ => {}
        },
    )
    .expect("waiter must acquire the current leaf");
    assert_eq!(writes.get(), 1);
    assert_eq!(sweep.metadata().unwrap().len(), 0);
    let current = std::fs::File::open(&path).unwrap();
    assert!(matches!(
        current.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(lock);
    current.try_lock().unwrap();
}

#[test]
fn self_live_lock_not_removed() {
    let root = tempfile::tempdir().unwrap();
    let adapter = store(root.path());
    let name = Path::new("message-failures/live.json.lock");
    let path = root.path().join(name);
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    let old = std::fs::File::create(&path).unwrap();
    old.try_lock().unwrap();
    let successor = RefCell::new(None::<std::fs::File>);
    let attempts = Cell::new(0);
    let lock = acquire_inner(
        &adapter,
        name,
        &LockOptions {
            timeout: Duration::from_secs(2),
            ..options()
        },
        || Ok(()),
        &|phase| match phase {
            Phase::BeforeLock => {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 1 {
                    std::fs::remove_file(&path).unwrap();
                    old.unlock().unwrap();
                    let next = std::fs::File::create(&path).unwrap();
                    next.try_lock().unwrap();
                    *successor.borrow_mut() = Some(next);
                } else if attempts.get() == 3 {
                    successor.borrow().as_ref().unwrap().unlock().unwrap();
                }
            }
            Phase::Write => assert_eq!(attempts.get(), 3, "two holders"),
            _ => {}
        },
    )
    .expect("wait for the successor to release the replacement leaf");
    assert_eq!(old.metadata().unwrap().len(), 0);
    let successor = successor.into_inner().unwrap();
    assert!(matches!(
        successor.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(lock);
    successor.try_lock().unwrap();
    assert!(path.is_file());
}

#[test]
fn sweep_between_inspection_and_open_obeys_the_original_deadline() {
    let root = tempfile::tempdir().unwrap();
    let name = Path::new("orphan.json.lock");
    let path = root.path().join(name);
    std::fs::write(&path, []).unwrap();
    let error = acquire_inner(
        &store(root.path()),
        name,
        &options(),
        || {
            std::fs::remove_file(&path).unwrap();
            Ok(())
        },
        &|phase| assert_ne!(phase, Phase::Write),
    )
    .unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("lock_timeout".into())
    );
    assert!(!path.exists());
}

#[test]
fn sweep_between_stat_and_inspection_reopens_from_the_bound_parent() {
    let root = tempfile::tempdir().unwrap();
    let name = Path::new("orphan.json.lock");
    let path = root.path().join(name);
    std::fs::write(&path, []).unwrap();
    let result = super::acquire_with_capability(
        &store(root.path()),
        name,
        &LockOptions {
            timeout: Duration::from_secs(2),
            ..options()
        },
        || Ok(()),
        &|_| {},
        &|root, create| {
            if !create {
                std::fs::remove_file(&path).unwrap();
            }
            super::capability(root, create)
        },
    );
    assert!(result.is_ok(), "{result:?}");
    assert!(path.is_file());
}

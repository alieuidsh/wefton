use super::{OpenError, Phase, acquire_with_capability, capability, unsafe_path};
use crate::st_store::{FileStoreOptions, open_file_store};
use std::cell::Cell;
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::LockOptions;

fn options() -> LockOptions {
    LockOptions {
        timeout: Duration::ZERO,
        stale_after: Duration::ZERO,
    }
}
fn store(root: &Path) -> super::FileStore {
    open_file_store(FileStoreOptions {
        dir: root.to_path_buf(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    })
}
struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new(label: &str) -> std::io::Result<Self> {
        let path =
            std::env::temp_dir().join(format!("wefton-lock-r5-{label}-{}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn refused(result: super::LockResult, code: ErrorCode, expected: &[(&str, JsonValue)]) {
    match result {
        Err(mut error) => {
            assert_eq!(error.code, code);
            if let Some(JsonValue::String(path)) = error.details.remove("path") {
                assert!(!path.is_empty() && !std::path::Path::new(&path).is_absolute());
            }
            let details = expected
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect();
            assert_eq!(error.details, details);
        }
        Ok(_) => panic!("expected refusal"),
    }
}
#[test]
fn root_search_denial_during_capability_preflight_is_timeout() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let status = std::fs::read_to_string("/proc/self/status").map_err(|error| {
        std::io::Error::other(format!("UNVERIFIED: cannot read effective uid: {error}"))
    })?;
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|value| value.split_whitespace().nth(1))
        .ok_or_else(|| std::io::Error::other("UNVERIFIED: effective uid missing"))?;
    assert_ne!(
        uid, "0",
        "UNVERIFIED: root cannot prove a search-permission denial"
    );
    let scratch = Scratch::new("permissions")?;
    let root = scratch.0.join("root");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("a.lock"), b"preserved")?;
    let adapter = store(&root);
    let reached = Cell::new(false);
    let changed = Cell::new(false);
    let allowed = Cell::new(false);
    let probe = |handle: &std::fs::File, create: bool| {
        reached.set(true);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| super::open_error(error, Path::new("a.lock")))?;
        changed.set(true);
        let result = capability(handle, create);
        allowed.set(std::fs::metadata(root.join("a.lock")).is_ok());
        result
    };
    let result = acquire_with_capability(
        &adapter,
        Path::new("a.lock"),
        &options(),
        || Err(unsafe_path()),
        &|_: Phase| {},
        &probe,
    );
    if changed.get() {
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    }
    assert!(reached.get(), "fixture did not reach the preflight");
    assert!(
        changed.get(),
        "UNVERIFIED: fixture could not remove root search permission"
    );
    assert!(
        !allowed.get(),
        "UNVERIFIED: search permission cannot be denied to this process"
    );
    refused(
        result,
        ErrorCode::IoError,
        &[
            ("reason", JsonValue::String("lock_timeout".into())),
            ("retryable", JsonValue::Bool(true)),
        ],
    );
    assert_eq!(std::fs::read(root.join("a.lock"))?, b"preserved");
    Ok(())
}

#[test]
fn hard_links_refuse_before_unavailable_or_nonwritable_open() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for unavailable in [true, false] {
        let label = if unavailable {
            "hard-unavailable"
        } else {
            "hard-readonly"
        };
        let scratch = Scratch::new(label)?;
        let root = scratch.0.join("root");
        std::fs::create_dir(&root)?;
        let original = scratch.0.join("original");
        std::fs::write(&original, b"original bytes")?;
        std::fs::hard_link(&original, root.join("a.lock")).map_err(|error| {
            std::io::Error::other(format!("UNVERIFIED: hard-link fixture: {error}"))
        })?;
        if !unavailable {
            std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o444))?;
        }
        let adapter = store(&root);
        let called = Cell::new(false);
        let result = acquire_with_capability(
            &adapter,
            Path::new("a.lock"),
            &options(),
            || Err(unsafe_path()),
            &|_| {},
            &|root, create| {
                called.set(true);
                if unavailable {
                    Ok(false)
                } else {
                    capability(root, create)
                }
            },
        );
        refused(
            result,
            ErrorCode::Forbidden,
            &[("reason", JsonValue::String("EUNSAFE".into()))],
        );
        assert!(called.get());
        assert_eq!(std::fs::read(&original)?, b"original bytes");
        assert_eq!(std::fs::read(root.join("a.lock"))?, b"original bytes");
        assert_eq!(std::fs::read_dir(&root)?.count(), 1);
        assert_eq!(std::fs::read_dir(&scratch.0)?.count(), 2);
    }
    Ok(())
}

#[test]
fn empty_probe_classifies_errnos_without_permission_inference() -> std::io::Result<()> {
    let scratch = Scratch::new("probe-errors")?;
    let handle = std::fs::File::open(&scratch.0)?;
    for (errno, expected) in [
        (libc::ENOENT, 1),
        (libc::ENOSYS, 0),
        (libc::EINVAL, 0),
        (libc::EACCES, 2),
        (libc::EPERM, 2),
        (libc::EIO, 2),
    ] {
        let outcome =
            super::capability_with(&handle, |_| Err(std::io::Error::from_raw_os_error(errno)));
        let actual = match outcome {
            Ok(true) => 1,
            Ok(false) => 0,
            Err(OpenError::Retry) => 2,
            Err(OpenError::Refused(_)) => 3,
        };
        assert_eq!(actual, expected, "errno {errno}");
    }
    Ok(())
}

#[test]
fn empty_probe_is_independent_of_root_search_permission() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let status = std::fs::read_to_string("/proc/self/status")?;
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|value| value.split_whitespace().nth(1))
        .ok_or_else(|| std::io::Error::other("UNVERIFIED: effective uid missing"))?;
    assert_ne!(
        uid, "0",
        "UNVERIFIED: root cannot prove search-permission denial"
    );
    let scratch = Scratch::new("probe-permissions")?;
    let root = scratch.0.join("root");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("a"), b"unchanged")?;
    let handle = std::fs::File::open(&root)?;
    let classify = |result| match result {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(OpenError::Retry) => 2,
        Err(OpenError::Refused(_)) => 3,
    };
    let before = [false, true].map(|create| classify(capability(&handle, create)));
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o600)).map_err(|error| {
        std::io::Error::other(format!(
            "UNVERIFIED: cannot remove search permission: {error}"
        ))
    })?;
    let denied = std::fs::metadata(root.join("a")).is_err();
    let during = [false, true].map(|create| classify(capability(&handle, create)));
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    let after = [false, true].map(|create| classify(capability(&handle, create)));
    assert!(denied, "UNVERIFIED: process can still search the root");
    assert_eq!(before, during);
    assert_eq!(during, after);
    assert_eq!(std::fs::read(root.join("a"))?, b"unchanged");
    Ok(())
}

#[test]
fn unavailable_single_link_is_inspected_before_refusal() -> std::io::Result<()> {
    let scratch = Scratch::new("single-unavailable")?;
    let root = scratch.0.join("root");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("a.lock"), b"unchanged")?;
    let result = acquire_with_capability(
        &store(&root),
        Path::new("a.lock"),
        &options(),
        || Err(unsafe_path()),
        &|_| {},
        &|_, _| Ok(false),
    );
    refused(
        result,
        ErrorCode::Unsupported,
        &[(
            "reason",
            JsonValue::String("filesystem_boundary_unavailable".into()),
        )],
    );
    assert_eq!(std::fs::read(root.join("a.lock"))?, b"unchanged");
    assert_eq!(std::fs::read_dir(&root)?.count(), 1);
    Ok(())
}

#[test]
fn unavailable_probe_still_fstats_swapped_hard_link() -> std::io::Result<()> {
    let scratch = Scratch::new("late-hard-link")?;
    let root = scratch.0.join("root");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("a.lock"), b"initial")?;
    std::fs::write(scratch.0.join("original"), b"preserved")?;
    let injected = Cell::new(false);
    let result = acquire_with_capability(
        &store(&root),
        Path::new("a.lock"),
        &options(),
        || Err(unsafe_path()),
        &|_| {},
        &|_, _| {
            std::fs::remove_file(root.join("a.lock"))
                .map_err(|error| super::open_error(error, Path::new("a.lock")))?;
            std::fs::hard_link(scratch.0.join("original"), root.join("a.lock"))
                .map_err(|error| super::open_error(error, Path::new("a.lock")))?;
            injected.set(true);
            Ok(false)
        },
    );
    assert!(injected.get(), "UNVERIFIED: hard-link swap fixture failed");
    refused(
        result,
        ErrorCode::Forbidden,
        &[("reason", JsonValue::String("EUNSAFE".into()))],
    );
    assert_eq!(std::fs::read(scratch.0.join("original"))?, b"preserved");
    assert_eq!(std::fs::read(root.join("a.lock"))?, b"preserved");
    assert_eq!(std::fs::read_dir(&root)?.count(), 1);
    assert_eq!(std::fs::read_dir(&scratch.0)?.count(), 2);
    Ok(())
}

thread_local! {
    static PARENT_INSPECTIONS: std::cell::RefCell<Vec<(super::Identity, std::ffi::OsString)>> = const { std::cell::RefCell::new(Vec::new()) };
}
pub(super) fn trace_parent_inspection(
    parent: &std::fs::File,
    leaf: &std::ffi::OsStr,
) -> Result<(), OpenError> {
    let identity = super::identity(parent, false).map_err(OpenError::Refused)?;
    PARENT_INSPECTIONS.with(|trace| trace.borrow_mut().push((identity, leaf.to_os_string())));
    Ok(())
}
fn snapshot(root: &Path) -> std::io::Result<Vec<(std::path::PathBuf, Vec<u8>)>> {
    use std::os::unix::ffi::OsStrExt;
    fn visit(
        root: &Path,
        dir: &Path,
        items: &mut Vec<(std::path::PathBuf, Vec<u8>)>,
    ) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)
            .map_err(|e| std::io::Error::other(format!("read_dir {dir:?}: {e}")))?
        {
            let path = entry
                .map_err(|e| std::io::Error::other(format!("entry {dir:?}: {e}")))?
                .path();
            let name = path
                .strip_prefix(root)
                .map_err(std::io::Error::other)?
                .to_path_buf();
            let ty = std::fs::symlink_metadata(&path)
                .map_err(|e| std::io::Error::other(format!("metadata {path:?}: {e}")))?
                .file_type();
            if ty.is_symlink() {
                let mut bytes = b"link:".to_vec();
                bytes.extend(
                    std::fs::read_link(&path)
                        .map_err(|e| std::io::Error::other(format!("read_link {path:?}: {e}")))?
                        .as_os_str()
                        .as_bytes(),
                );
                items.push((name, bytes));
            } else if ty.is_dir() {
                items.push((name, b"dir".to_vec()));
                visit(root, &path, items)?;
            } else {
                let mut bytes = b"file:".to_vec();
                bytes.extend(
                    std::fs::read(&path)
                        .map_err(|e| std::io::Error::other(format!("read {path:?}: {e}")))?,
                );
                items.push((name, bytes));
            }
        }
        Ok(())
    }
    let mut items = Vec::new();
    visit(root, root, &mut items)?;
    items.sort();
    Ok(items)
}
#[test]
fn unavailable_parent_swap_refuses_without_following_replacement_symlink() -> std::io::Result<()> {
    let scratch = Scratch::new("outside-swap")?;
    let root = scratch.0.join("root");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::fs::create_dir(root.join("locks"))?;
    std::fs::write(root.join("locks/a.lock"), b"preserved owner")?;
    std::fs::write(outside.join("other"), b"outside bytes")?;
    let original = std::fs::File::open(root.join("locks"))?;
    let expected_parent =
        super::identity(&original, false).map_err(|_| std::io::Error::other("parent identity"))?;
    let after_swap = std::cell::RefCell::new(None);
    let snapshot_error = std::cell::RefCell::new(None);
    let injected = Cell::new(false);
    let late_open = Cell::new(false);
    PARENT_INSPECTIONS.with(|trace| trace.borrow_mut().clear());
    let result = acquire_with_capability(
        &store(&root),
        Path::new("locks/a.lock"),
        &options(),
        || {
            late_open.set(true);
            Ok(())
        },
        &|_| {},
        &|_, _| {
            std::fs::rename(root.join("locks"), outside.join("moved"))
                .map_err(|error| super::open_error(error, Path::new("locks/a.lock")))?;
            std::os::unix::fs::symlink(outside.join("moved"), root.join("locks"))
                .map_err(|error| super::open_error(error, Path::new("locks/a.lock")))?;
            injected.set(true);
            match (snapshot(&root), snapshot(&outside)) {
                (Ok(r), Ok(o)) => *after_swap.borrow_mut() = Some((r, o)),
                (Err(error), _) | (_, Err(error)) => {
                    *snapshot_error.borrow_mut() = Some(error.to_string())
                }
            }
            Ok(false)
        },
    );
    assert!(injected.get(), "UNVERIFIED: injected swap failed");
    refused(
        result,
        ErrorCode::Forbidden,
        &[("reason", JsonValue::String("EUNSAFE".into()))],
    );
    assert!(!late_open.get());
    PARENT_INSPECTIONS.with(|trace| {
        assert_eq!(
            trace.borrow().as_slice(),
            &[(expected_parent, "a.lock".into())]
        )
    });
    let expected = match after_swap.into_inner() {
        Some(snapshots) => snapshots,
        None => {
            return Err(std::io::Error::other(format!(
                "UNVERIFIED: post-swap snapshot failed: {:?}",
                snapshot_error.into_inner()
            )));
        }
    };
    assert_eq!(snapshot(&root)?, expected.0);
    assert_eq!(snapshot(&outside)?, expected.1);
    assert_eq!(
        std::fs::read(outside.join("moved/a.lock"))?,
        b"preserved owner"
    );
    Ok(())
}

#[test]
fn swept_leaf_replaced_between_inspection_and_open_is_rechecked() {
    let dir = tempfile::tempdir().unwrap();
    let name = Path::new("orphan.json.lock");
    let path = dir.path().join(name);
    std::fs::write(&path, []).unwrap();
    let opened = Cell::new(0);
    let lock = super::acquire_inner(
        &store(dir.path()),
        name,
        &LockOptions {
            timeout: Duration::from_secs(2),
            ..options()
        },
        || {
            opened.set(opened.get() + 1);
            if opened.get() == 1 {
                std::fs::remove_file(&path).unwrap();
                std::fs::write(&path, []).unwrap();
            }
            Ok(())
        },
        &|phase| {
            if phase == Phase::Write {
                assert_eq!(opened.get(), 2);
            }
        },
    )
    .expect("recheck the replacement");
    assert_eq!(opened.get(), 2);
    drop(lock);
}

#[test]
fn moved_parent_with_existing_lock_is_not_a_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let name = Path::new("locks/a.lock");
    std::fs::create_dir(dir.path().join("locks")).unwrap();
    std::fs::write(dir.path().join(name), []).unwrap();
    let result = super::acquire_inner(
        &store(dir.path()),
        name,
        &options(),
        || {
            std::fs::rename(dir.path().join("locks"), dir.path().join("moved")).unwrap();
            Ok(())
        },
        &|phase| assert_ne!(phase, Phase::Write),
    );
    refused(
        result,
        ErrorCode::Forbidden,
        &[("reason", JsonValue::String("EUNSAFE".into()))],
    );
}

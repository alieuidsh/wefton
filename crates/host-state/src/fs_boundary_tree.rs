use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

#[cfg(any(test, windows))]
pub(crate) fn no_replace_unavailable() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("no_replace_rename_unavailable".to_string()),
    );
    wefton_error(
        ErrorCode::Unsupported,
        "no-replace rename is unavailable",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[cfg(test)]
pub(crate) fn guarded_noreplace<P, F>(probe: P, operation: F) -> Result<(), WeftonError>
where
    P: FnOnce() -> bool,
    F: FnOnce() -> Result<(), WeftonError>,
{
    if !probe() {
        return Err(no_replace_unavailable());
    }
    operation()
}

pub(crate) fn tree_error(code: ErrorCode, reason: Option<&str>, message: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    if let Some(reason) = reason {
        details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    }
    wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn private_name() -> Result<String, WeftonError> {
    use std::fmt::Write;
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| crate::fs_boundary::unsafe_path())?;
    let mut name = String::from(".wefton-tree-");
    for byte in random {
        write!(&mut name, "{byte:02x}").map_err(|_| crate::fs_boundary::unsafe_path())?;
    }
    Ok(name)
}

pub(crate) fn identity_mismatch() -> WeftonError {
    tree_error(
        ErrorCode::Forbidden,
        Some("entry_identity_mismatch"),
        "directory identity does not match",
    )
}

#[cfg(target_os = "linux")]
fn pinned_stat(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
) -> Result<rustix::fs::Stat, WeftonError> {
    rustix::fs::statat(parent, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|_| identity_mismatch())
}

#[cfg(target_os = "linux")]
fn same_stat(a: &rustix::fs::Stat, b: &rustix::fs::Stat) -> bool {
    a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && (a.st_mode & libc::S_IFMT) == (b.st_mode & libc::S_IFMT)
}

#[cfg(target_os = "linux")]
fn walk_tree_fd(
    parent: &std::fs::File,
    allow_links: bool,
    changed: &mut bool,
) -> Result<(), WeftonError> {
    use std::os::fd::AsRawFd;
    let path = format!("/proc/self/fd/{}", parent.as_raw_fd());
    let mut entries = Vec::new();
    for item in std::fs::read_dir(path).map_err(|e| crate::fs_boundary::io_error(&e))? {
        let name = item
            .map_err(|e| crate::fs_boundary::io_error(&e))?
            .file_name();
        let stat = pinned_stat(parent, &name)?;
        entries.push((name, stat));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, recorded) in entries {
        let kind = recorded.st_mode & libc::S_IFMT;
        let flags = if kind == libc::S_IFLNK {
            if !allow_links {
                return Err(crate::fs_boundary::unsafe_path());
            }
            rustix::fs::AtFlags::empty()
        } else if kind == libc::S_IFDIR || kind == libc::S_IFREG {
            let mut flags = rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NONBLOCK;
            if kind == libc::S_IFDIR {
                flags |= rustix::fs::OFlags::DIRECTORY;
            }
            let opened =
                rustix::fs::openat(parent, name.as_os_str(), flags, rustix::fs::Mode::empty())
                    .map_err(|_| identity_mismatch())?;
            let file = std::fs::File::from(opened);
            let opened_stat = rustix::fs::fstat(&file).map_err(|_| identity_mismatch())?;
            if !same_stat(&recorded, &opened_stat)
                || (kind == libc::S_IFREG && opened_stat.st_nlink != 1)
            {
                return Err(identity_mismatch());
            }
            if !same_stat(&recorded, &pinned_stat(parent, &name)?) {
                return Err(identity_mismatch());
            }
            if kind == libc::S_IFDIR {
                walk_tree_fd(&file, allow_links, changed)?;
                rustix::fs::AtFlags::REMOVEDIR
            } else {
                rustix::fs::AtFlags::empty()
            }
        } else {
            return Err(crate::fs_boundary::unsafe_path());
        };
        if !same_stat(&recorded, &pinned_stat(parent, &name)?) {
            return Err(identity_mismatch());
        }
        rustix::fs::unlinkat(parent, name.as_os_str(), flags).map_err(|e| {
            crate::fs_boundary::io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()))
        })?;
        *changed = true;
    }
    Ok(())
}

#[cfg(not(windows))]
fn tree_restore_failed() -> WeftonError {
    tree_error(
        ErrorCode::IoError,
        Some("restore_failed"),
        "staged tree could not be restored",
    )
}

#[cfg(not(windows))]
pub(crate) fn restore_unopened_at(
    lease: &crate::fs_boundary::BoundaryLease,
    original: &std::path::Path,
    staged: &std::path::Path,
    parent_lease: bool,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::filesystem::PinnedEntry;
    if parent_lease {
        lease.check().map_err(|_| tree_restore_failed())?;
    } else {
        lease.check_parents().map_err(|_| tree_restore_failed())?;
    }
    match std::fs::symlink_metadata(original) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(tree_restore_failed()),
    }
    #[cfg(target_os = "linux")]
    {
        let parent = lease._handles.last().ok_or_else(tree_restore_failed)?;
        let staged_name = staged.file_name().ok_or_else(tree_restore_failed)?;
        let original_name = original.file_name().ok_or_else(tree_restore_failed)?;
        let before = rustix::fs::statat(
            parent.as_ref(),
            staged_name,
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|_| tree_restore_failed())?;
        let after = rustix::fs::statat(
            parent.as_ref(),
            staged_name,
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|_| tree_restore_failed())?;
        if !same_stat(&before, &after) {
            return Err(tree_restore_failed());
        }
        rustix::fs::renameat_with(
            parent.as_ref(),
            staged_name,
            parent.as_ref(),
            original_name,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|_| tree_restore_failed())?;
        Ok(before.st_mode & libc::S_IFMT == libc::S_IFDIR)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeRemoval {
    Ordinary,
    ExpectIdentity,
}

#[cfg(target_os = "linux")]
fn stage_tree_with<F, D, R>(
    boundary: &crate::fs_boundary::HostBoundary,
    relative: &std::path::Path,
    expected: &wefton_state_ports::filesystem::EntryIdentity,
    mode: TreeRemoval,
    after_stage: F,
    before_descent: D,
    restore: R,
) -> Result<bool, WeftonError>
where
    F: FnOnce(&std::path::Path, &std::path::Path),
    D: FnOnce(&std::path::Path),
    R: FnOnce(
        &crate::fs_boundary::BoundaryLease,
        &std::path::Path,
        &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<(), WeftonError>,
{
    use wefton_state_ports::filesystem::{EntryKind, LeaseOptions, PinnedEntry};
    if crate::fs_boundary::relative_parts(relative)?.is_empty() {
        return Err(crate::fs_boundary::unsafe_path());
    }
    let lease = boundary.make_lease(
        relative,
        &LeaseOptions {
            allow_missing: true,
            directory: false,
        },
    )?;
    let Some(actual) = lease.identity() else {
        lease.check()?;
        return Ok(false);
    };
    if actual.kind != EntryKind::Directory {
        return Err(crate::fs_boundary::unsafe_path());
    }
    lease.check()?;
    let name = private_name()?;
    let staged_path = lease
        .path
        .parent()
        .ok_or_else(crate::fs_boundary::unsafe_path)?
        .join(&name);
    #[cfg(target_os = "linux")]
    {
        let fd = lease
            ._handles
            .last()
            .ok_or_else(crate::fs_boundary::unsafe_path)?;
        let original = lease
            .path
            .file_name()
            .ok_or_else(crate::fs_boundary::unsafe_path)?;
        rustix::fs::renameat_with(
            fd.as_ref(),
            original,
            fd.as_ref(),
            name.as_str(),
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|e| {
            crate::fs_boundary::io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()))
        })?;
    }
    after_stage(&lease.path, &staged_path);
    #[cfg(target_os = "linux")]
    let (staged, staged_handle) = {
        let fd = lease
            ._handles
            .last()
            .ok_or_else(crate::fs_boundary::unsafe_path)?;
        let flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC;
        let opened = match rustix::fs::openat(
            fd.as_ref(),
            name.as_str(),
            flags,
            rustix::fs::Mode::empty(),
        ) {
            Ok(opened) => opened,
            Err(error) => {
                let was_directory = restore_unopened_at(&lease, &lease.path, &staged_path, false)?;
                if was_directory {
                    return Err(crate::fs_boundary::io_error(
                        &std::io::Error::from_raw_os_error(error.raw_os_error()),
                    ));
                }
                return Err(identity_mismatch());
            }
        };
        let file = std::fs::File::from(opened);
        let identity = match crate::fs_identity::identity_of(&file) {
            Ok((identity, _)) => identity,
            Err(error) => {
                let was_directory = restore_unopened_at(&lease, &lease.path, &staged_path, false)?;
                if was_directory {
                    return Err(error);
                }
                return Err(identity_mismatch());
            }
        };
        (identity, file)
    };
    if !crate::fs_identity::same_entry(&staged, expected) {
        restore(&lease, &staged_path, &staged)?;
        return Err(tree_error(
            ErrorCode::Forbidden,
            Some("entry_identity_mismatch"),
            "directory identity does not match",
        ));
    }
    before_descent(&staged_path);
    let mut changed = false;
    #[cfg(target_os = "linux")]
    let result = (|| {
        let parent = lease
            ._handles
            .last()
            .ok_or_else(crate::fs_boundary::unsafe_path)?;
        let stat = pinned_stat(parent.as_ref(), std::ffi::OsStr::new(&name))?;
        let opened_stat = rustix::fs::fstat(&staged_handle).map_err(|_| identity_mismatch())?;
        if !same_stat(&stat, &opened_stat) {
            return Err(identity_mismatch());
        }
        walk_tree_fd(&staged_handle, mode == TreeRemoval::Ordinary, &mut changed)?;
        if !same_stat(
            &stat,
            &pinned_stat(parent.as_ref(), std::ffi::OsStr::new(&name))?,
        ) {
            return Err(identity_mismatch());
        }
        rustix::fs::unlinkat(
            parent.as_ref(),
            name.as_str(),
            rustix::fs::AtFlags::REMOVEDIR,
        )
        .map_err(|e| {
            crate::fs_boundary::io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()))
        })?;
        Ok(())
    })();
    if let Err(error) = result {
        restore(&lease, &staged_path, &staged)?;
        return if changed {
            Err(tree_error(
                ErrorCode::IoError,
                None,
                "tree removal was incomplete",
            ))
        } else {
            Err(error)
        };
    }
    Ok(true)
}

#[cfg(windows)]
use crate::fs_boundary::win::stage_tree_with;

#[cfg(any(target_os = "linux", windows))]
fn stage_tree(
    boundary: &crate::fs_boundary::HostBoundary,
    relative: &std::path::Path,
    expected: &wefton_state_ports::filesystem::EntryIdentity,
    mode: TreeRemoval,
) -> Result<bool, WeftonError> {
    stage_tree_with(
        boundary,
        relative,
        expected,
        mode,
        |_, _| {},
        |_| {},
        crate::fs_boundary_owned::restore_stage,
    )
}

pub(crate) fn remove_tree(
    boundary: &crate::fs_boundary::HostBoundary,
    relative: &std::path::Path,
) -> Result<(), WeftonError> {
    use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary};
    let identity = boundary.stat(relative)?.ok_or_else(|| {
        crate::fs_boundary::io_error(&std::io::Error::from(std::io::ErrorKind::NotFound))
    })?;
    if identity.kind != EntryKind::Directory {
        return Err(crate::fs_boundary::unsafe_path());
    }
    stage_tree(boundary, relative, &identity, TreeRemoval::Ordinary).map(|_| ())
}

pub(crate) fn remove_tree_expect(
    boundary: &crate::fs_boundary::HostBoundary,
    relative: &std::path::Path,
    expected: &wefton_state_ports::filesystem::EntryIdentity,
) -> Result<bool, WeftonError> {
    stage_tree(boundary, relative, expected, TreeRemoval::ExpectIdentity)
}

#[cfg(target_os = "linux")]
fn acquire_directory(
    path: &std::path::Path,
) -> Result<crate::fs_boundary::HostBoundary, WeftonError> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, PinnedEntry};
    let lease = crate::fs_identity::checked_path(path, false)?;
    let identity = lease
        .identity()
        .ok_or_else(crate::fs_boundary::unsafe_path)?;
    if identity.kind != EntryKind::Directory {
        return Err(crate::fs_boundary::unsafe_path());
    }
    lease.check()?;
    crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
        registered_source: path.to_path_buf(),
        authorized_identity: identity,
    })
}

#[cfg(target_os = "linux")]
fn cleanup_directories(
    created: &[(
        std::path::PathBuf,
        wefton_state_ports::filesystem::EntryIdentity,
    )],
) {
    use wefton_state_ports::filesystem::{FilesystemBoundary, PinnedEntry};
    for (path, expected) in created.iter().rev() {
        let Some(parent) = path.parent() else {
            continue;
        };
        let Some(name) = path.file_name() else {
            continue;
        };
        let Ok(lease) = crate::fs_identity::checked_path(path, false) else {
            continue;
        };
        if !matches!(lease.identity(), Some(ref actual) if crate::fs_identity::same_entry(expected, actual))
        {
            continue;
        }
        if lease.check().is_err() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(path) else {
            continue;
        };
        if entries.into_iter().next().is_some() {
            continue;
        }
        let Ok(boundary) = acquire_directory(parent) else {
            continue;
        };
        if let Ok(entry) =
            boundary.acquire_owned(std::path::Path::new(name), expected, "created-boundary")
        {
            let _ = entry.remove();
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn create_filesystem_boundary(
    root: &std::path::Path,
) -> Result<crate::fs_boundary::CreatedFilesystemBoundary, WeftonError> {
    use std::path::{Component, PathBuf};
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};
    if root.as_os_str().is_empty()
        || root
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(crate::fs_boundary::unsafe_path());
    }
    let absolute = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| crate::fs_boundary::io_error(&e))?
            .join(root)
    };
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(ancestor) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or_else(crate::fs_boundary::unsafe_path)?
                        .to_os_string(),
                );
                ancestor = ancestor
                    .parent()
                    .ok_or_else(crate::fs_boundary::unsafe_path)?;
            }
            Err(error) => return Err(crate::fs_boundary::io_error(&error)),
        }
    }
    let mut current = PathBuf::from(ancestor);
    let mut boundary = acquire_directory(&current)?;
    let mut created = Vec::new();
    let result = (|| -> Result<(), WeftonError> {
        for name in missing.iter().rev() {
            let entry = boundary.create_directory(std::path::Path::new(name))?;
            let identity = entry.identity();
            if identity.kind != EntryKind::Directory {
                return Err(crate::fs_boundary::unsafe_path());
            }
            current.push(name);
            created.push((current.clone(), identity.clone()));
            boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
                registered_source: current.clone(),
                authorized_identity: identity,
            })?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        cleanup_directories(&created);
        return Err(error);
    }
    Ok(crate::fs_boundary::CreatedFilesystemBoundary {
        boundary: Box::new(boundary),
        created,
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn cleanup_created_boundary(
    created: crate::fs_boundary::CreatedFilesystemBoundary,
) -> Result<(), WeftonError> {
    let crate::fs_boundary::CreatedFilesystemBoundary { boundary, created } = created;
    boundary.close()?;
    cleanup_directories(&created);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TreeRemoval, guarded_noreplace, stage_tree_with};
    use std::path::Path;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary, PinnedEntry};

    fn setup(name: &str) -> (std::path::PathBuf, crate::fs_boundary::HostBoundary) {
        let root = std::env::temp_dir().join(format!("wefton-tree-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("tree")).expect("fixture");
        std::fs::write(root.join("tree/file"), b"original").expect("fixture");
        let identity = crate::fs_identity::checked_path(&root, false)
            .unwrap_or_else(|_| panic!("root identity"))
            .identity()
            .expect("identity");
        let boundary = crate::fs_boundary::acquire_boundary(&AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: identity,
        })
        .unwrap_or_else(|_| panic!("boundary"));
        (root, boundary)
    }

    #[test]
    fn rejected_probe_does_not_run_mutation() {
        let root = std::env::temp_dir().join(format!("wefton-probe-double-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        std::fs::write(root.join("source"), b"keep").expect("fixture");
        let mut before: Vec<_> = std::fs::read_dir(&root)
            .expect("list")
            .map(|item| item.expect("entry").file_name())
            .collect();
        before.sort();
        let mut calls = 0;
        let result = guarded_noreplace(
            || false,
            || {
                calls += 1;
                std::fs::write(root.join("destination"), b"changed").expect("write");
                Ok(())
            },
        );
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::Unsupported
            && error.details.get("reason") == Some(&JsonValue::String("no_replace_rename_unavailable".to_string())))
        );
        assert_eq!(calls, 0);
        let mut after: Vec<_> = std::fs::read_dir(&root)
            .expect("list")
            .map(|item| item.expect("entry").file_name())
            .collect();
        after.sort();
        assert!(before == after);
        assert!(std::fs::read(root.join("source")).expect("read fixture") == b"keep");
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn staged_root_swap_before_descent_refused() {
        let (root, boundary) = setup("swap-before-descent");
        let expected = boundary
            .stat(Path::new("tree"))
            .unwrap_or_else(|_| panic!("stat"))
            .expect("identity");
        let replacement = std::cell::RefCell::new(None);
        let snapshot = std::cell::RefCell::new(None);
        let result = stage_tree_with(
            &boundary,
            Path::new("tree"),
            &expected,
            TreeRemoval::ExpectIdentity,
            |_, _| {},
            |staged| {
                let original = root.join("moved-original");
                std::fs::rename(staged, &original).expect("move original");
                std::fs::create_dir(staged).expect("replacement");
                std::fs::write(staged.join("file"), b"replacement").expect("replacement bytes");
                let list = |path: &Path| {
                    let mut names: Vec<_> = std::fs::read_dir(path)
                        .expect("list")
                        .map(|e| e.expect("entry").file_name())
                        .collect();
                    names.sort();
                    names
                };
                *snapshot.borrow_mut() = Some((list(&original), list(staged)));
                *replacement.borrow_mut() = Some(staged.to_path_buf());
            },
            crate::fs_boundary_owned::restore_stage,
        );
        assert!(matches!(result, Err(ref e) if
            (e.code == ErrorCode::Forbidden && e.details.get("reason") == Some(&JsonValue::String("entry_identity_mismatch".to_string()))) ||
            (e.code == ErrorCode::IoError && e.details.get("reason") == Some(&JsonValue::String("restore_failed".to_string())))));
        let replacement = replacement.borrow();
        let replacement = replacement.as_ref().expect("replacement path");
        let list = |path: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(path)
                .expect("list")
                .map(|e| e.expect("entry").file_name())
                .collect();
            names.sort();
            names
        };
        assert!(
            snapshot.borrow().as_ref()
                == Some(&(list(&root.join("moved-original")), list(replacement)))
        );
        assert!(
            std::fs::read(root.join("moved-original/file")).expect("original bytes") == b"original"
        );
        assert!(
            std::fs::read(replacement.join("file")).expect("replacement bytes") == b"replacement"
        );
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn staged_regular_file_mismatch_restores_original_name() {
        let (root, boundary) = setup("staged-file-mismatch");
        let expected = boundary
            .stat(Path::new("tree"))
            .unwrap_or_else(|_| panic!("stat"))
            .expect("identity");
        let result = stage_tree_with(
            &boundary,
            Path::new("tree"),
            &expected,
            TreeRemoval::ExpectIdentity,
            |_, staged| {
                std::fs::rename(staged, root.join("moved-original")).expect("move original");
                std::fs::write(staged, b"replacement").expect("create replacement");
            },
            |_| {},
            crate::fs_boundary_owned::restore_stage,
        );
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
            && error.details.get("reason") == Some(&JsonValue::String("entry_identity_mismatch".to_string())))
        );
        assert!(std::fs::read(root.join("tree")).expect("replacement") == b"replacement");
        assert!(std::fs::read(root.join("moved-original/file")).expect("original") == b"original");
        let mut moved: Vec<_> = std::fs::read_dir(root.join("moved-original"))
            .expect("listing")
            .map(|item| item.expect("entry").file_name())
            .collect();
        moved.sort();
        assert!(moved == vec![std::ffi::OsString::from("file")]);
        let mut names: Vec<_> = std::fs::read_dir(&root)
            .expect("listing")
            .map(|item| item.expect("entry").file_name())
            .collect();
        names.sort();
        assert!(
            names
                == vec![
                    std::ffi::OsString::from("moved-original"),
                    std::ffi::OsString::from("tree")
                ]
        );
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn staged_symlink_mismatch_restores_without_following() {
        let (root, boundary) = setup("staged-symlink-mismatch");
        let expected = boundary
            .stat(Path::new("tree"))
            .unwrap_or_else(|_| panic!("stat"))
            .expect("identity");
        let result = stage_tree_with(
            &boundary,
            Path::new("tree"),
            &expected,
            TreeRemoval::ExpectIdentity,
            |_, staged| {
                std::fs::rename(staged, root.join("moved-original")).expect("move original");
                crate::link_fixture::fixture_link(
                    "moved-original",
                    staged,
                    crate::fs_boundary::LinkKind::File(
                        crate::fs_boundary::FileFallback::FailClosed,
                    ),
                )
                .expect("replacement link");
            },
            |_| {},
            crate::fs_boundary_owned::restore_stage,
        );
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::Forbidden
            && error.details.get("reason") == Some(&JsonValue::String("entry_identity_mismatch".to_string())))
        );
        assert!(
            std::fs::symlink_metadata(root.join("tree"))
                .expect("link")
                .file_type()
                .is_symlink()
        );
        assert!(std::fs::read(root.join("moved-original/file")).expect("original") == b"original");
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn tree_mismatch_occupied_original_preserves_both() {
        let (root, boundary) = setup("occupied");
        let staged = std::cell::RefCell::new(None);
        let result = stage_tree_with(
            &boundary,
            Path::new("tree"),
            &boundary.identity(),
            TreeRemoval::ExpectIdentity,
            |original, staged_path| {
                *staged.borrow_mut() = Some(staged_path.to_path_buf());
                std::fs::create_dir(original).expect("replacement");
                std::fs::write(original.join("file"), b"replacement").expect("replacement");
            },
            |_| {},
            crate::fs_boundary_owned::restore_stage,
        );
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::IoError
            && error.details.get("reason") == Some(&JsonValue::String("restore_failed".to_string())))
        );
        assert!(std::fs::read(root.join("tree/file")).expect("replacement") == b"replacement");
        assert!(
            std::fs::read(staged.borrow().as_ref().expect("staged").join("file")).expect("staged")
                == b"original"
        );
        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn tree_mismatch_rename_back_failure_preserves_staged() {
        let (root, boundary) = setup("restore-fail");
        let staged = std::cell::RefCell::new(None);
        let result = stage_tree_with(
            &boundary,
            Path::new("tree"),
            &boundary.identity(),
            TreeRemoval::ExpectIdentity,
            |_, staged_path| {
                *staged.borrow_mut() = Some(staged_path.to_path_buf());
            },
            |_| {},
            |lease, path, identity| {
                crate::fs_boundary_owned::restore_checked(lease, path, identity, || {
                    Err(std::io::Error::other("forced"))
                })
            },
        );
        assert!(
            matches!(result, Err(ref error) if error.code == ErrorCode::IoError
            && error.details.get("reason") == Some(&JsonValue::String("restore_failed".to_string())))
        );
        assert!(!root.join("tree").exists());
        assert!(
            std::fs::read(staged.borrow().as_ref().expect("staged").join("file")).expect("staged")
                == b"original"
        );
        std::fs::remove_dir_all(root).expect("cleanup");
    }
}

use super::{FileLock, FileStore, OpenError, acquire_with, lock_error, open_error};
use std::fs::{File, OpenOptions};
#[cfg(target_os = "linux")]
use std::io::{Error, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::store::LockOptions;
pub(super) fn error(code: ErrorCode, reason: &str) -> WeftonError {
    let details = [("reason".into(), JsonValue::String(reason.into()))].into();
    wefton_error(code, "lock path refused", &details, &held_value_registry())
}
#[rustfmt::skip]
fn invalid() -> WeftonError { error(ErrorCode::InvalidInput, "lock_path_invalid") }
#[rustfmt::skip]
fn unsafe_path() -> WeftonError { error(ErrorCode::Forbidden, "EUNSAFE") }
#[rustfmt::skip]
fn unavailable() -> WeftonError { error(ErrorCode::Unsupported, "filesystem_boundary_unavailable") }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[rustfmt::skip]
struct Identity { device: u64, inode: u64, directory: bool }
#[derive(Debug)]
#[rustfmt::skip]
struct Entry { path: PathBuf, file: File, identity: Identity }
#[derive(Debug)]
#[rustfmt::skip]
pub(super) struct Root { path: PathBuf, lineage: Vec<Entry> }
fn identity(file: &File, allow_links: bool) -> Result<Identity, WeftonError> {
    let metadata = file.metadata().map_err(|_| unsafe_path())?;
    if metadata.file_type().is_symlink() || !(metadata.is_dir() || metadata.is_file()) {
        return Err(unsafe_path());
    }
    #[cfg(unix)]
    let (device, inode, links) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino(), metadata.nlink())
    };
    #[cfg(windows)]
    let (device, inode, links) = {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(unsafe_path());
        }
        let info = winapi_util::file::information(file).map_err(|_| unsafe_path())?;
        (
            info.volume_serial_number(),
            info.file_index(),
            info.number_of_links(),
        )
    };
    if metadata.is_file() && links > 1 && !allow_links {
        return Err(unsafe_path());
    }
    Ok(Identity {
        device,
        inode,
        directory: metadata.is_dir(),
    })
}
fn nofollow_options(directory: bool) -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
        if directory {
            flags |= libc::O_DIRECTORY;
        }
        options.custom_flags(flags);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let _ = directory;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0);
    }
    options
}
fn open_entry(path: &Path, parent: Option<&File>, directory: bool) -> std::io::Result<File> {
    #[cfg(target_os = "linux")]
    if let Some(parent) = parent.filter(|_| directory) {
        use rustix::fs::{Mode, OFlags as F, openat};
        let name = path
            .file_name()
            .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
        let kind = F::RDONLY | F::DIRECTORY | F::NONBLOCK;
        let flags = kind | F::NOFOLLOW | F::CLOEXEC;
        return openat(parent, name, flags, Mode::empty())
            .map(File::from)
            .map_err(|e| Error::from_raw_os_error(e.raw_os_error()));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = parent;
    nofollow_options(directory).open(path)
}
#[rustfmt::skip]
fn directory_error(_error: &std::io::Error) -> WeftonError {
    #[cfg(unix)]
    if matches!(_error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) { return unsafe_path(); }
    lock_error("lock_open_failed", false)
}
type Budget = (Instant, Duration);
#[rustfmt::skip]
fn wait(budget: Budget, backoff: &mut wefton_foundation::bounded_backoff::BoundedBackoff) -> Result<(), WeftonError> {
    if budget.1.checked_sub(budget.0.elapsed()).filter(|d| !d.is_zero()).is_none() {
        return Err(lock_error("lock_timeout", true));
    }
    let deadline = budget
        .0
        .checked_add(budget.1)
        .unwrap_or_else(|| budget.0 + Duration::from_secs(86_400));
    if backoff
        .sleep_once(
            deadline,
            Instant::now(),
            false,
            std::thread::sleep,
        )
        .is_timed_out()
    {
        return Err(lock_error("lock_timeout", true));
    }
    Ok(())
}
fn make_entry(path: PathBuf, parent: Option<&File>, budget: Budget) -> Result<Entry, WeftonError> {
    let mut backoff = wefton_foundation::bounded_backoff::BoundedBackoff::new(10, 100);
    let file = loop {
        match open_entry(&path, parent, true) {
            Ok(file) => break file,
            Err(error) if super::lock_transient(&error) => wait(budget, &mut backoff)?,
            Err(error) => return Err(directory_error(&error)),
        }
    };
    let identity = identity(&file, false)?;
    if !identity.directory {
        return Err(unsafe_path());
    }
    Ok(Entry {
        path,
        file,
        identity,
    })
}
fn check_lineage(entries: &[Entry], parent: Option<&File>) -> Result<(), WeftonError> {
    let mut previous = parent;
    for e in entries {
        let current = open_entry(&e.path, previous, true).map_err(|_| unsafe_path())?;
        if identity(&current, false)? != e.identity || identity(&e.file, false)? != e.identity {
            return Err(unsafe_path());
        }
        previous = Some(&e.file);
    }
    Ok(())
}
fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            result.pop();
        } else if component != Component::CurDir {
            result.push(component.as_os_str());
        }
    }
    result
}
#[cfg(unix)]
#[rustfmt::skip]
fn units(path: &Path) -> Vec<u32> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().iter().map(|v| u32::from(*v)).collect()
}
#[cfg(windows)]
fn units(path: &Path) -> Vec<u32> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().map(u32::from).collect()
}
fn valid_relative(path: &Path, native: &[u32]) -> bool {
    if native.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return false;
    }
    let separator = |u: &u32| *u == u32::from(b'/') || (cfg!(windows) && *u == u32::from(b'\\'));
    native.split(separator).all(|part| {
        !part.is_empty() && part != [u32::from(b'.')] && part != [u32::from(b'.'), u32::from(b'.')]
    })
}
fn select(dir: &Path, name: &Path) -> Result<(PathBuf, PathBuf), WeftonError> {
    if dir.as_os_str().is_empty() || !dir.is_absolute() {
        return Err(invalid());
    }
    let native = units(name);
    if native.contains(&0) || (!name.is_absolute() && !valid_relative(name, &native)) {
        return Err(invalid());
    }
    let root = normalize(dir);
    let relative = if name.is_absolute() {
        let absolute = normalize(name);
        let suffix = absolute.strip_prefix(&root).map_err(|_| unsafe_path())?;
        suffix.to_path_buf()
    } else {
        name.to_path_buf()
    };
    if relative.as_os_str().is_empty() {
        return Err(unsafe_path());
    }
    Ok((root, relative))
}
#[rustfmt::skip]
fn bind(path: &Path, budget: Budget) -> Result<Root, WeftonError> {
    let mut selected = PathBuf::new();
    let mut lineage: Vec<Entry> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => selected.push(prefix.as_os_str()),
            Component::RootDir | Component::Normal(_) => {
                selected.push(component.as_os_str());
                let parent = lineage.last().map(|entry| &entry.file);
                let entry = make_entry(selected.clone(), parent, budget)?;
                lineage.push(entry);
            }
            Component::ParentDir if lineage.len() > 1 => { lineage.pop(); selected.pop(); }
            Component::ParentDir | Component::CurDir => {}
        }
    }
    check_lineage(&lineage, None)?;
    Ok(Root { path: selected, lineage })
}
fn parents(root: &Root, name: &Path, budget: Budget) -> Result<Vec<Entry>, WeftonError> {
    check_lineage(&root.lineage, None)?;
    let mut entries: Vec<Entry> = Vec::new();
    let mut path = root.path.clone();
    let parent = name.parent().ok_or_else(unsafe_path)?;
    for component in parent.components() {
        path.push(component.as_os_str());
        let entry = make_entry(path.clone(), Some(parent_file(root, &entries)?), budget)?;
        entries.push(entry);
    }
    check_lineage(&root.lineage, None)?;
    let root_file = &root.lineage.last().ok_or_else(unsafe_path)?.file;
    check_lineage(&entries, Some(root_file))?;
    Ok(entries)
}
fn parent_file<'a>(root: &'a Root, entries: &'a [Entry]) -> Result<&'a File, WeftonError> {
    let last = entries.last().or_else(|| root.lineage.last());
    last.map(|e| &e.file).ok_or_else(unsafe_path)
}
fn absolute_parent(root: &Root, name: &Path, budget: Budget) -> Result<Option<Root>, WeftonError> {
    if !name.is_absolute() || !name.components().any(|part| part == Component::ParentDir) {
        return Ok(None);
    }
    let relative = name.strip_prefix(&root.path).map_err(|_| unsafe_path())?;
    let mut depth = 0_usize;
    for part in relative.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => depth = depth.checked_sub(1).ok_or_else(unsafe_path)?,
            _ => return Err(unsafe_path()),
        }
    }
    let parent = name.parent().ok_or_else(unsafe_path)?;
    bind(parent, budget).map(Some)
}

#[cfg(target_os = "linux")]
fn leaf_before(parent: &File, path: &Path, shown: &Path) -> Result<Option<Identity>, OpenError> {
    use rustix::fs::{AtFlags, statat};
    let name = path
        .file_name()
        .ok_or_else(|| OpenError::Refused(unsafe_path()))?;
    let stat = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(e) if e.raw_os_error() == libc::ENOENT => return Ok(None),
        Err(e) => {
            return Err(open_error(
                Error::from_raw_os_error(e.raw_os_error()),
                shown,
            ));
        }
    };
    Ok(Some(Identity {
        device: stat.st_dev,
        inode: stat.st_ino,
        directory: false,
    }))
}
#[cfg(not(target_os = "linux"))]
fn leaf_before(parent: &File, path: &Path, shown: &Path) -> Result<Option<Identity>, OpenError> {
    match open_entry(path, Some(parent), false) {
        Ok(file) => identity(&file, false).map(Some).map_err(OpenError::Refused),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            #[cfg(unix)]
            if error.raw_os_error() == Some(libc::ELOOP) {
                return Err(OpenError::Refused(unsafe_path()));
            }
            Err(open_error(error, shown))
        }
    }
}
#[cfg(target_os = "linux")]
fn inspect_leaf(
    root: &File,
    parent: &File,
    name: &Path,
    _path: &Path,
    available: bool,
) -> Result<File, OpenError> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat, openat2};
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    #[cfg(test)]
    if available {
        tests::trace_inspect_open(root, name, resolve)?;
    }
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = if available {
        openat2(root, name, flags, Mode::empty(), resolve)
    } else {
        let leaf = name
            .file_name()
            .ok_or_else(|| OpenError::Refused(unsafe_path()))?;
        #[cfg(test)]
        review_tests::trace_parent_inspection(parent, leaf)?;
        openat(parent, leaf, flags, Mode::empty())
    };
    opened.map(File::from).map_err(|e| {
        let code = e.raw_os_error();
        if matches!(code, libc::ENOSYS | libc::EINVAL) {
            OpenError::Refused(unavailable())
        } else if code == libc::ENOENT && available {
            OpenError::Retry
        } else if matches!(
            code,
            libc::ENOENT | libc::ENOTDIR | libc::ELOOP | libc::EXDEV
        ) {
            OpenError::Refused(unsafe_path())
        } else {
            open_error(Error::from_raw_os_error(code), name)
        }
    })
}
#[cfg(not(target_os = "linux"))]
fn inspect_leaf(
    _root: &File,
    _parent: &File,
    name: &Path,
    path: &Path,
    _available: bool,
) -> Result<File, OpenError> {
    open_entry(path, None, false).map_err(|e| open_error(e, name))
}
fn check_leaf(
    root: &Root,
    entries: &[Entry],
    relative: &Path,
    path: &Path,
    file: &File,
) -> Result<(), WeftonError> {
    check_lineage(&root.lineage, None)?;
    let root_file = &root.lineage.last().ok_or_else(unsafe_path)?.file;
    check_lineage(entries, Some(root_file))?;
    let inspected = inspect_leaf(root_file, parent_file(root, entries)?, relative, path, true)
        .map_err(|_| unsafe_path())?;
    let actual = identity(file, false)?;
    if actual.directory || actual != identity(&inspected, false)? {
        return Err(unsafe_path());
    }
    Ok(())
}
#[cfg(target_os = "linux")]
fn open_leaf(root: &File, name: &Path, _path: &Path, create: bool) -> Result<File, OpenError> {
    use libc::{EEXIST, ELOOP, ENOENT, ENOTDIR, EXDEV};
    use rustix::fs::openat2;
    let (flags, mode, resolve) = leaf_open_how(create);
    #[cfg(test)]
    tests::trace_root_open(root, name, resolve)?;
    openat2(root, name, flags, mode, resolve)
        .map(File::from)
        .map_err(|e| {
            let code = e.raw_os_error();
            if code == libc::ENOSYS || code == libc::EINVAL {
                OpenError::Refused(unavailable())
            } else if (code == EEXIST && create) || (code == ENOENT && !create) {
                OpenError::Retry
            } else if matches!(code, ELOOP | EXDEV | ENOENT | ENOTDIR | EEXIST) {
                OpenError::Refused(unsafe_path())
            } else {
                open_error(Error::from_raw_os_error(code), name)
            }
        })
}
#[cfg(not(target_os = "linux"))]
fn open_leaf(_root: &File, name: &Path, path: &Path, create: bool) -> Result<File, OpenError> {
    let mut options = nofollow_options(false);
    options.write(true);
    if create {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|e| {
        if create && e.kind() == std::io::ErrorKind::AlreadyExists {
            OpenError::Retry
        } else if matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists
        ) {
            OpenError::Refused(unsafe_path())
        } else {
            open_error(e, name)
        }
    })
}
#[cfg(target_os = "linux")]
fn capability_with(
    root: &File,
    call: impl FnOnce(&File) -> std::io::Result<()>,
) -> Result<bool, OpenError> {
    match call(root) {
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(true),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL)) => Ok(false),
        _ => Err(OpenError::Retry),
    }
}
#[cfg(target_os = "linux")]
fn leaf_open_how(
    create: bool,
) -> (
    rustix::fs::OFlags,
    rustix::fs::Mode,
    rustix::fs::ResolveFlags,
) {
    use rustix::fs::{Mode, OFlags, ResolveFlags};
    let mut flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mode = if create {
        flags |= OFlags::CREATE | OFlags::EXCL;
        Mode::from_bits_truncate(0o600)
    } else {
        Mode::empty()
    };
    (
        flags,
        mode,
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}
#[cfg(target_os = "linux")]
fn capability(root: &File, create: bool) -> Result<bool, OpenError> {
    use rustix::fs::openat2;
    let (flags, mode, resolve) = leaf_open_how(create);
    capability_with(root, |root| {
        openat2(root, "", flags, mode, resolve)
            .map(|_| ())
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
    })
}
#[cfg(not(target_os = "linux"))]
fn capability(_root: &File, _create: bool) -> Result<bool, OpenError> {
    Ok(true)
}
type LockResult = Result<FileLock, WeftonError>;
pub(super) fn acquire(store: &FileStore, name: &Path, options: &LockOptions) -> LockResult {
    acquire_inner(store, name, options, || Ok(()), &|_| {}).map_err(|error| {
        let shown = select(&store._options.dir, name)
            .map(|(_, relative)| relative)
            .unwrap_or_else(|_| name.to_path_buf());
        with_shown(error, &shown)
    })
}

fn with_shown(mut error: WeftonError, name: &Path) -> WeftonError {
    let is_lock = error.code == ErrorCode::IoError
        && matches!(error.details.get("reason"), Some(JsonValue::String(r)) if r.starts_with("lock_"));
    if is_lock && !name.is_absolute() && !error.details.contains_key("path") {
        let text = name
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        error
            .details
            .insert("path".to_string(), JsonValue::String(text));
    }
    error
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[rustfmt::skip]
enum Phase { Inspect, LinkCount, Create, #[cfg(test)] BeforeLock, Write }
fn acquire_inner(
    store: &FileStore,
    name: &Path,
    options: &LockOptions,
    before_open: impl FnMut() -> Result<(), WeftonError>,
    observe: &impl Fn(Phase),
) -> LockResult {
    acquire_with_capability(store, name, options, before_open, observe, &capability)
}
pub(super) fn try_barrier(store: &FileStore, name: &Path, permit: super::WriterTry) -> LockResult {
    acquire_ranked(
        store,
        name,
        &LockOptions {
            timeout: Duration::ZERO,
            ..wefton_state_ports::store::default_lock_options()
        },
        || Ok(()),
        &|_| {},
        &capability,
        Some(permit),
    )
}
fn acquire_with_capability(
    store: &FileStore,
    name: &Path,
    options: &LockOptions,
    before_open: impl FnMut() -> Result<(), WeftonError>,
    observe: &impl Fn(Phase),
    probe: &impl Fn(&File, bool) -> Result<bool, OpenError>,
) -> LockResult {
    acquire_ranked(store, name, options, before_open, observe, probe, None)
}
fn acquire_ranked(
    store: &FileStore,
    name: &Path,
    options: &LockOptions,
    mut before_open: impl FnMut() -> Result<(), WeftonError>,
    observe: &impl Fn(Phase),
    probe: &impl Fn(&File, bool) -> Result<bool, OpenError>,
    permit: Option<super::WriterTry>,
) -> LockResult {
    let budget = (Instant::now(), options.timeout);
    let (selected, relative) = select(&store._options.dir, name)?;
    #[cfg(windows)]
    super::project_locks::check_volume(&selected)?;
    if cfg!(unix) && !cfg!(target_os = "linux") {
        return Err(unavailable());
    }
    let mut backoff = wefton_foundation::bounded_backoff::BoundedBackoff::new(10, 100);
    let mut guard = loop {
        match store.lock_root.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::WouldBlock) => wait(budget, &mut backoff)?,
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(lock_error("lock_poisoned", false));
            }
        }
    };
    if guard.is_none() {
        observe(Phase::Inspect);
        *guard = Some(std::sync::Arc::new(bind(&store._options.dir, budget)?));
    }
    let root = guard.as_ref().cloned().ok_or_else(unsafe_path)?;
    drop(guard);
    if root.path != selected {
        return Err(unsafe_path());
    }
    observe(Phase::Inspect);
    let entries = parents(&root, &relative, budget)?;
    let absolute = absolute_parent(&root, name, budget)?;
    let root_file = &root.lineage.last().ok_or_else(unsafe_path)?.file;
    let parent = parent_file(&root, &entries)?;
    if let Some(absolute) = &absolute {
        let expected = identity(parent, false)?;
        let actual = absolute.lineage.last().ok_or_else(unsafe_path)?.identity;
        if expected != actual {
            return Err(unsafe_path());
        }
    }
    let path = root.path.join(&relative);
    #[cfg(any(target_os = "linux", windows))]
    super::project_locks::check_directory(parent, &path)?;
    let check_parents = || {
        check_lineage(&root.lineage, None).map_err(OpenError::Refused)?;
        check_lineage(&entries, Some(root_file)).map_err(OpenError::Refused)?;
        if let Some(absolute) = &absolute {
            check_lineage(&absolute.lineage, None).map_err(OpenError::Refused)?;
        }
        Ok(())
    };
    // A missing component may instead be a moved parent.
    let recheck_retry = |error| match error {
        OpenError::Retry => check_parents().err().unwrap_or(error),
        _ => error,
    };
    acquire_current(
        &path,
        &relative,
        permit,
        budget,
        options.stale_after,
        || {
            observe(Phase::Inspect);
            observe(Phase::LinkCount);
            let expected = leaf_before(parent, &path, &relative)?;
            #[cfg(not(target_os = "linux"))]
            if expected.as_ref().is_some_and(|entry| entry.directory) {
                return Err(OpenError::Refused(unsafe_path()));
            }
            check_parents()?;
            let available = probe(root_file, expected.is_none())?;
            #[cfg(target_os = "linux")]
            let inspected = if let Some(expected) = expected {
                let file = inspect_leaf(root_file, parent, &relative, &path, available);
                if !available {
                    check_parents()?;
                }
                let file = file.map_err(recheck_retry)?;
                if identity(&file, false).map_err(OpenError::Refused)? != expected {
                    return Err(OpenError::Refused(unsafe_path()));
                }
                Some(file)
            } else {
                None
            };
            if !available {
                return Err(OpenError::Refused(unavailable()));
            }
            before_open().map_err(OpenError::Refused)?;
            let file = open_leaf(root_file, &relative, &path, expected.is_none())
                .map_err(recheck_retry)?;
            if expected.is_none() {
                observe(Phase::Create);
            }
            observe(Phase::LinkCount);
            check_leaf(&root, &entries, &relative, &path, &file).map_err(|error| {
                if unlinked(&file) {
                    recheck_retry(OpenError::Retry)
                } else {
                    OpenError::Refused(error)
                }
            })?;
            if let Some(expected) = expected
                && identity(&file, false).map_err(OpenError::Refused)? != expected
            {
                #[cfg(target_os = "linux")]
                if inspected.as_ref().is_some_and(unlinked) {
                    return Err(OpenError::Retry);
                }
                return Err(OpenError::Refused(unsafe_path()));
            }
            #[cfg(test)]
            observe(Phase::BeforeLock);
            Ok(file)
        },
        |file| {
            check_leaf(&root, &entries, &relative, &path, file)?;
            if let Some(absolute) = &absolute {
                check_lineage(&absolute.lineage, None)?;
            }
            observe(Phase::Write);
            Ok(())
        },
    )
}

fn unlinked(file: &File) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().is_ok_and(|m| m.nlink() == 0)
    }
    #[cfg(windows)]
    {
        winapi_util::file::information(file).is_ok_and(|info| info.number_of_links() == 0)
    }
}

// A sweep can unlink the open file before try_lock succeeds. Never write
// a token there. Drop the locked handle and repeat all path checks using
// the original deadline. Other identity and lineage failures stay fatal.
fn acquire_current(
    path: &Path,
    relative: &Path,
    mut permit: Option<super::WriterTry>,
    budget: Budget,
    stale_after: Duration,
    mut open: impl FnMut() -> Result<File, OpenError>,
    mut validate: impl FnMut(&File) -> Result<(), WeftonError>,
) -> LockResult {
    let mut backoff = wefton_foundation::bounded_backoff::BoundedBackoff::new(10, 100);
    loop {
        let mut swept = false;
        let remaining = LockOptions {
            timeout: budget.1.saturating_sub(budget.0.elapsed()),
            stale_after,
        };
        let result = acquire_with(
            path,
            false,
            permit.take(),
            relative,
            &remaining,
            &mut open,
            |file| validate(file).inspect_err(|_| swept = unlinked(file)),
        );
        if !swept {
            return result;
        }
        wait(budget, &mut backoff)?;
    }
}
#[cfg(all(test, windows))]
#[path = "lock_path_native_tests.rs"]
mod native_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "lock_path_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "lock_path_review_tests.rs"]
mod review_tests;

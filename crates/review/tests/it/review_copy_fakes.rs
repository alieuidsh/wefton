#![allow(dead_code)]

#[path = "../../../host-state/tests/it/link_fixture/mod.rs"]
mod link_fixture;

#[path = "review_copy_fakes/extra.rs"]
pub(crate) mod extra;

#[cfg(windows)]
#[path = "review_copy_fakes/win_links.rs"]
mod win_links;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::{FileFallback, LinkKind, is_link, read_link};
use wefton_review::review_copy::{CreateCopyRequest, ReviewCopies, ReviewCopy, create_review_copy};
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StorePort};

fn fake_error(code: ErrorCode, message: &str) -> WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[cfg(windows)]
fn is_windows_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_windows_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}

fn fake_is_link(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || is_windows_reparse_point(metadata)
}

#[path = "review_copy_fakes/store.rs"]
pub(crate) mod store;
pub(crate) use store::FakeStore;

include!("review_copy_fakes/audit.rs");

pub(crate) struct FakeFilesystem;

struct OutsideReadWatch {
    root: PathBuf,
    identity: (u64, u64),
    contents: Vec<u8>,
    outside_path: PathBuf,
    bytes: usize,
    attempts: usize,
    redirect: bool,
    inject: bool,
}

thread_local! {
    static PINNED_DATA_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static MODE_UNSUPPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READONLY_UNSUPPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READONLY_FAIL_AT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static FAIL_NEXT_SYMLINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static OUTSIDE_READ_WATCH: std::cell::RefCell<Option<OutsideReadWatch>> = const { std::cell::RefCell::new(None) };
    static SWAP_NEXT_REMOVE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static SWAP_NEXT_CLEAR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The next `remove_tree` call first renames `victim` onto its
/// target, modelling a swap landing inside a check-then-act window.
pub(crate) fn swap_next_remove_tree(victim: &Path) {
    SWAP_NEXT_REMOVE.with(|slot| *slot.borrow_mut() = Some(victim.to_path_buf()));
}

fn take_swap_victim(full: &Path) -> Option<PathBuf> {
    // The swap is armed for the envelope under test: the door's own
    // removals (setup and drop) never consume it.
    if full
        .components()
        .any(|part| part.as_os_str() == "review-trust")
    {
        return None;
    }
    SWAP_NEXT_REMOVE.with(|slot| slot.borrow_mut().take())
}

/// True while an armed swap was never consumed: a test that arms a swap
/// must see it fire, never leak it into another test's removal.
pub(crate) fn swap_hook_pending() -> bool {
    SWAP_NEXT_REMOVE.with(|slot| slot.borrow().is_some())
}

/// The next boundary `set_read_only` call first renames `victim`
/// onto its target, modelling a swap landing mid-clear.
pub(crate) fn swap_next_clear(victim: &Path) {
    SWAP_NEXT_CLEAR.with(|slot| *slot.borrow_mut() = Some(victim.to_path_buf()));
}

fn take_swap_clear_victim() -> Option<PathBuf> {
    SWAP_NEXT_CLEAR.with(|slot| slot.borrow_mut().take())
}

/// True while an armed mid-clear swap was never consumed.
pub(crate) fn swap_clear_pending() -> bool {
    SWAP_NEXT_CLEAR.with(|slot| slot.borrow().is_some())
}

pub(crate) fn watch_outside_reads(source: &Path, outside_file: &Path) {
    let root = std::fs::canonicalize(source).expect("source root");
    let outside_path = std::fs::canonicalize(outside_file).expect("outside path");
    let metadata = std::fs::metadata(&outside_path).expect("outside identity");
    let contents = std::fs::read(&outside_path).expect("outside contents");
    OUTSIDE_READ_WATCH.with(|watch| {
        *watch.borrow_mut() = Some(OutsideReadWatch {
            root,
            identity: fake_entry_numbers(&outside_path, &metadata),
            contents,
            outside_path,
            bytes: 0,
            attempts: 0,
            redirect: false,
            inject: false,
        });
    });
}

pub(crate) fn outside_bytes_read() -> usize {
    OUTSIDE_READ_WATCH.with(|watch| watch.borrow().as_ref().map_or(0, |entry| entry.bytes))
}

pub(crate) fn outside_read_attempts() -> usize {
    OUTSIDE_READ_WATCH.with(|watch| watch.borrow().as_ref().map_or(0, |entry| entry.attempts))
}

pub(crate) fn redirect_next_read_outside() {
    OUTSIDE_READ_WATCH.with(|watch| {
        watch.borrow_mut().as_mut().expect("read watch").redirect = true;
    });
}

pub(crate) fn inject_next_outside_read() {
    OUTSIDE_READ_WATCH.with(|watch| {
        watch.borrow_mut().as_mut().expect("read watch").inject = true;
    });
}

pub(crate) fn fake_boundary_read(
    source: &Path,
    relative: &Path,
    bounded: bool,
) -> Result<Vec<u8>, WeftonError> {
    use wefton_state_ports::filesystem::FilesystemBoundary;
    let boundary = FakeBoundary {
        path: source.to_path_buf(),
        identity: fake_identity(source)?,
    };
    if bounded {
        boundary.read_bounded(relative, 1024)
    } else {
        boundary.read(relative)
    }
}

pub(crate) fn set_mode_unsupported(value: bool) {
    MODE_UNSUPPORTED.with(|flag| flag.set(value));
}

pub(crate) fn set_readonly_unsupported(value: bool) {
    READONLY_UNSUPPORTED.with(|flag| flag.set(value));
}

fn readonly_unsupported() -> bool {
    READONLY_UNSUPPORTED.with(std::cell::Cell::get)
}

pub(crate) fn fail_readonly_on_call(call: u64) {
    READONLY_FAIL_AT.with(|slot| slot.set(Some(call)));
}

fn readonly_fail_now() -> bool {
    READONLY_FAIL_AT.with(|slot| match slot.get() {
        Some(1) => {
            slot.set(None);
            true
        }
        Some(n) => {
            slot.set(Some(n - 1));
            false
        }
        None => false,
    })
}

pub(crate) fn fail_next_symlink() {
    FAIL_NEXT_SYMLINK.with(|flag| flag.set(true));
}

pub(crate) fn pin_data_root(path: &Path) {
    std::fs::create_dir_all(path).expect("fixture data root");
    let root = std::fs::canonicalize(path).expect("fixture resolved root");
    PINNED_DATA_ROOT.with(|slot| *slot.borrow_mut() = Some(root));
}

fn fake_pinned_path(path: &Path) -> PathBuf {
    if path == Path::new(".") {
        PINNED_DATA_ROOT
            .with(|slot| slot.borrow().clone())
            .unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn conflict_next_binding_update(state: &Arc<FakeState>) {
    state
        .store
        .fail_binding_update
        .store(true, Ordering::SeqCst);
}

fn removal_failures() -> &'static Mutex<BTreeMap<PathBuf, bool>> {
    static FAILURES: std::sync::OnceLock<Mutex<BTreeMap<PathBuf, bool>>> =
        std::sync::OnceLock::new();
    FAILURES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn unsupported_checked_removals() -> &'static Mutex<std::collections::BTreeSet<PathBuf>> {
    static UNSUPPORTED: std::sync::OnceLock<Mutex<std::collections::BTreeSet<PathBuf>>> =
        std::sync::OnceLock::new();
    UNSUPPORTED.get_or_init(|| Mutex::new(std::collections::BTreeSet::new()))
}

pub(crate) fn refuse_checked_removal(path: &Path) {
    unsupported_checked_removals()
        .lock()
        .expect("fake checked-removal lock")
        .insert(path.to_path_buf());
}

pub(crate) fn fail_removal(path: &Path, fail_move: bool) {
    removal_failures()
        .lock()
        .expect("fake failure lock")
        .insert(path.to_path_buf(), fail_move);
}

#[cfg(windows)]
fn fake_registry() -> &'static Mutex<std::collections::HashMap<PathBuf, (u64, u64)>> {
    static REGISTRY: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, (u64, u64)>>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
fn fake_key(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    Ok(PathBuf::from(
        canonical.to_string_lossy().to_ascii_lowercase(),
    ))
}

#[cfg(windows)]
fn fake_registry_entry(
    registry: &mut std::collections::HashMap<PathBuf, (u64, u64)>,
    key: PathBuf,
) -> (u64, u64) {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    *registry
        .entry(key)
        .or_insert_with(|| (NEXT_ID.fetch_add(1, Ordering::SeqCst), 1))
}

pub(crate) fn fake_rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(from, to)
    }
    #[cfg(windows)]
    {
        let mut registry = fake_registry().lock().expect("fake registry lock");
        let from = win_links::entry_key(from.as_ref())?;
        let to = win_links::entry_key(to.as_ref())?;
        fake_registry_entry(&mut registry, from.clone());
        std::fs::rename(&from, &to)?;
        let moved: Vec<_> = registry
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix(&from)
                    .ok()
                    .map(|suffix| (key.clone(), to.join(suffix), *value))
            })
            .collect();
        registry.retain(|key, _| !key.starts_with(&to));
        for (old, new, value) in moved {
            registry.remove(&old);
            registry.insert(new, value);
        }
        Ok(())
    }
}

pub(crate) fn fake_hard_link(
    existing: impl AsRef<Path>,
    new: impl AsRef<Path>,
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::hard_link(existing, new)
    }
    #[cfg(windows)]
    {
        let mut registry = fake_registry().lock().expect("fake registry lock");
        let existing = win_links::entry_key(existing.as_ref())?;
        let (id, count) = fake_registry_entry(&mut registry, existing.clone());
        std::fs::hard_link(&existing, new.as_ref())?;
        let new = win_links::entry_key(new.as_ref())?;
        for value in registry.values_mut() {
            if value.0 == id {
                value.1 = count + 1;
            }
        }
        registry.insert(new, (id, count + 1));
        Ok(())
    }
}

#[cfg(unix)]
fn fake_link_count(_path: &Path, metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink()
}

#[cfg(windows)]
fn fake_link_count(path: &Path, _metadata: &std::fs::Metadata) -> u64 {
    let mut registry = fake_registry().lock().expect("fake registry lock");
    let Ok(key) = fake_key(path) else {
        return 1;
    };
    fake_registry_entry(&mut registry, key).1
}

#[cfg(unix)]
fn fake_entry_numbers(_path: &Path, metadata: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

#[cfg(windows)]
fn fake_entry_numbers(path: &Path, _metadata: &std::fs::Metadata) -> (u64, u64) {
    let mut registry = fake_registry().lock().expect("fake registry lock");
    let Ok(key) = fake_key(path) else {
        static VANISHED_ID: AtomicU64 = AtomicU64::new(u64::MAX);
        return (0, VANISHED_ID.fetch_sub(1, Ordering::SeqCst));
    };
    (0, fake_registry_entry(&mut registry, key).0)
}

fn watched_outside_identity(root: &Path, path: &Path, metadata: &std::fs::Metadata) -> bool {
    OUTSIDE_READ_WATCH.with(|watch| {
        watch.borrow().as_ref().is_some_and(|entry| {
            entry.root == root && fake_entry_numbers(path, metadata) == entry.identity
        })
    })
}

fn fake_identity(
    path: &Path,
) -> Result<wefton_state_ports::filesystem::EntryIdentity, WeftonError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| fake_error(ErrorCode::IoError, "fake metadata failed"))?;
    if is_windows_reparse_point(&metadata) {
        return Err(fake_error(ErrorCode::Forbidden, "fake entry refused"));
    }
    let kind = if metadata.is_dir() {
        wefton_state_ports::filesystem::EntryKind::Directory
    } else if metadata.is_file() {
        wefton_state_ports::filesystem::EntryKind::File
    } else {
        return Err(fake_error(ErrorCode::Forbidden, "fake entry refused"));
    };
    let (device, inode) = fake_entry_numbers(path, &metadata);
    Ok(wefton_state_ports::filesystem::EntryIdentity {
        device,
        inode,
        birth_time: metadata.created().unwrap_or(SystemTime::UNIX_EPOCH),
        kind,
    })
}

struct FakeBoundary {
    path: PathBuf,
    identity: wefton_state_ports::filesystem::EntryIdentity,
}

struct FakeOwned {
    path: PathBuf,
    identity: wefton_state_ports::filesystem::EntryIdentity,
}

fn fake_apply_mode(path: &Path, permissions: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::symlink_metadata(path)
            && !is_link(&meta)
        {
            let mut mode = meta.permissions();
            mode.set_mode(permissions & 0o7777);
            let _ = std::fs::set_permissions(path, mode);
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(meta) = std::fs::symlink_metadata(path)
            && !is_link(&meta)
        {
            let mut mode = meta.permissions();
            mode.set_readonly(permissions & 0o222 == 0);
            let _ = std::fs::set_permissions(path, mode);
        }
    }
}

fn fake_owned(path: PathBuf) -> Result<Box<FakeOwned>, WeftonError> {
    let identity = fake_identity(&path)?;
    fake_owned_paths()
        .lock()
        .expect("fake owned paths lock")
        .insert((identity.device, identity.inode), path.clone());
    let owned = Box::new(FakeOwned { path, identity });
    fake_destinations()
        .lock()
        .expect("fake destinations lock")
        .insert(
            (&*owned as *const FakeOwned) as usize,
            owned.identity.clone(),
        );
    Ok(owned)
}

fn fake_owned_paths() -> &'static Mutex<BTreeMap<(u64, u64), PathBuf>> {
    static PATHS: std::sync::OnceLock<Mutex<BTreeMap<(u64, u64), PathBuf>>> =
        std::sync::OnceLock::new();
    PATHS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

type FakeDestinations = BTreeMap<usize, wefton_state_ports::filesystem::EntryIdentity>;

fn fake_destinations() -> &'static Mutex<FakeDestinations> {
    static DESTINATIONS: std::sync::OnceLock<Mutex<FakeDestinations>> = std::sync::OnceLock::new();
    DESTINATIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

impl Drop for FakeOwned {
    fn drop(&mut self) {
        fake_destinations()
            .lock()
            .expect("fake destinations lock")
            .remove(&((self as *const FakeOwned) as usize));
    }
}

impl wefton_state_ports::filesystem::RenameDestination for FakeOwned {}

impl wefton_state_ports::filesystem::OwnedEntry for FakeOwned {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.identity.clone()
    }

    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        std::fs::write(&self.path, bytes)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake write failed"))?;
        fake_apply_mode(&self.path, _permissions);
        Ok(())
    }

    fn rename(
        &mut self,
        destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        let address = (destination as *const dyn wefton_state_ports::filesystem::RenameDestination)
            as *const () as usize;
        let identity = fake_destinations()
            .lock()
            .expect("fake destinations lock")
            .get(&address)
            .cloned()
            .ok_or_else(|| fake_error(ErrorCode::Unsupported, "unrecognized rename destination"))?;
        if removal_failures()
            .lock()
            .expect("fake failure lock")
            .get(&self.path)
            == Some(&true)
        {
            return Err(fake_error(ErrorCode::IoError, "fake rename refused"));
        }
        let destination = fake_owned_paths()
            .lock()
            .expect("fake owned paths lock")
            .get(&(identity.device, identity.inode))
            .cloned()
            .ok_or_else(|| fake_error(ErrorCode::IoError, "fake destination not found"))?;
        fake_rename(&self.path, &destination)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake rename failed"))?;
        self.path = destination;
        Ok(())
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let result = if self.identity.kind == wefton_state_ports::filesystem::EntryKind::Directory {
            std::fs::remove_dir(&self.path)
        } else {
            std::fs::remove_file(&self.path)
        };
        result.map_err(|_| fake_error(ErrorCode::IoError, "fake remove failed"))
    }
}

impl wefton_state_ports::filesystem::FilesystemBoundary for FakeBoundary {
    fn file_mode(
        &self,
        relative: &Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<u32, WeftonError> {
        if MODE_UNSUPPORTED.with(std::cell::Cell::get) {
            return Err(fake_error(ErrorCode::Unsupported, "fake mode unavailable"));
        }
        let path = self.path.join(relative);
        if &fake_identity(&path)? != expected {
            return Err(fake_error(ErrorCode::Conflict, "fake identity changed"));
        }
        let metadata = std::fs::symlink_metadata(path)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake metadata failed"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Ok(metadata.permissions().mode() & 0o7777)
        }
        #[cfg(not(unix))]
        {
            let _ = metadata;
            Ok(0o600)
        }
    }

    fn new_child_destination(
        &self,
        _relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake destination unsupported",
        ))
    }

    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.identity.clone()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        relative: &Path,
        options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        extra::swap_before_directory_lease(&self.path, relative, options.directory)?;
        wefton_state_ports::filesystem::FilesystemPort::checked_path(
            &FakeFilesystem,
            &self.path.join(relative),
            options.allow_missing,
        )
    }
    fn stat(
        &self,
        relative: &Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        let path = self.path.join(relative);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata)
                if (metadata.is_file() || metadata.is_dir())
                    && !is_windows_reparse_point(&metadata) =>
            {
                Ok(Some(fake_identity(&path)?))
            }
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(fake_error(ErrorCode::IoError, "fake stat failed")),
        }
    }
    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let entries = std::fs::read_dir(self.path.join(relative))
            .map_err(|_| fake_error(ErrorCode::IoError, "fake list failed"))?;
        entries
            .map(|entry| {
                entry
                    .map(|item| relative.join(item.file_name()))
                    .map_err(|_| fake_error(ErrorCode::IoError, "fake list entry failed"))
            })
            .collect()
    }
    fn list_entries(
        &self,
        relative: &Path,
    ) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
        extra::list_entries(&self.path, relative)
    }
    fn list_entries_bounded(
        &self,
        relative: &Path,
        max_entries: usize,
        max_name_bytes: usize,
    ) -> Result<Vec<wefton_state_ports::filesystem::ListedEntry>, WeftonError> {
        let entries = self.list_entries(relative)?;
        let mut name_bytes = 0_usize;
        for entry in &entries {
            name_bytes = name_bytes.saturating_add(entry.name.to_string_lossy().len());
            if name_bytes > max_name_bytes {
                return Err(fake_error(
                    ErrorCode::LimitExceeded,
                    "fake bounded inventory name limit",
                ));
            }
        }
        if entries.len() > max_entries {
            return Err(fake_error(
                ErrorCode::LimitExceeded,
                "fake bounded inventory entry limit",
            ));
        }
        Ok(entries)
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        self.read_bounded(relative, usize::MAX)
    }
    fn read_bounded(&self, relative: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        use std::io::Read;
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(fake_error(ErrorCode::Forbidden, "fake read path refused"));
        }
        let root = std::fs::canonicalize(&self.path)
            .map_err(|_| fake_error(ErrorCode::Forbidden, "fake read root unavailable"))?;
        let (target, injected) = OUTSIDE_READ_WATCH.with(|watch| {
            let mut watch = watch.borrow_mut();
            match watch.as_mut() {
                Some(entry) if entry.root == root && (entry.redirect || entry.inject) => {
                    let injected = entry.inject;
                    entry.redirect = false;
                    entry.inject = false;
                    (entry.outside_path.clone(), injected)
                }
                _ => (self.path.join(relative), false),
            }
        });
        let resolved = std::fs::canonicalize(target)
            .map_err(|_| fake_error(ErrorCode::Forbidden, "fake read target unavailable"))?;
        let outside_path = !resolved.starts_with(&root);
        if outside_path && !injected {
            return Err(fake_error(
                ErrorCode::Forbidden,
                "fake outside read refused",
            ));
        }
        let before_open = std::fs::metadata(&resolved)
            .map_err(|_| fake_error(ErrorCode::Forbidden, "fake read metadata unavailable"))?;
        if watched_outside_identity(&root, &resolved, &before_open) && !injected {
            return Err(fake_error(
                ErrorCode::Forbidden,
                "fake outside read refused",
            ));
        }
        if injected {
            OUTSIDE_READ_WATCH.with(|watch| {
                if let Some(entry) = watch.borrow_mut().as_mut() {
                    entry.attempts += 1;
                }
            });
        }
        #[cfg(unix)]
        let (file, outside_identity) = {
            let file = std::fs::File::open(&resolved)
                .map_err(|_| fake_error(ErrorCode::IoError, "fake read failed"))?;
            let metadata = file
                .metadata()
                .map_err(|_| fake_error(ErrorCode::IoError, "fake metadata failed"))?;
            let outside_identity = watched_outside_identity(&root, &resolved, &metadata);
            (file, outside_identity)
        };
        #[cfg(windows)]
        let (file, outside_identity) = {
            let mut registry = fake_registry().lock().expect("fake registry lock");
            let key = fake_key(&resolved)
                .map_err(|_| fake_error(ErrorCode::Forbidden, "fake read target unavailable"))?;
            let root_key = fake_key(&root)
                .map_err(|_| fake_error(ErrorCode::Forbidden, "fake read root unavailable"))?;
            if !key.starts_with(&root_key) && !injected {
                return Err(fake_error(
                    ErrorCode::Forbidden,
                    "fake outside read refused",
                ));
            }
            let identity = (0, fake_registry_entry(&mut registry, key).0);
            let outside_identity = OUTSIDE_READ_WATCH.with(|watch| {
                watch
                    .borrow()
                    .as_ref()
                    .is_some_and(|entry| entry.root == root && entry.identity == identity)
            });
            if outside_identity && !injected {
                return Err(fake_error(
                    ErrorCode::Forbidden,
                    "fake outside read refused",
                ));
            }
            let file = std::fs::File::open(&resolved)
                .map_err(|_| fake_error(ErrorCode::IoError, "fake read failed"))?;
            (file, outside_identity)
        };
        if outside_identity && !injected {
            return Err(fake_error(
                ErrorCode::Forbidden,
                "fake outside read refused",
            ));
        }
        let mut bytes = Vec::new();
        let result = file
            .take((max_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes);
        let outside = OUTSIDE_READ_WATCH.with(|watch| {
            let mut watch = watch.borrow_mut();
            if let Some(entry) = watch.as_mut() {
                let matched = entry.root == root
                    && (outside_path
                        || outside_identity
                        || (!bytes.is_empty() && entry.contents.starts_with(&bytes)));
                if matched {
                    entry.bytes += bytes.len();
                    if !injected {
                        entry.attempts += 1;
                    }
                }
                matched
            } else {
                false
            }
        });
        if outside {
            return Err(fake_error(
                ErrorCode::Forbidden,
                "fake outside read refused",
            ));
        }
        result.map_err(|_| fake_error(ErrorCode::IoError, "fake read failed"))?;
        if bytes.len() > max_bytes {
            return Err(fake_error(
                ErrorCode::LimitExceeded,
                "fake read limit exceeded",
            ));
        }
        Ok(bytes)
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        use std::io::Write;
        let path = self.path.join(relative);
        extra::note_copy_bytes(&path, bytes.len());
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake create file failed"))?;
        file.write_all(bytes)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake write failed"))?;
        drop(file);
        fake_apply_mode(&path, _permissions);
        Ok(fake_owned(path)?)
    }
    fn create_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        let path = self.path.join(relative);
        std::fs::create_dir(&path)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake create directory failed"))?;
        Ok(fake_owned(path)?)
    }
    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        let path = self.path.join(relative);
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&path)
        };
        #[cfg(not(unix))]
        let created = std::fs::create_dir(&path);
        created.map_err(|_| fake_error(ErrorCode::IoError, "fake create directory failed"))?;
        Ok(fake_owned(path)?)
    }
    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        extra::note_link_read(&self.path, relative);
        let path = self.path.join(relative);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if is_link(&metadata) => read_link(&path)
                .map(Some)
                .map_err(|_| fake_error(ErrorCode::IoError, "fake read link failed")),
            // Like the host boundary: a missing path is not a link.
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(fake_error(ErrorCode::IoError, "fake read link failed")),
        }
    }
    fn create_symlink(
        &self,
        relative: &Path,
        target: &Path,
        directory: bool,
    ) -> Result<(), WeftonError> {
        if let Some(error) = extra::take_symlink_error() {
            return Err(error);
        }
        if FAIL_NEXT_SYMLINK.with(|flag| flag.replace(false)) {
            let mut error = fake_error(ErrorCode::Forbidden, "fake symlink refused");
            error.details.insert(
                "reason".to_string(),
                JsonValue::String("symlink_privilege_missing".to_string()),
            );
            return Err(error);
        }
        let kind = if directory {
            LinkKind::Directory
        } else {
            LinkKind::File(FileFallback::FailClosed)
        };
        link_fixture::fixture_link(target, self.path.join(relative), kind).map(|_| ())
    }
    fn remove_link(&self, relative: &Path) -> Result<(), WeftonError> {
        let path = self.path.join(relative);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if path
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_attributes() & 0x10 != 0)
            {
                return std::fs::remove_dir(path)
                    .map_err(|_| fake_error(ErrorCode::IoError, "fake remove link failed"));
            }
        }
        std::fs::remove_file(path)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake remove link failed"))
    }
    fn set_read_only(&self, relative: &Path, readonly: bool) -> Result<(), WeftonError> {
        if readonly_fail_now() {
            return Err(fake_error(ErrorCode::IoError, "fake read-only flip failed"));
        }
        if readonly_unsupported() {
            return Err(fake_error(
                ErrorCode::Unsupported,
                "fake read-only unavailable",
            ));
        }
        if let Some(victim) = take_swap_clear_victim() {
            let full = self.path.join(relative);
            let _ = std::fs::remove_dir_all(&full);
            std::fs::rename(&victim, &full).expect("swap victim onto clear target");
        }
        let path = self.path.join(relative);
        let before = std::fs::symlink_metadata(&path)
            .map_err(|_| fake_error(ErrorCode::NotFound, "fake entry missing"))?;
        if is_link(&before) {
            return Err(fake_error(ErrorCode::Forbidden, "fake link refused"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = before.permissions().mode();
            fake_apply_mode(
                &path,
                if readonly {
                    mode & !0o222
                } else {
                    mode | 0o200
                },
            );
        }
        #[cfg(not(unix))]
        fake_apply_mode(&path, if readonly { 0o444 } else { 0o666 });
        let after = std::fs::symlink_metadata(&path)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake verify failed"))?;
        if is_link(&after) || after.permissions().readonly() != readonly {
            return Err(fake_error(ErrorCode::IoError, "fake read-only unverified"));
        }
        Ok(())
    }
    fn empty_disposable_tree(
        &self,
        relative: &Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<(), WeftonError> {
        let top = self.path.join(relative);
        if &fake_identity(&top)? != expected {
            return Err(fake_error(ErrorCode::Forbidden, "fake identity changed"));
        }
        if top.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            make_writable_tree(&top);
        }
        Ok(())
    }
    fn remove_tree(&self, relative: &Path) -> Result<(), WeftonError> {
        let full = self.path.join(relative);
        if let Some(victim) = take_swap_victim(&full) {
            let _ = std::fs::remove_dir_all(&full);
            std::fs::rename(&victim, &full).expect("swap victim onto target");
        }
        if removal_failures()
            .lock()
            .expect("fake failure lock")
            .contains_key(&full)
        {
            return Err(fake_error(ErrorCode::IoError, "fake removal refused"));
        }
        std::fs::remove_dir_all(full)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake remove tree failed"))
    }
    fn remove_tree_expect(
        &self,
        relative: &Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
    ) -> Result<bool, WeftonError> {
        let path = self.path.join(relative);
        if let Some(victim) = take_swap_victim(&path) {
            let _ = std::fs::remove_dir_all(&path);
            std::fs::rename(&victim, &path).expect("swap victim onto target");
        }
        if unsupported_checked_removals()
            .lock()
            .expect("fake checked-removal lock")
            .remove(&path)
        {
            return Err(fake_error(
                ErrorCode::Unsupported,
                "fake checked removal unsupported",
            ));
        }
        let Ok(actual) = fake_identity(&path) else {
            return Ok(false);
        };
        if &actual != expected {
            return Err(fake_error(
                ErrorCode::Forbidden,
                "fake checked removal identity changed",
            ));
        }
        self.remove_tree(relative).map(|()| true)
    }
    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        let path = self.path.join(relative);
        let identity = fake_identity(&path)?;
        if &identity != expected {
            return Err(fake_error(ErrorCode::Forbidden, "fake identity changed"));
        }
        Ok(fake_owned(path)?)
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakePinnedEntry {
    path: PathBuf,
    identity: Option<wefton_state_ports::filesystem::EntryIdentity>,
}

impl wefton_state_ports::filesystem::PinnedEntry for FakePinnedEntry {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        self.identity.clone()
    }

    fn check(&self) -> Result<(), WeftonError> {
        match (&self.identity, fake_identity(&self.path)) {
            (Some(expected), Ok(actual)) if *expected == actual => Ok(()),
            (None, Err(_)) => Ok(()),
            _ => Err(fake_error(
                ErrorCode::Forbidden,
                "fake pinned entry changed",
            )),
        }
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        self.check()
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

thread_local! {
    static FREE_SPACE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// What the fake disk says is free; `None`: the fake does not know.
pub(crate) fn set_free_space(free: Option<u64>) {
    FREE_SPACE.with(|cell| cell.set(free));
}

impl wefton_state_ports::filesystem::FilesystemPort for FakeFilesystem {
    fn disk_space(&self, _path: &Path) -> Result<(u64, u64), WeftonError> {
        FREE_SPACE
            .with(std::cell::Cell::get)
            .map(|free| (u64::MAX / 2, free))
            .ok_or_else(|| fake_error(ErrorCode::Unsupported, "fake disk space unknown"))
    }

    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "fake copy unsupported"))
    }

    fn entry_stat(
        &self,
        path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            // Like production: a missing path is NotFound, not a failure.
            if error.kind() == std::io::ErrorKind::NotFound {
                fake_error(ErrorCode::NotFound, "fake entry stat missing")
            } else {
                fake_error(ErrorCode::IoError, "fake entry stat failed")
            }
        })?;
        if is_link(&metadata) {
            return Err(fake_error(ErrorCode::Forbidden, "fake entry is a link"));
        }
        Ok(wefton_state_ports::filesystem::EntryStat {
            link_count: fake_link_count(path, &metadata),
            modified: metadata
                .modified()
                .map_err(|_| fake_error(ErrorCode::IoError, "fake modification time failed"))?,
        })
    }

    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        PINNED_DATA_ROOT
            .with(|slot| slot.borrow().clone())
            .ok_or_else(|| fake_error(ErrorCode::Forbidden, "fake data root is unbound"))
    }

    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        std::fs::canonicalize(path)
            .map_err(|_| fake_error(ErrorCode::IoError, "fake path resolution failed"))
    }

    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        Ok(std::fs::read_dir(path).is_ok())
    }

    fn checked_path(
        &self,
        path: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        let path = fake_pinned_path(path);
        let identity = match std::fs::symlink_metadata(&path) {
            Ok(metadata) if !is_link(&metadata) && (metadata.is_dir() || metadata.is_file()) => {
                let (device, inode) = fake_entry_numbers(&path, &metadata);
                Some(wefton_state_ports::filesystem::EntryIdentity {
                    device,
                    inode,
                    birth_time: metadata.created().unwrap_or(SystemTime::UNIX_EPOCH),
                    kind: if metadata.is_dir() {
                        wefton_state_ports::filesystem::EntryKind::Directory
                    } else {
                        wefton_state_ports::filesystem::EntryKind::File
                    },
                })
            }
            Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => None,
            _ => {
                return Err(fake_error(
                    ErrorCode::Forbidden,
                    "fake checked path refused",
                ));
            }
        };
        Ok(Box::new(FakePinnedEntry { path, identity }))
    }
    fn acquire(
        &self,
        request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        let identity = fake_identity(&request.registered_source)?;
        if identity != request.authorized_identity
            || identity.kind != wefton_state_ports::filesystem::EntryKind::Directory
        {
            return Err(fake_error(ErrorCode::Forbidden, "fake acquisition refused"));
        }
        let boundary = FakeBoundary {
            path: request.registered_source.clone(),
            identity,
        };
        if extra::use_default_listing(&request.registered_source) {
            Ok(Box::new(extra::DefaultListingBoundary(boundary)))
        } else {
            Ok(Box::new(boundary))
        }
    }
}

struct FakeCredentials;

impl wefton_state_ports::credentials::CredentialPort for FakeCredentials {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        Err(fake_error(
            ErrorCode::IoError,
            "credential port is not staged",
        ))
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fake_error(
            ErrorCode::IoError,
            "credential port is not staged",
        ))
    }
}

pub(crate) struct FakeState {
    pub(crate) store: FakeStore,
    pub(crate) other_store: FakeStore,
    pub(crate) port_accesses: AtomicU64,
    audit: FakeAudit,
    filesystem: FakeFilesystem,
    credentials: FakeCredentials,
}

impl FakeState {
    fn new() -> FakeState {
        FakeState {
            store: FakeStore::new(),
            other_store: FakeStore::new(),
            port_accesses: AtomicU64::new(0),
            audit: FakeAudit {
                records: Mutex::new(Vec::new()),
                fail_append: AtomicBool::new(false),
                attempts: AtomicU64::new(0),
            },
            filesystem: FakeFilesystem,
            credentials: FakeCredentials,
        }
    }
}

impl StatePorts for FakeState {
    fn store(&self) -> &dyn StorePort {
        self.port_accesses.fetch_add(1, Ordering::SeqCst);
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.port_accesses.fetch_add(1, Ordering::SeqCst);
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.port_accesses.fetch_add(1, Ordering::SeqCst);
        &self.filesystem
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.port_accesses.fetch_add(1, Ordering::SeqCst);
        &self.credentials
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.port_accesses.fetch_add(1, Ordering::SeqCst);
        match project_id {
            "test-project" => Ok(&self.store),
            "other-project" => Ok(&self.other_store),
            _ => Err(fake_error(ErrorCode::Forbidden, "fake project unavailable")),
        }
    }
}

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) struct FreshDir(PathBuf);
impl FreshDir {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}
impl AsRef<Path> for FreshDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
impl std::ops::Deref for FreshDir {
    type Target = Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Drop for FreshDir {
    fn drop(&mut self) {
        make_writable(&self.0, !cfg!(unix));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(crate) fn fresh_dir(prefix: &str) -> FreshDir {
    FreshDir(create_test_dir(
        &std::env::temp_dir(),
        &format!("u-review-copy-{prefix}"),
    ))
}

// The caller installs either a FreshDir guard or a disposable copy cleanup.
pub(crate) fn create_test_dir(parent: &Path, prefix: &str) -> PathBuf {
    for _ in 0..1000 {
        let id = TEST_SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = parent.join(format!("{prefix}-{}-{id}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory {}: {error}", dir.display()),
        }
    }
    panic!(
        "1000 test directories already exist for {prefix} in {}",
        parent.display()
    );
}

pub(crate) fn rm(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

pub(crate) fn make_writable_tree(path: &Path) {
    make_writable(path, true);
}

fn make_writable(path: &Path, include_files: bool) {
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            continue;
        };
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir()
            && let Ok(read) = std::fs::read_dir(&current)
        {
            stack.extend(read.filter_map(|entry| entry.ok().map(|item| item.path())));
        }
        if !include_files && !meta.is_dir() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = meta.permissions();
            permissions.set_mode(permissions.mode() | 0o200);
            let _ = std::fs::set_permissions(&current, permissions);
        }
        #[cfg(not(unix))]
        {
            let mut permissions = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(&current, permissions);
        }
    }
}

pub(crate) fn fixed_now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000)
}

pub(crate) fn fixed_mtime(now: SystemTime, age_secs: u64) -> SystemTime {
    now - Duration::from_secs(age_secs)
}

pub(crate) fn canonical_fixture_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).expect("canonical fixture path")
}

pub(crate) fn ordinary_fixture_path(path: &Path) -> PathBuf {
    let text = canonical_fixture_path(path).to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            text
        };
        PathBuf::from(stripped.replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(text)
    }
}

fn is_fixture_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(crate) fn set_mtime(path: &Path, time: SystemTime) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .expect("test open for mtime")
            .set_modified(time)
            .expect("test set mtime");
    }
    #[cfg(not(windows))]
    {
        std::fs::File::open(path)
            .expect("test open for mtime")
            .set_modified(time)
            .expect("test set mtime");
    }
}

pub(crate) fn make_state() -> Arc<FakeState> {
    Arc::new(FakeState::new())
}

pub(crate) struct FakeClock;

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(2_000_000_000))
            .expect("fixed time in range")
    }

    fn sleep(&self, _ms: u64) {
        panic!("sleep not supported by fake clock")
    }

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "clock reconciliation not supported",
        ))
    }
}

pub(crate) fn copies_of(state: &Arc<FakeState>) -> ReviewCopies {
    copies_with_git(state)
}

pub(crate) fn setup_tree(files: &[(&str, &str)]) -> (FreshDir, PathBuf, PathBuf) {
    let base = fresh_dir("tree");
    let data = base.join("data");
    let work = base.join("worker");
    for (name, content) in files {
        let path = work.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("test fixture dir");
        }
        std::fs::write(&path, content).expect("test fixture file");
    }
    (base, data, work)
}

pub(crate) fn mkreq(
    data: &Path,
    work: &Path,
    task: &str,
    agent: &str,
    rev: u64,
    max: u64,
) -> CreateCopyRequest {
    if data.is_absolute() {
        pin_data_root(data);
    }
    if work.is_dir() {
        ensure_git_repo(work);
        commit_worktree(work);
    }
    mkreq_bare(data, work, task, agent, rev, max)
}

pub(crate) fn create_ok(
    state: &Arc<FakeState>,
    data: &Path,
    work: &Path,
    task: &str,
    agent: &str,
    rev: u64,
) -> ReviewCopy {
    let copies = copies_of(state);
    create_review_copy(&copies, &mkreq(data, work, task, agent, rev, 1024 * 1024))
        .expect("test create succeeds")
}

pub(crate) fn prepare_worktree(work: &Path) {
    ensure_git_repo(work);
    commit_worktree(work);
}

pub(crate) fn mkreq_bare(
    data: &Path,
    work: &Path,
    task: &str,
    agent: &str,
    rev: u64,
    max: u64,
) -> CreateCopyRequest {
    if data.is_absolute() {
        pin_data_root(data);
    }
    CreateCopyRequest {
        data_dir: data.to_path_buf(),
        worktree: work.to_path_buf(),
        task_id: task.to_string(),
        reviewer_agent_id: agent.to_string(),
        report_revision: rev,
        max_bytes: max,
    }
}

#[path = "review_copy_fakes/git.rs"]
pub(crate) mod git;
pub(crate) use git::*;

#[path = "review_copy_fakes/records.rs"]
pub(crate) mod records;
pub(crate) use records::*;

#[path = "review_copy_fakes/probe.rs"]
pub(crate) mod probe;
pub(crate) use probe::*;

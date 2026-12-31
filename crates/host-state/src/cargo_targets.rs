mod cache;
mod exclude;

pub(crate) use cache::prune;
pub use cache::{
    CacheLimits, DEFAULT_PROJECT_ENTRIES, cache_limits, cache_reports, clean_after_turn,
    effective_cache_limits,
};

use rustix::fs::{
    CWD, FlockOperation, Mode, OFlags, ResolveFlags, flock, mkdirat, openat, openat2,
};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_foundation::sha256_hex;

const ROOT: &str = "cargo-targets";
const MAX_SLOTS: usize = 4096;
const MAX_ENTRIES: usize = 500_000;
const MAX_PATH: u64 = 4096;
const PREPARE_LOCK_BUDGET: Duration = Duration::from_secs(5);
pub const TURN_SLOT_WAIT: Duration = Duration::from_secs(6);
const PRUNE_BUDGET: Duration = Duration::from_secs(30);
/// One slot's own time for measurement and eviction.
const SLOT_WALK_BUDGET: Duration = Duration::from_secs(5);
const GENERATION_FILE: &str = ".wefton-target-generation";
const DIR: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn lock_exclusive_until(
    file: &File,
    until: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    loop {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::WOULDBLOCK) => {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let Some(remaining) = until.checked_duration_since(Instant::now()) else {
                    return Err(io::ErrorKind::TimedOut.into());
                };
                if remaining.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Only a contended slot is retried. Reopen it on every attempt so a
/// closer that evicted it cannot leave the waiter with the old lease.
fn wait_for_slot<T>(
    until: Instant,
    cancelled: &dyn Fn() -> bool,
    mut attempt: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    loop {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match attempt() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let remaining = until.saturating_duration_since(Instant::now());
                std::thread::sleep(remaining.min(Duration::from_millis(10)));
            }
            result => return result,
        }
    }
}

fn refused() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn proc_fd(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

pub(crate) fn open_dir(path: &Path) -> io::Result<File> {
    if !path.is_absolute() || path == Path::new("/") {
        return Err(refused());
    }
    let mut dir = File::from(openat(CWD, "/", DIR, Mode::empty())?);
    for part in path.components().skip(1) {
        let Component::Normal(part) = part else {
            return Err(refused());
        };
        dir = File::from(openat(&dir, part, DIR, Mode::empty())?);
    }
    Ok(dir)
}

pub(crate) fn owned_dir(parent: &File, name: &str, create: bool) -> io::Result<File> {
    if create {
        match mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let dir = File::from(openat(parent, name, DIR, Mode::empty())?);
    let meta = dir.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o7777 != 0o700 {
        return Err(refused());
    }
    Ok(dir)
}

/// The data dir must be ours, never group- or world-writable, and never on
/// a tmpfs: a kept cache on a memory disk would evict real builds for
/// readings that vanish on reboot.
pub(crate) fn check_data_dir(data: &File) -> io::Result<()> {
    let meta = data.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o022 != 0
        || rustix::fs::fstatfs(data)?.f_type == libc::TMPFS_MAGIC
    {
        return Err(refused());
    }
    Ok(())
}

fn key(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn record(worktree: &Path) -> io::Result<String> {
    let path = worktree
        .to_str()
        .filter(|path| !path.contains(char::is_control) && path.len() < MAX_PATH as usize)
        .ok_or_else(refused)?;
    let dir = open_dir(worktree)?;
    let meta = dir.metadata()?;
    let created = match meta.created() {
        Ok(time) => time
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos(),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => 0,
        Err(error) => return Err(error),
    };
    let generation = read_generation(&generation_dir(&dir)?)?;
    Ok(format!(
        "{}:{}:{created}:{generation}\n{path}",
        meta.dev(),
        meta.ino(),
    ))
}

// Git metadata is outside the tracked tree; do not place our marker in the clone.
fn generation_dir(dir: &File) -> io::Result<File> {
    match openat(dir, ".git", DIR, Mode::empty()) {
        Ok(git) => {
            let git = File::from(git);
            if git.metadata()?.uid() != rustix::process::geteuid().as_raw() {
                return Err(refused());
            }
            Ok(git)
        }
        Err(rustix::io::Errno::NOENT) => dir.try_clone(),
        Err(error) => Err(error.into()),
    }
}

fn read_generation(dir: &File) -> io::Result<String> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "cargo target generation refused",
        )
    };
    let file = match openat(
        dir,
        GENERATION_FILE,
        OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Err(io::ErrorKind::NotFound.into()),
        Err(rustix::io::Errno::LOOP) => return Err(invalid()),
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata().map_err(|_| invalid())?;
    if !meta.is_file() || meta.uid() != rustix::process::geteuid().as_raw() || meta.nlink() != 1 {
        return Err(invalid());
    }
    let mut text = String::new();
    file.take(65)
        .read_to_string(&mut text)
        .map_err(|_| invalid())?;
    if key(&text) { Ok(text) } else { Err(invalid()) }
}

fn fresh_generation(dir: &File) -> io::Result<String> {
    static SALT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let meta = dir.metadata()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let salt = SALT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(sha256_hex(
        format!(
            "{}:{}:{now}:{}:{salt}",
            meta.dev(),
            meta.ino(),
            std::process::id()
        )
        .as_bytes(),
    ))
}

fn ensure_generation(dir: &File) -> io::Result<String> {
    for _ in 0..50 {
        match read_generation(dir) {
            Ok(generation) => return Ok(generation),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let fresh = fresh_generation(dir)?;
                match openat(
                    dir,
                    GENERATION_FILE,
                    OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::WRONLY
                        | OFlags::CLOEXEC
                        | OFlags::NOFOLLOW,
                    Mode::RUSR,
                ) {
                    Ok(file) => {
                        File::from(file).write_all(fresh.as_bytes())?;
                        return Ok(fresh);
                    }
                    Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
            Err(error) => return Err(error),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(refused())
}

fn worktree_record(slot: &File) -> io::Result<String> {
    let file = File::from(openat(
        slot,
        "worktree",
        OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o600
        || meta.len() > MAX_PATH + 128
    {
        return Err(refused());
    }
    let mut text = String::new();
    file.take(MAX_PATH + 129).read_to_string(&mut text)?;
    Ok(text)
}

fn open_lease(slot: &File, create: bool) -> io::Result<File> {
    let mut flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    if create {
        flags |= OFlags::CREATE;
    }
    let lease = File::from(openat(slot, "lease", flags, Mode::RUSR)?);
    let meta = lease.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o400
        || meta.len() != 0
    {
        return Err(refused());
    }
    Ok(lease)
}

/// The folder of `data` that holds every kept build.
pub fn root_of(data: &Path) -> PathBuf {
    data.join(ROOT)
}

pub struct CargoTarget {
    path: PathBuf,
    dir: File,
    lease: File,
    identity: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetMountExpectation {
    pub dev: u64,
    pub ino: u64,
}

impl CargoTarget {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn lease(&self) -> std::os::fd::BorrowedFd<'_> {
        self.lease.as_fd()
    }

    pub fn mount_expectation(&self) -> Option<TargetMountExpectation> {
        self.dir.metadata().ok().map(|meta| TargetMountExpectation {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    pub fn matches(&self, data: &Path, worktree: &Path, guest: &Path) -> bool {
        self.path.starts_with(data.join(ROOT))
            && record(worktree).is_ok_and(|identity| identity == self.identity)
            && self
                .path
                .parent()
                .and_then(|path| open_dir(path).ok())
                .and_then(|slot| target_probe(&slot).ok().flatten())
                .is_some_and(|file| self.same_dir(&file))
            && openat(CWD, guest, OFlags::PATH | DIR, Mode::empty())
                .is_ok_and(|file| self.same_dir(&File::from(file)))
    }

    fn same_dir(&self, file: &File) -> bool {
        self.dir.metadata().is_ok_and(|expected| {
            file.metadata().is_ok_and(|found| {
                found.is_dir() && expected.dev() == found.dev() && expected.ino() == found.ino()
            })
        })
    }
}

pub fn prepare(data: &Path, project: &str, worktree: &Path) -> io::Result<CargoTarget> {
    prepare_bounded(
        data,
        project,
        worktree,
        Instant::now() + PREPARE_LOCK_BUDGET,
        &|| false,
    )
}

/// The kept build folder for a worktree, when one exists: the cargo target
/// slot whose worktree record matches this worktree's identity. Pure read:
/// no lock, no write, no slot creation. `None` when there is no slot, no
/// generation marker, or anything fails to validate.
///
/// Whose folder it is comes from its place only: the parent handle wefton
/// opened, the name from wefton's own record, our owner, a real folder and
/// no link. Never from its mode: the seat can chmod what is mounted into
/// it, so a changed mode changes nothing here. Repair happens later,
/// through the handle, after the slot's exclusive lease is held.
pub fn kept_target_for(data: &Path, project: &str, worktree: &Path) -> Option<PathBuf> {
    let cache = data.join(ROOT);
    if project.is_empty() || worktree.starts_with(&cache) || cache.starts_with(worktree) {
        return None;
    }
    let identity = record(worktree).ok()?;
    let project = sha256_hex(project.as_bytes());
    let id = sha256_hex(identity.as_bytes());
    let slot = open_dir(&cache.join(&project).join(&id)).ok()?;
    if worktree_record(&slot).ok()? != identity {
        return None;
    }
    target_probe(&slot).ok()??;
    Some(cache.join(project).join(id).join("target"))
}

/// Whether `slot/target` is wefton's own folder, by place only: our owner,
/// a real folder, no link. The mode is not looked at; `None` when the name
/// is absent. Pure read: no repair, so it is safe on a slot in use.
pub(crate) fn target_probe(slot: &File) -> io::Result<Option<File>> {
    let probe = match openat(
        slot,
        "target",
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(probe) => File::from(probe),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    check_target(&probe)?;
    Ok(Some(probe))
}

fn check_target(probe: &File) -> io::Result<()> {
    let meta = probe.metadata()?;
    if !meta.is_dir() {
        // A link or file where our folder belongs refuses like a failed
        // dir open, loud as before.
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "cargo target is not a folder",
        ));
    }
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(refused());
    }
    Ok(())
}

pub fn prepare_bounded(
    data: &Path,
    project: &str,
    worktree: &Path,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<CargoTarget> {
    prepare_target(data, project, worktree, deadline, cancelled, true)
}

/// Turns wait briefly for the selected slot's exclusive lease. A new
/// slot can still use scratch when an unrelated pass holds the root.
pub fn prepare_for_turn(
    data: &Path,
    project: &str,
    worktree: &Path,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<CargoTarget> {
    prepare_target(data, project, worktree, deadline, cancelled, false)
}

fn prepare_target(
    data: &Path,
    project: &str,
    worktree: &Path,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
    wait_for_root: bool,
) -> io::Result<CargoTarget> {
    let cache = data.join(ROOT);
    if project.is_empty() || worktree.starts_with(&cache) || cache.starts_with(worktree) {
        return Err(refused());
    }
    if cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let work = open_dir(worktree)?;
    exclude::ensure(&work, deadline, cancelled)?;
    ensure_generation(&generation_dir(&work)?)?;
    let identity = record(worktree)?;
    let project = sha256_hex(project.as_bytes());
    let id = sha256_hex(identity.as_bytes());
    let lock_budget = if wait_for_root {
        PREPARE_LOCK_BUDGET
    } else {
        TURN_SLOT_WAIT
    };
    let until = deadline.min(Instant::now() + lock_budget);
    let data_dir = open_dir(data)?;
    check_data_dir(&data_dir)?;
    let path = cache.join(&project).join(&id).join("target");
    let root = owned_dir(&data_dir, ROOT, true)?;
    if wait_for_root {
        lock_exclusive_until(&root, until, cancelled)?;
    } else {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let open = || open_kept(&root, &project, &id, &identity, &path);
        let contended = match open() {
            Ok(target) => return Ok(target),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        let lock_root = || Ok(flock(&root, FlockOperation::NonBlockingLockExclusive)?);
        if contended {
            match wait_for_slot(until, cancelled, open) {
                Ok(target) => return Ok(target),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            wait_for_slot(until, cancelled, lock_root)?;
        } else {
            lock_root()?;
        }
    }
    if record(worktree)? != identity {
        return Err(refused());
    }
    let project_dir = owned_dir(&root, &project, true)?;
    let created = match mkdirat(&project_dir, &id, Mode::RWXU) {
        Ok(()) => true,
        Err(rustix::io::Errno::EXIST) => false,
        Err(error) => return Err(error.into()),
    };
    let target =
        owned_dir(&project_dir, &id, false).and_then(|slot| prepare_slot(&slot, identity, path));
    if target.is_err() && created {
        // Only the files this attempt can have created. A failed launch
        // never walks or removes the contents of a kept target.
        if let Ok(slot) = owned_dir(&project_dir, &id, false) {
            use rustix::fs::{AtFlags, unlinkat};
            let _ = unlinkat(&slot, "target", AtFlags::REMOVEDIR);
            let _ = unlinkat(&slot, "lease", AtFlags::empty());
            let _ = unlinkat(&slot, "worktree", AtFlags::empty());
            let _ = unlinkat(&project_dir, id.as_str(), AtFlags::REMOVEDIR);
        }
    }
    target
}

fn open_kept(
    root: &File,
    project: &str,
    id: &str,
    identity: &str,
    path: &Path,
) -> io::Result<CargoTarget> {
    use rustix::fs::{AtFlags, statat};
    let parent = owned_dir(root, project, false)?;
    let slot = owned_dir(&parent, id, false)?;
    let lease = open_lease(&slot, false)?;
    flock(&lease, FlockOperation::NonBlockingLockShared)?;
    // A cleaner could have moved the slot before we locked its lease.
    // Verify its place while the shared lease prevents a new move.
    let here = statat(&parent, id, AtFlags::SYMLINK_NOFOLLOW)?;
    let pinned = slot.metadata()?;
    if here.st_dev != pinned.dev() || here.st_ino != pinned.ino() {
        return Err(io::ErrorKind::NotFound.into());
    }
    if worktree_record(&slot)? != identity {
        return Err(refused());
    }
    leased_target(&slot, identity.to_owned(), path.to_owned(), lease)
}

fn prepare_slot(slot: &File, identity: String, path: PathBuf) -> io::Result<CargoTarget> {
    match openat(
        slot,
        "worktree",
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    ) {
        Ok(file) => File::from(file).write_all(identity.as_bytes())?,
        Err(rustix::io::Errno::EXIST) if worktree_record(slot)? == identity => {}
        Err(error) => return Err(error.into()),
    }
    match mkdirat(slot, "target", Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    let lease = open_lease(slot, true)?;
    flock(&lease, FlockOperation::NonBlockingLockShared)?;
    leased_target(slot, identity, path, lease)
}

fn leased_target(
    slot: &File,
    identity: String,
    path: PathBuf,
    lease: File,
) -> io::Result<CargoTarget> {
    let dir = target_probe(slot)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if rustix::fs::fstatfs(&dir)?.f_type == libc::TMPFS_MAGIC {
        return Err(refused());
    }
    slot.set_modified(SystemTime::now())?;
    Ok(CargoTarget {
        path,
        dir,
        lease,
        identity,
    })
}

/// Number of directory levels that can be entered, including the root.
pub const WALK_DEPTH: u8 = 128;

fn pin(parent: impl AsFd, name: impl AsRef<OsStr>) -> io::Result<File> {
    Ok(File::from(openat2(
        parent,
        name.as_ref(),
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
    )?))
}

/// Reopen the handle for listing. A seat can make its own directory
/// unreadable. Its pin, including the mode check, still names that inode.
fn readable(dir: &File, repair: bool) -> io::Result<File> {
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(refused());
    }
    if repair && meta.mode() & 0o700 != 0o700 {
        fs::set_permissions(proc_fd(dir), fs::Permissions::from_mode(0o700))?;
    }
    if !repair && meta.mode() & 0o500 != 0o500 {
        return Err(refused());
    }
    Ok(File::from(openat(dir, ".", DIR, Mode::empty())?))
}

fn across_mount(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EXDEV)
}

struct Walk {
    left: u64,
    until: Instant,
}

impl Walk {
    fn available(&self) -> bool {
        self.left > 0 && Instant::now() < self.until
    }

    fn entry(&mut self) -> bool {
        if !self.available() {
            return false;
        }
        self.left -= 1;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptAccess {
    Mount,
    Unreadable,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum KeptEnd {
    #[default]
    Complete,
    OutOfTime,
    TooDeep,
    NotEnterable(KeptAccess),
}

impl KeptEnd {
    fn priority(self) -> u8 {
        match self {
            Self::Complete | Self::OutOfTime => 0,
            Self::NotEnterable(KeptAccess::Unreadable) => 1,
            Self::TooDeep => 2,
            Self::NotEnterable(KeptAccess::Mount) => 3,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct KeptUsage {
    pub bytes: u64,
    pub allocated: u64,
    pub logical: u64,
    pub entries: u64,
    pub end: KeptEnd,
}

/// An open directory stream per level. A pause keeps the kernel's position
/// even in a directory with too many entries for one look.
#[derive(Debug, Default)]
pub struct KeptWalk {
    folders: Vec<rustix::fs::Dir>,
    linked: HashSet<(u64, u64)>,
    size: KeptUsage,
    obstruction: KeptEnd,
}

impl KeptWalk {
    pub fn obstruction(&self) -> KeptEnd {
        self.obstruction
    }

    fn blocked(&mut self, end: KeptEnd) {
        if end.priority() > self.obstruction.priority() {
            self.obstruction = end;
        }
    }

    fn error(&mut self, error: &io::Error) {
        if across_mount(error) {
            self.blocked(KeptEnd::NotEnterable(KeptAccess::Mount));
        } else if error.kind() != io::ErrorKind::NotFound {
            self.blocked(KeptEnd::NotEnterable(KeptAccess::Unreadable));
        }
    }

    fn enter(&mut self, dir: &File, repair: bool) {
        match readable(dir, repair).and_then(|file| Ok(rustix::fs::Dir::new(file)?)) {
            Ok(folder) => self.folders.push(folder),
            Err(error) => self.error(&error),
        }
    }

    fn begin(&mut self, target: io::Result<File>, repair: bool) {
        *self = Self::default();
        match target.and_then(|target| {
            check_target(&target)?;
            self.size.allocated = target.metadata()?.blocks().saturating_mul(512);
            self.size.entries = 1;
            Ok(target)
        }) {
            Ok(target) => self.enter(&target, repair),
            Err(error) => {
                self.error(&error);
                if error.kind() == io::ErrorKind::NotFound {
                    self.blocked(KeptEnd::NotEnterable(KeptAccess::Unreadable));
                }
            }
        }
    }

    fn count(&mut self, child: &File, repair: bool) -> io::Result<()> {
        let meta = child.metadata()?;
        self.size.entries += 1;
        let allocated = meta.blocks().saturating_mul(512);
        self.size.bytes = self.size.bytes.saturating_add(allocated.max(meta.len()));
        // The byte cap counts all names. For the floor estimate, retain a
        // bounded set of hard links and omit new ones after it fills.
        if meta.is_dir()
            || meta.nlink() <= 1
            || (self.linked.len() < MAX_ENTRIES && self.linked.insert((meta.dev(), meta.ino())))
        {
            self.size.allocated = self.size.allocated.saturating_add(allocated);
            if meta.is_file() {
                self.size.logical = self.size.logical.saturating_add(meta.len());
            }
        }
        if meta.is_dir() {
            if self.folders.len() == usize::from(WALK_DEPTH) {
                self.blocked(KeptEnd::TooDeep);
            } else {
                self.enter(child, repair);
            }
        }
        Ok(())
    }

    fn advance(&mut self, walk: &mut Walk, repair: bool) -> KeptUsage {
        while let Some(folder) = self.folders.last_mut() {
            if !walk.available() {
                return KeptUsage {
                    end: KeptEnd::OutOfTime,
                    ..self.size
                };
            }
            let entry = match folder.read() {
                Some(Ok(entry)) => entry,
                end => {
                    self.folders.pop();
                    if let Some(Err(error)) = end {
                        self.error(&error.into());
                    }
                    continue;
                }
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            walk.left -= 1;
            let child = folder
                .fd()
                .map_err(io::Error::from)
                .and_then(|fd| pin(fd, OsStr::from_bytes(name.to_bytes())));
            if let Err(error) = child.and_then(|child| self.count(&child, repair)) {
                self.error(&error);
            }
        }
        KeptUsage {
            end: self.obstruction,
            ..self.size
        }
    }

    /// The watch keeps the cursor after a time slice and starts a fresh
    /// count once its current pass has finished.
    pub fn look(&mut self, path: &Path, until: Instant, entries: u64) -> KeptUsage {
        let mut walk = Walk {
            left: entries,
            until,
        };
        if self.folders.is_empty() {
            if !walk.available() {
                self.obstruction = KeptEnd::Complete;
                return KeptUsage {
                    end: KeptEnd::OutOfTime,
                    ..KeptUsage::default()
                };
            }
            let target = path
                .parent()
                .zip(path.file_name())
                .ok_or_else(refused)
                .and_then(|(parent, name)| pin(open_dir(parent)?, name));
            self.begin(target, false);
        }
        self.advance(&mut walk, false)
    }
}

/// A read-only snapshot for the spaces view. Running watches keep their own cursor.
pub fn kept_usage(path: &Path, until: Instant, entries: u64) -> KeptUsage {
    KeptWalk::default().look(path, until, entries)
}

fn missing(identity: &str) -> io::Result<bool> {
    let (_, path) = identity.split_once('\n').ok_or_else(refused)?;
    match record(Path::new(path)) {
        Ok(actual) => Ok(actual != identity),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn on_disk_fixture(label: &str) -> PathBuf {
        let mut base = std::env::current_exe().expect("test executable path");
        base.pop();
        if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
            base.pop();
            base.pop();
        }
        let dir = base.join(format!(
            "wefton-cargo-targets-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn prepare_keeps_git_worktree_clean() {
        use std::process::Command;
        let root = on_disk_fixture("git-clean");
        let data = root.join("data");
        let work = root.join("work");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&work).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&work)
                .status()
                .unwrap()
                .success()
        );
        fs::remove_dir_all(work.join(".git/info")).unwrap();
        fs::write(work.join(GENERATION_FILE), "a".repeat(64)).unwrap();
        fs::set_permissions(
            work.join(GENERATION_FILE),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        let _target = prepare(&data, "proj", &work).unwrap();
        let status = Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=all"])
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(status.status.success());
        assert!(
            status.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&status.stdout)
        );
    }

    #[test]
    fn legacy_exclude_refuses_symlinks() {
        use std::process::Command;
        let root = on_disk_fixture("exclude-link");
        let data = root.join("data");
        let work = root.join("work");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&work).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&work)
                .status()
                .unwrap()
                .success()
        );
        fs::write(work.join(GENERATION_FILE), "a".repeat(64)).unwrap();
        let sentinel = root.join("sentinel");
        fs::write(&sentinel, b"unchanged").unwrap();
        let exclude = work.join(".git/info/exclude");
        fs::remove_file(&exclude).unwrap();
        symlink(&sentinel, &exclude).unwrap();
        assert!(prepare(&data, "proj", &work).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"unchanged");
        assert!(fs::symlink_metadata(exclude).unwrap().is_symlink());
    }

    #[test]
    fn prepare_persists_isolates_and_matches_strictly() {
        let root = on_disk_fixture("prepare");
        let data = root.join("data");
        let work_a = root.join("work-a");
        let work_b = root.join("work-b");
        let outside = root.join("outside");
        for dir in [&data, &work_a, &work_b, &outside] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }

        let first = prepare(&data, "proj-a", &work_a).unwrap();
        fs::write(first.path().join("witness"), b"ok").unwrap();
        assert_eq!(first.path().metadata().unwrap().mode() & 0o7777, 0o700);
        assert!(first.matches(&data, &work_a, first.path()));
        assert!(!first.matches(&data, &work_a, &outside));
        assert!(!first.matches(&data, &work_b, first.path()));
        assert!(!first.matches(&outside, &work_a, first.path()));

        let second = prepare(&data, "proj-a", &work_a).unwrap();
        assert_eq!(first.path(), second.path());
        assert_eq!(fs::read(second.path().join("witness")).unwrap(), b"ok");

        let other_worktree = prepare(&data, "proj-a", &work_b).unwrap();
        assert_ne!(first.path(), other_worktree.path());
        assert!(!other_worktree.path().join("witness").exists());

        let other_project = prepare(&data, "proj-b", &work_a).unwrap();
        assert_ne!(first.path(), other_project.path());
        assert!(!other_project.path().join("witness").exists());

        drop((first, second, other_worktree, other_project));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lock_exclusive_until_retries_and_times_out() {
        let root = on_disk_fixture("lock");
        let lock_path = root.join("lock");
        let holder = File::create(&lock_path).unwrap();
        flock(&holder, FlockOperation::NonBlockingLockExclusive).unwrap();

        let waiter = File::open(&lock_path).unwrap();
        let err =
            lock_exclusive_until(&waiter, Instant::now() + Duration::from_millis(30), &|| {
                false
            })
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            drop(holder);
        });
        lock_exclusive_until(&waiter, Instant::now() + Duration::from_secs(2), &|| false).unwrap();
        assert_eq!(
            lock_exclusive_until(&waiter, Instant::now() + Duration::from_secs(2), &|| true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        release.join().unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn prepare_bounded_honors_deadline_and_cancellation() {
        let root = on_disk_fixture("bounded");
        let data = root.join("data");
        let work = root.join("work");
        for dir in [&data, &work] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        prepare(&data, "proj", &work).unwrap();
        let lock = File::open(data.join(ROOT)).unwrap();
        flock(&lock, FlockOperation::NonBlockingLockExclusive).unwrap();

        let Err(err) = prepare_bounded(&data, "proj", &work, Instant::now(), &|| false) else {
            panic!("prepare past its deadline must time out");
        };
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        let Err(err) = prepare_bounded(
            &data,
            "proj",
            &work,
            Instant::now() + Duration::from_secs(5),
            &|| true,
        ) else {
            panic!("cancelled prepare must abort");
        };
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        let started = Instant::now();
        let Err(err) = prepare_bounded(
            &data,
            "proj",
            &work,
            Instant::now() + Duration::from_millis(100),
            &|| false,
        ) else {
            panic!("contended prepare must time out");
        };
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "a contended prepare must stop at the caller deadline, not after five seconds"
        );
        drop(lock);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn kept_launch_waits_for_its_slot_lease_and_checks_the_deadline() {
        let root =
            tempfile::tempdir_in(std::env::current_exe().unwrap().parent().unwrap()).unwrap();
        let (data, work) = (root.path().join("data"), root.path().join("work"));
        for dir in [&data, &work] {
            fs::create_dir(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let target = prepare(&data, "proj", &work).unwrap();
        let path = target.path().to_owned();
        drop(target);
        let lease = File::open(path.parent().unwrap().join("lease")).unwrap();
        flock(&lease, FlockOperation::NonBlockingLockExclusive).unwrap();
        let deadline = Instant::now() + Duration::from_millis(75);
        let error = prepare_for_turn(&data, "proj", &work, deadline, &|| false)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(Instant::now() >= deadline);

        std::thread::scope(|scope| {
            let (attempting, tried) = std::sync::mpsc::sync_channel(1);
            let (data, work) = (&data, &work);
            let wait = scope.spawn(move || {
                prepare_for_turn(
                    data,
                    "proj",
                    work,
                    Instant::now() + Duration::from_secs(2),
                    &|| {
                        let _ = attempting.try_send(());
                        false
                    },
                )
            });
            tried.recv_timeout(Duration::from_secs(1)).unwrap();
            std::thread::sleep(Duration::from_millis(75));
            assert!(
                !wait.is_finished(),
                "launch returned while its slot was held"
            );
            drop(lease);
            assert_eq!(wait.join().unwrap().unwrap().path(), path);
        });
    }

    #[test]
    fn kept_launch_opens_over_cap_and_locked_targets_without_changing_modes() {
        let root =
            tempfile::tempdir_in(std::env::current_exe().unwrap().parent().unwrap()).unwrap();
        let (data, work) = (root.path().join("data"), root.path().join("work"));
        for dir in [&data, &work] {
            fs::create_dir(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let slot = prepare(&data, "proj", &work).unwrap();
        let path = slot.path().to_owned();
        let artifact = path.join("old");
        let locked = path.join("locked");
        File::create(&artifact).unwrap().set_len(2 << 20).unwrap();
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        drop(slot);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(prepare(&data, "proj", &work).is_ok());
        let root_lock = File::open(data.join(ROOT)).unwrap();
        flock(&root_lock, FlockOperation::NonBlockingLockExclusive).unwrap();
        for mode in [0o750, 0o000] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let prepared = prepare_for_turn(
                &data,
                "proj",
                &work,
                Instant::now() + Duration::from_secs(1),
                &|| false,
            );
            let after = fs::symlink_metadata(&path).unwrap().permissions();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(prepared.unwrap().path(), path);
            assert_eq!(after.mode() & 0o7777, mode);
            assert_eq!(locked.metadata().unwrap().mode() & 0o7777, 0);
            assert_eq!(artifact.metadata().unwrap().len(), 2 << 20);
        }
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn prune_removes_orphans_enforces_caps_and_refuses_symlinks() {
        let root = on_disk_fixture("prune");
        let data = root.join("data");
        let work_orphan = root.join("work-orphan");
        let work_live = root.join("work-live");
        let sentinel = root.join("sentinel");
        for dir in [&data, &work_orphan, &work_live, &sentinel] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(sentinel.join("keep"), b"safe").unwrap();

        let orphan = prepare(&data, "proj-a", &work_orphan).unwrap();
        let orphan_path = orphan.path().to_path_buf();
        let live = prepare(&data, "proj-a", &work_live).unwrap();
        let live_path = live.path().to_path_buf();
        drop((orphan, live));

        fs::remove_dir_all(&work_orphan).unwrap();
        let (removed, deferred) = prune(&data, "proj-a", Default::default()).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(deferred, 0);
        assert!(!orphan_path.exists());
        assert!(live_path.is_dir());

        fs::remove_dir(&live_path).unwrap();
        symlink(&sentinel, &live_path).unwrap();
        let err = prune(&data, "proj-a", Default::default()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotADirectory);
        assert!(fs::symlink_metadata(&live_path).unwrap().is_symlink());
        assert_eq!(fs::read(sentinel.join("keep")).unwrap(), b"safe");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_project_evicted_by_another_shows_what_it_still_holds() {
        let root = on_disk_fixture("other-bytes");
        let data = root.join("data");
        let (work_a, work_b) = (root.join("work-a"), root.join("work-b"));
        for dir in [&data, &work_a, &work_b] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let other = prepare(&data, "proj-b", &work_b).unwrap();
        fs::write(other.path().join("blob"), vec![1_u8; 64 * 1024]).unwrap();
        drop(other);
        prune(&data, "proj-b", Default::default()).unwrap();
        drop(prepare(&data, "proj-a", &work_a).unwrap());
        let none = wefton_state_ports::filesystem::CargoCacheSettings {
            project_bytes: None,
            total_bytes: Some(0),
            project_entries: None,
        };
        prune(&data, "proj-a", none).unwrap();

        let report = cache::cache_reports(&data)
            .into_iter()
            .find(|report| report["project"] == "proj-b")
            .expect("record of the other project");
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(report["bytes"], 0, "{report}");
    }
}

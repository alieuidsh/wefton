//! On Linux a vendor-verified runtime runs only from wefton's private,
//! read-only copy of the package it was verified as.
//!
//! Once the installed package has matched the vendor's signed package, every
//! file is copied from the handle it was verified through into
//! `<data>/runtimes/snapshots/<closure digest>/`, one read per file, hashing
//! exactly the bytes written and comparing them with the verified hash. The
//! files are then made owner-only and read-only (0400, or 0500 where the
//! vendor's file is executable, since a file without an execute bit cannot
//! run) and the folders 0500, so the copy stays private like the rest of
//! the data folder. A copy an older wefton left group-readable (0444/0555)
//! is tightened to these modes when it is next reused, after its bytes
//! still verify. Every probe and launch rehashes the copy, never the vendor
//! folder, and the sandbox binds the copy's executable and helpers read-only
//! at the paths the runtime expects, so what runs is byte for byte what was
//! verified whatever happens to the vendor folder afterwards.
//!
//! Threat model. In scope: the sandboxed agents, which never see wefton's
//! data folder and reach the copied files only through read-only binds, and
//! package updaters (npm, the vendor's own updater), which rewrite or rename
//! files in the install folder but never in wefton's data folder; the copy
//! closes both. Out of scope: other processes of the same OS user on the
//! host, which can already debug or rewrite wefton itself. Windows makes no
//! copy: it keeps the verified files open with read sharing only, so they
//! cannot be written or renamed while held.

use std::ffi::{CStr, CString};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, Stat, fchmod, open, openat, statat, unlinkat,
};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use wefton_contracts::runtime_list::admissions::LocalAdmission;

use super::host_admission::{CheckedClosure, HeldPackageFile};

/// Where the copies live under the data folder.
pub(crate) fn snapshots_dir(data_root: &Path) -> PathBuf {
    data_root.join("runtimes").join("snapshots")
}

/// A verified copy and the closure that rechecks it. The copy's
/// executable travels as a held program: its path reads only by borrow,
/// and its install lock lives in this snapshot until the snapshot's
/// launch guard takes over at spawn.
pub(crate) struct Snapshot {
    pub(crate) digest: String,
    held: wefton_isolation_backends::run_lease_sync::HeldProgram,
    pub(crate) closure: CheckedClosure,
}

impl Snapshot {
    /// The copy's executable, borrowed: valid only while this snapshot
    /// (and its install lock) lives.
    pub(crate) fn executable(&self) -> &Path {
        self.held.path()
    }
}

/// The copy's mark: which install it runs as. Written into staging before
/// the atomic rename, so a renamed copy always carries it and staging
/// never does. Prune and uninstall read it to take the copy's exclusive
/// lock before removing it. Store the ids, work the rest out.
pub(crate) const SNAPSHOT_MARK: &str = ".wefton-mark";

/// A copy's install identity, from its mark.
pub(crate) struct SnapshotMark {
    pub(crate) runtime: String,
    pub(crate) executable_sha256: String,
}

/// Read and validate a copy's mark: at most 4 KiB, plain JSON with a
/// non-empty runtime and a digest the install derivation accepts.
/// Missing or bad means leftover, never a refusal.
pub(crate) fn read_snapshot_mark(copy: &Path) -> Option<SnapshotMark> {
    let path = copy.join(SNAPSHOT_MARK);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > 4096 {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let runtime = value.get("runtime")?.as_str()?;
    let executable_sha256 = value.get("executable_sha256")?.as_str()?;
    if runtime.is_empty()
        || runtime.len() > 256
        || wefton_host_state::run_locks::install_for_digest(executable_sha256).is_none()
    {
        return None;
    }
    Some(SnapshotMark {
        runtime: runtime.to_owned(),
        executable_sha256: executable_sha256.to_owned(),
    })
}

/// Write a copy's mark into staging: the install it will run as.
fn write_mark(
    staging: &Path,
    runtime_id: &str,
    executable_relpath: &str,
    planned: &[Planned<'_>],
) -> Result<(), SnapshotStop> {
    let Some(executable) = planned
        .iter()
        .find(|file| file.held.relpath == executable_relpath)
    else {
        return Err(SnapshotStop::Changed(executable_relpath.to_owned()));
    };
    let mark = serde_json::json!({
        "runtime": runtime_id,
        "executable_sha256": executable.held.sha256,
    });
    let bytes = serde_json::to_vec(&mark).map_err(io)?;
    let destination = join(staging, SNAPSHOT_MARK)?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&destination)
        .and_then(|mut out| {
            use std::io::Write;
            out.write_all(&bytes)?;
            out.set_permissions(std::fs::Permissions::from_mode(0o400))
        })
        .map_err(io)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SnapshotStop {
    /// A file changed, appeared or went away since it was verified; names it.
    Changed(String),
    /// The copy could not be written or read back.
    Io(String),
}

struct Planned<'a> {
    held: HeldPackageFile<'a>,
    executable: bool,
}

fn hex(digest: &[u8]) -> String {
    wefton_contracts::runtime_list::hex(digest)
}

/// The content address of a package closure: the runtime, and every file's
/// relative path, execute bit and hash.
fn closure_digest(runtime_id: &str, files: &[Planned<'_>]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"wefton-runtime-snapshot-v1\n");
    digest.update(runtime_id.as_bytes());
    digest.update(b"\n");
    let mut sorted: Vec<&Planned<'_>> = files.iter().collect();
    sorted.sort_by(|left, right| left.held.relpath.cmp(&right.held.relpath));
    for file in sorted {
        digest.update(file.held.relpath.as_bytes());
        digest.update(if file.executable { b"\0x\0" } else { b"\0-\0" });
        digest.update(file.held.sha256.as_bytes());
        digest.update(b"\n");
    }
    hex(&digest.finalize())
}

fn io(detail: impl std::fmt::Display) -> SnapshotStop {
    SnapshotStop::Io(detail.to_string())
}

fn join(root: &Path, relpath: &str) -> Result<PathBuf, SnapshotStop> {
    let mut path = root.to_path_buf();
    for part in relpath.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(SnapshotStop::Changed(relpath.to_owned()));
        }
        path.push(part);
    }
    Ok(path)
}

/// Copy `closure`'s verified package into the data folder, or reuse the
/// copy already there after rehashing it, and return the closure that
/// rechecks the copy. `closure` must watch a whole package; its file list
/// must still be the one verified.
pub(crate) fn take(
    data_root: &Path,
    runtime_id: &str,
    executable_relpath: &str,
    closure: &CheckedClosure,
    exclusion: &dyn wefton_artifacts::native_lease::InstallExclusion,
) -> Result<Snapshot, SnapshotStop> {
    let (root, held) = match closure.package_files() {
        Some(Ok(found)) => found,
        Some(Err(relpath)) => return Err(SnapshotStop::Changed(relpath)),
        None => return Err(io("the verified package is not listed")),
    };
    // A file added or removed since verification leaves the install in a
    // state nobody verified: refuse it rather than copy around it.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let current =
        super::runtime_evidence::installed_files(root, end).map_err(|stop| match stop {
            super::runtime_evidence::ListingStop::NotPlain(relpath) => {
                SnapshotStop::Changed(relpath)
            }
            super::runtime_evidence::ListingStop::Unbounded => {
                SnapshotStop::Changed("installation".into())
            }
        })?;
    let verified: Vec<&str> = held.iter().map(|file| file.relpath.as_str()).collect();
    if let Some(added) = current
        .iter()
        .find(|file| !verified.contains(&file.as_str()))
    {
        return Err(SnapshotStop::Changed(added.clone()));
    }
    if let Some(gone) = verified
        .iter()
        .find(|file| !current.iter().any(|now| now == *file))
    {
        return Err(SnapshotStop::Changed((*gone).to_owned()));
    }
    take_planned(data_root, runtime_id, executable_relpath, held, exclusion)
}

/// Copy a signed-list row's held files into the data folder, or reuse the
/// copy already there after rehashing it, and return the closure that
/// rechecks the copy. `held` is the executable and its named helpers laid
/// out as the signed row names them; each file is hashed while it is
/// copied and any mismatch is refused. There is no install folder to
/// compare against: the layout is fixed by the signed row, and only the
/// row's files are copied.
pub(crate) fn take_signed(
    data_root: &Path,
    runtime_id: &str,
    executable_relpath: &str,
    held: Vec<HeldPackageFile<'_>>,
    exclusion: &dyn wefton_artifacts::native_lease::InstallExclusion,
) -> Result<Snapshot, SnapshotStop> {
    take_planned(data_root, runtime_id, executable_relpath, held, exclusion)
}

fn take_planned(
    data_root: &Path,
    runtime_id: &str,
    executable_relpath: &str,
    held: Vec<HeldPackageFile<'_>>,
    exclusion: &dyn wefton_artifacts::native_lease::InstallExclusion,
) -> Result<Snapshot, SnapshotStop> {
    let mut planned = Vec::new();
    for file in held {
        let mode = file
            .file
            .metadata()
            .map_err(|_| SnapshotStop::Changed(file.relpath.clone()))?
            .permissions()
            .mode();
        planned.push(Planned {
            held: file,
            executable: mode & 0o111 != 0,
        });
    }
    if !planned
        .iter()
        .any(|file| file.held.relpath == executable_relpath)
    {
        return Err(SnapshotStop::Changed(executable_relpath.to_owned()));
    }
    let digest = closure_digest(runtime_id, &planned);
    // Through the pin: a gone or replaced data folder fails instead of
    // being rebuilt for the copy.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_root)
        .map_err(|error| io(&error.message))?;
    let store = snapshots_dir(data_root);
    pin.create_below(&store)
        .map_err(|error| io(&error.message))?;
    let target = store.join(&digest);
    if std::fs::symlink_metadata(&target).is_ok() {
        match open_copy(data_root, runtime_id, executable_relpath, &target, &planned) {
            Ok((closure, held)) => return finish(digest, closure, held),
            // A kept copy that no longer matches is replaced, never used.
            // Its exclusive hold moves into the removal, and a copy in use
            // refuses the take instead. Marked or not: the mark names the
            // install it runs as, and where no mark is, the planned bytes
            // do (a copy at this digest that still runs runs them).
            Err(_) => {
                let (runtime, exe_sha) = match read_snapshot_mark(&target) {
                    Some(mark) => (mark.runtime, mark.executable_sha256),
                    None => {
                        let planned_exe = planned
                            .iter()
                            .find(|file| file.held.relpath == executable_relpath)
                            .ok_or_else(|| SnapshotStop::Changed("snapshot".into()))?;
                        (runtime_id.to_owned(), planned_exe.held.sha256.to_owned())
                    }
                };
                let install = wefton_host_state::run_locks::install_for_digest(&exe_sha)
                    .ok_or_else(|| SnapshotStop::Changed("snapshot".into()))?;
                let hold = Some(
                    exclusion
                        .hold_exclusive(&runtime, &install)
                        .map_err(|_| SnapshotStop::Changed("snapshot".into()))?,
                );
                remove_copy(&target, hold.as_deref()).map_err(io)?;
            }
        }
    }
    let staging = store.join(format!(
        ".staging-{digest}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    ));
    if let Err(stop) = write_copy(&staging, &planned, &pin, runtime_id, executable_relpath) {
        let _ = remove_copy(&staging, None);
        return Err(stop);
    }
    if let Err(error) = std::fs::rename(&staging, &target) {
        let _ = remove_copy(&staging, None);
        // Another admission made the same copy first; it is checked below
        // like any kept copy.
        if std::fs::symlink_metadata(&target).is_err() {
            return Err(io(error));
        }
    }
    let (closure, held) = open_copy(data_root, runtime_id, executable_relpath, &target, &planned)?;
    finish(digest, closure, held)
}

fn finish(
    digest: String,
    closure: CheckedClosure,
    held: wefton_isolation_backends::run_lease_sync::HeldProgram,
) -> Result<Snapshot, SnapshotStop> {
    Ok(Snapshot {
        digest,
        held,
        closure,
    })
}

/// Copy each verified file from its held handle: one read, hashing the
/// bytes written. Files become owner-only and read-only, then every folder.
fn write_copy(
    staging: &Path,
    planned: &[Planned<'_>],
    pin: &wefton_storage::st_must_exist::DataDirPin,
    runtime_id: &str,
    executable_relpath: &str,
) -> Result<(), SnapshotStop> {
    pin.create_below(staging)
        .map_err(|error| io(&error.message))?;
    // A full disk is said as one, with the room the whole copy needs.
    let unwritten = |error: std::io::Error| {
        let needs = planned
            .iter()
            .filter_map(|file| file.held.file.metadata().ok())
            .map(|seen| seen.len())
            .sum();
        let folder = staging.parent().unwrap_or(staging);
        io(
            wefton_foundation::disk_full::no_space(&error, folder, needs)
                .unwrap_or_else(|| error.to_string()),
        )
    };
    let mut folders = vec![staging.to_path_buf()];
    for file in planned {
        let destination = join(staging, &file.held.relpath)?;
        let mut parent = destination.parent();
        while let Some(folder) = parent
            && folder != staging
        {
            if !folders.iter().any(|known| known == folder) {
                folders.push(folder.to_path_buf());
            }
            parent = folder.parent();
        }
        if let Some(folder) = destination.parent() {
            pin.create_below(folder)
                .map_err(|error| io(&error.message))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&destination)
            .map_err(unwritten)?;
        let mut source = file.held.file;
        source
            .seek(SeekFrom::Start(0))
            .map_err(|_| SnapshotStop::Changed(file.held.relpath.clone()))?;
        let mut digest = Sha256::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = source
                .read(&mut buffer)
                .map_err(|_| SnapshotStop::Changed(file.held.relpath.clone()))?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
            out.write_all(&buffer[..read]).map_err(unwritten)?;
        }
        if hex(&digest.finalize()) != file.held.sha256 {
            return Err(SnapshotStop::Changed(file.held.relpath.clone()));
        }
        let mode = if file.executable { 0o500 } else { 0o400 };
        out.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(io)?;
    }
    // The `.in-use` lock file for sessions running from this copy, made
    // while the staging folder is still writable. It is not a verified
    // file: the reuse check below ignores it, and the vendor never sees it.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(staging.join(wefton_process::in_use::IN_USE_FILE))
        .map_err(io)?;
    // The mark travels with the copy through the atomic rename.
    write_mark(staging, runtime_id, executable_relpath, planned)?;
    // Deepest folders first, so each is still writable while filled.
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    for folder in folders {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).map_err(io)?;
    }
    Ok(())
}

/// Open and rehash every file of the copy at `target`: the copy must hold
/// exactly the planned files, read-only, with the verified bytes. A copy an
/// older wefton left group-readable is tightened to owner-only on the way.
/// The handles stay open in the returned closure.
///
/// Without the lock nobody gets the path: the copy's install lock is taken
/// before the first look at its files, and the copy's executable travels
/// back as a held program, readable only by borrow. Busy (an uninstall,
/// fetch, remove or clean-up holds the install exclusive) refuses the take.
fn open_copy(
    data_root: &Path,
    runtime_id: &str,
    executable_relpath: &str,
    target: &Path,
    planned: &[Planned<'_>],
) -> Result<
    (
        CheckedClosure,
        wefton_isolation_backends::run_lease_sync::HeldProgram,
    ),
    SnapshotStop,
> {
    let executable_sha256 = planned
        .iter()
        .find(|file| file.held.relpath == executable_relpath)
        .map(|file| file.held.sha256)
        .ok_or_else(|| SnapshotStop::Changed(executable_relpath.to_owned()))?;
    let install = wefton_host_state::run_locks::install_for_digest(executable_sha256)
        .ok_or_else(|| SnapshotStop::Changed(executable_relpath.to_owned()))?;
    let held = wefton_isolation_backends::run_lease_sync::HeldProgram::hold(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data_root.to_path_buf(),
            runtime: runtime_id.to_owned(),
            install,
        },
        join(target, executable_relpath)?,
    )
    .map_err(|error| {
        io(format!(
            "the install is in use by an uninstall, fetch, remove or cleanup ({error}); run again"
        ))
    })?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let listed =
        super::runtime_evidence::installed_files(target, end).map_err(|stop| match stop {
            super::runtime_evidence::ListingStop::NotPlain(relpath) => {
                SnapshotStop::Changed(relpath)
            }
            super::runtime_evidence::ListingStop::Unbounded => {
                SnapshotStop::Changed("snapshot".into())
            }
        })?;
    let mut expected: Vec<String> = planned
        .iter()
        .map(|file| file.held.relpath.clone())
        .collect();
    expected.sort();
    let mut listed = listed;
    // A copy without a mark that was there before is accepted by every
    // later check: the mark is expected only where one already is.
    let had_mark = listed.iter().any(|file| file == SNAPSHOT_MARK);
    listed.retain(|file| file != SNAPSHOT_MARK);
    if listed != expected {
        return Err(SnapshotStop::Changed("snapshot".into()));
    }
    // The closure watches the copy's listing: the mark travels with the
    // copy, so where one is, it is expected there too.
    if had_mark {
        expected.push(SNAPSHOT_MARK.to_owned());
        expected.sort();
    }
    let mut helpers = Vec::new();
    let mut bound = Vec::new();
    for file in planned {
        let relpath = &file.held.relpath;
        let changed = || SnapshotStop::Changed(relpath.clone());
        let path = join(target, relpath)?;
        let mut folder = path.parent();
        while let Some(parent) = folder {
            // Read-only, and owner-only: a folder an older wefton left
            // group-readable (0555) is tightened to 0500 when the copy is
            // next used. Modes alone never fail the reuse; a folder that
            // cannot be tightened is refused like any other change, and the
            // copy is then replaced with owner-only modes.
            let mode = std::fs::symlink_metadata(parent)
                .map(|metadata| metadata.permissions().mode())
                .map_err(|_| changed())?;
            if mode & 0o222 != 0 {
                return Err(changed());
            }
            if mode & 0o777 != 0o500
                && std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o500)).is_err()
            {
                return Err(changed());
            }
            if parent == target {
                break;
            }
            folder = parent.parent();
        }
        if super::host_pin::path_has_reparse(&path) {
            return Err(changed());
        }
        let handle = std::fs::File::open(&path).map_err(|_| changed())?;
        let metadata = handle.metadata().map_err(|_| changed())?;
        let mode = metadata.permissions().mode();
        if !metadata.is_file()
            || mode & 0o222 != 0
            || (mode & 0o111 != 0) != file.executable
            || !super::host_pin::file_matches_path(&handle, &path)
        {
            return Err(changed());
        }
        let hash = super::startup_probe::hash_file(&handle).map_err(|_| changed())?;
        if hash != file.held.sha256 {
            return Err(changed());
        }
        // The bytes verified; tighten a file an older wefton left
        // group-readable (0555/0444) to owner-only (0500/0400) through the
        // verified handle.
        let want = if file.executable { 0o500 } else { 0o400 };
        if mode & 0o777 != want
            && handle
                .set_permissions(std::fs::Permissions::from_mode(want))
                .is_err()
        {
            return Err(changed());
        }
        let entry = (file.held.name.to_owned(), hash, path, handle);
        if file.held.helper {
            helpers.push(entry);
        } else {
            bound.push(entry);
        }
    }
    Ok((
        CheckedClosure::of_copy(helpers, bound, target.to_path_buf(), expected),
        held,
    ))
}

/// How far the confined removal recurses: real snapshot trees are a few
/// levels deep, so anything deeper is refused rather than risking stack or
/// descriptor exhaustion, and reported like any other removal failure.
const REMOVE_MAX_DEPTH: u32 = 256;

/// Open a directory without following a link, for openat-style traversal.
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

/// The snapshots store opened without following any link.
enum OpenStore {
    /// `runtimes/snapshots`, as its own directory handle.
    Ready(OwnedFd),
    /// `runtimes` or `snapshots` is absent: nothing to prune.
    Missing,
    /// A link, not a directory, or unreadable: prune nothing and report.
    Failed,
}

/// Open the data root, then `runtimes` and `snapshots` component by
/// component, each without following links.
fn open_store(data_root: &Path) -> OpenStore {
    let mut dir = match open(data_root, dir_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return OpenStore::Missing,
        Err(_) => return OpenStore::Failed,
    };
    for component in ["runtimes", "snapshots"] {
        dir = match openat(&dir, component, dir_flags(), Mode::empty()) {
            Ok(next) => next,
            Err(Errno::NOENT) => return OpenStore::Missing,
            // A link (LOOP), not a directory (NOTDIR), or unreadable.
            Err(_) => return OpenStore::Failed,
        };
    }
    OpenStore::Ready(dir)
}

/// Empty an opened directory: every child removed relative to its handle, a
/// link removed as a link, never followed. The directory itself stays.
/// The hold of a marked copy moves through here into the removal, so it
/// cannot drop before the last file is gone.
fn empty_dir(
    dirfd: BorrowedFd<'_>,
    depth: u32,
    hold: Option<&dyn wefton_artifacts::native_lease::ExclusiveHold>,
) -> Result<(), Errno> {
    if depth > REMOVE_MAX_DEPTH {
        return Err(Errno::LOOP);
    }
    // Snapshot folders are read-only (0500); writable while emptied.
    fchmod(dirfd, Mode::from_raw_mode(0o700))?;
    let mut dir = Dir::read_from(dirfd)?;
    loop {
        match dir.read() {
            None => return Ok(()),
            Some(Ok(entry)) => {
                let name = entry.file_name();
                if name.to_bytes() == b"." || name.to_bytes() == b".." {
                    continue;
                }
                remove_at(dirfd, name, depth + 1, hold)?;
            }
            Some(Err(error)) => return Err(error),
        }
    }
}

/// Remove one entry of an opened directory, relative to its handle, never
/// resolving a path: a directory is emptied through its own handle first,
/// anything else is unlinked itself.
fn remove_at(
    dirfd: BorrowedFd<'_>,
    name: &CStr,
    depth: u32,
    hold: Option<&dyn wefton_artifacts::native_lease::ExclusiveHold>,
) -> Result<(), Errno> {
    if depth > REMOVE_MAX_DEPTH {
        return Err(Errno::LOOP);
    }
    let _held = hold;
    match openat(dirfd, name, dir_flags(), Mode::empty()) {
        Ok(child) => {
            empty_dir(child.as_fd(), depth + 1, hold)?;
            match unlinkat(dirfd, name, AtFlags::REMOVEDIR) {
                Err(error) if error != Errno::NOENT => Err(error),
                _ => Ok(()),
            }
        }
        // Not a directory, or a link (never followed): unlink it itself.
        Err(Errno::LOOP | Errno::NOTDIR) => match unlinkat(dirfd, name, AtFlags::empty()) {
            Err(error) if error != Errno::NOENT => Err(error),
            _ => Ok(()),
        },
        // Gone already: the goal state.
        Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Remove one listed victim of the snapshots store. A folder a session
/// still runs from stays for the next pass: the pruning tries the
/// exclusive `.in-use` lock without waiting, and a held shared lock keeps
/// the folder. Returns true when the victim is gone. The lock is taken
/// before the mode changes: a contended folder keeps its read-only mode,
/// so the next launch still reuses it instead of replacing it unlocked.
/// Read-only folders are made writable only while the exclusive lock is
/// held; the folder is wefton's own.
fn remove_victim(
    store_fd: BorrowedFd<'_>,
    victim: &CStr,
    hold: Option<&dyn wefton_artifacts::native_lease::ExclusiveHold>,
) -> Result<bool, Errno> {
    let dir = match openat(store_fd, victim, dir_flags(), Mode::empty()) {
        Ok(dir) => dir,
        // Not a directory, or a link (never followed): unlink it itself.
        Err(Errno::LOOP | Errno::NOTDIR) => {
            return match unlinkat(store_fd, victim, AtFlags::empty()) {
                Err(error) if error != Errno::NOENT => Err(error),
                _ => Ok(true),
            };
        }
        // Gone already: the goal state.
        Err(Errno::NOENT) => return Ok(true),
        Err(error) => return Err(error),
    };
    use rustix::fs::{FlockOperation, flock};
    let lock_name = CString::new(wefton_process::in_use::IN_USE_FILE).map_err(|_| Errno::INVAL)?;
    let lock = match openat(
        dir.as_fd(),
        lock_name.as_c_str(),
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    ) {
        Ok(lock) => lock,
        // A copy without a local lock is covered by the caller's OFD hold.
        Err(Errno::NOENT) => return remove_at(store_fd, victim, 0, hold).map(|_| true),
        Err(error) => return Err(error),
    };
    match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
        Err(_) => return Err(Errno::IO),
    }
    fchmod(dir.as_fd(), Mode::from_raw_mode(0o700))?;
    empty_dir(dir.as_fd(), 1, hold)?;
    match unlinkat(store_fd, victim, AtFlags::REMOVEDIR) {
        Err(error) if error != Errno::NOENT => Err(error),
        _ => Ok(true),
    }
}

/// Remove one copy, its read-only folders made writable first. A link is
/// removed itself, never followed. The hold of a marked copy moves into
/// the removal, so it cannot drop before the last file is gone.
fn remove_copy(
    path: &Path,
    hold: Option<&dyn wefton_artifacts::native_lease::ExclusiveHold>,
) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        let dir = open(path, dir_flags(), Mode::empty())?;
        empty_dir(dir.as_fd(), 0, hold)?;
        std::fs::remove_dir(path)
    } else {
        let _held = hold;
        std::fs::remove_file(path)
    }
}

/// A pruning pass that did not finish: a removal failed, the store could
/// not be read, or the store was not a real directory. The caller prints
/// [`PruneReport::line`] once, writes one audit record, and lets the launch
/// continue; the next pass retries.
pub(crate) struct PruneReport;

impl PruneReport {
    /// The one line for the pass: English then Traditional Chinese, naming
    /// the snapshot folder, with no internal id.
    pub(crate) fn line(&self) -> String {
        concat!(
            "Snapshot cleanup for the runtimes/snapshots folder did not finish ",
            "and will be retried next time / ",
            "runtimes/snapshots 資料夾的快照清理未完成，下次會重試",
        )
        .to_string()
    }
}

/// Remove every copy no admission record names, except the copy in use and
/// the previous one: a snapshot is removed only when it is unreferenced AND
/// neither current nor previous. Signed-list rows write no admission record,
/// so `extra_keep` also holds the digests a ready runtime still runs from.
/// Leftover staging folders go too. Best effort: whatever cannot be removed
/// now is retried by a later pass and reported once per pass; a store that
/// is a link or not a directory is left alone and reported.
pub(crate) fn prune(
    data_root: &Path,
    records: &[LocalAdmission],
    runtime_id: &str,
    current: &str,
    extra_keep: &[String],
    exclusion: &dyn wefton_artifacts::native_lease::InstallExclusion,
) -> Option<PruneReport> {
    let store = match open_store(data_root) {
        OpenStore::Ready(fd) => fd,
        OpenStore::Missing => return None,
        OpenStore::Failed => return Some(PruneReport),
    };
    let mut keep = std::collections::BTreeSet::new();
    for record in records
        .iter()
        .filter_map(|record| record.snapshot.as_deref())
    {
        keep.insert(record);
    }
    keep.insert(current);
    // Signed-list rows write no admission record, so the caller also
    // holds the digests a ready runtime still runs from.
    for digest in extra_keep {
        keep.insert(digest.as_str());
    }
    // The previous copy of this runtime: its newest admission but the
    // current one.
    let mut previous: Option<&str> = None;
    let mut previous_at = "";
    for record in records
        .iter()
        .filter(|record| record.runtime_id == runtime_id)
    {
        let Some(digest) = record.snapshot.as_deref() else {
            continue;
        };
        if digest != current && record.admitted_at.as_str() >= previous_at {
            previous_at = record.admitted_at.as_str();
            previous = Some(digest);
        }
    }
    if let Some(digest) = previous {
        keep.insert(digest);
    }
    let mut listed = match Dir::read_from(&store) {
        Ok(dir) => dir,
        Err(_) => return Some(PruneReport),
    };
    let mut failed = false;
    let mut victims: Vec<CString> = Vec::new();
    // When the records name no previous copy, the newest copy on disk
    // stands in, so an upgrade still keeps two copies.
    let mut fallback: Option<(CString, Stat)> = None;
    let want_fallback = previous.is_none();
    loop {
        let entry = match listed.read() {
            None => break,
            Some(Ok(entry)) => entry,
            Some(Err(_)) => {
                failed = true;
                break;
            }
        };
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        if name.to_str().is_ok_and(|known| keep.contains(known)) {
            continue;
        }
        if want_fallback && !name.to_bytes().starts_with(b".") {
            match statat(&store, name, AtFlags::SYMLINK_NOFOLLOW) {
                // Only a finished copy stands in: its folder is read-only.
                // A folder an earlier pass half-removed was made writable
                // and got a fresh mtime; it must not outrank the real one.
                Ok(stat)
                    if FileType::from_raw_mode(stat.st_mode) == FileType::Directory
                        && (stat.st_mode & 0o222) == 0 =>
                {
                    let newer = fallback.as_ref().is_none_or(|(old_name, old)| {
                        (stat.st_mtime, stat.st_mtime_nsec, name)
                            > (old.st_mtime, old.st_mtime_nsec, old_name.as_c_str())
                    });
                    if newer {
                        fallback = Some((name.to_owned(), stat));
                    }
                }
                Ok(_) => {}
                Err(Errno::NOENT) => {}
                Err(_) => {
                    failed = true;
                }
            }
        }
        victims.push(name.to_owned());
    }
    if let Some((name, _)) = fallback {
        victims.retain(|victim| victim != &name);
    }
    let store_fd = store.as_fd();
    for victim in &victims {
        // Every copy's exclusive hold moves into the removal, so it cannot
        // drop before the last file is gone. A copy in use, or one whose
        // lock is unavailable, is silently left for a later pass. The mark
        // names the install a copy runs as; an unmarked copy may still run
        // (every check accepts it) but names no install, so the whole file
        // goes exclusive instead. Only staging names go without a lock:
        // they never execute (no take opens them, no launch runs them).
        let victim_name = victim.as_c_str().to_string_lossy();
        let staging = victim_name.starts_with(".staging-");
        let mark = if staging {
            None
        } else {
            read_snapshot_mark(&snapshots_dir(data_root).join(victim_name.as_ref()))
        };
        let hold: Option<Box<dyn wefton_artifacts::native_lease::ExclusiveHold>> = match mark {
            Some(mark) => {
                let install =
                    wefton_host_state::run_locks::install_for_digest(&mark.executable_sha256);
                match install {
                    Some(install) => match exclusion.hold_exclusive(&mark.runtime, &install) {
                        Ok(held) => Some(held),
                        Err(_) => continue,
                    },
                    None => continue,
                }
            }
            None if staging => None,
            // Unmarked and not staging: the whole-file hold covers every
            // install it could run as. A RunLock is not an ExclusiveHold,
            // so it is kept beside the removal, alive through it.
            None => {
                match wefton_host_state::run_locks::take_exclusive_whole(
                    data_root,
                    std::time::Duration::ZERO,
                ) {
                    Ok(whole) => {
                        let _whole = whole;
                        if remove_victim(store_fd, victim.as_c_str(), None).is_err() {
                            failed = true;
                        }
                        continue;
                    }
                    Err(_) => continue,
                }
            }
        };
        let removed = if staging {
            remove_at(store_fd, victim.as_c_str(), 0, None)
        } else {
            remove_victim(store_fd, victim.as_c_str(), hold.as_deref()).map(|_| ())
        };
        if removed.is_err() {
            failed = true;
        }
    }
    if failed { Some(PruneReport) } else { None }
}

#[cfg(test)]
#[path = "runtime_snapshot_tests.rs"]
mod tests;

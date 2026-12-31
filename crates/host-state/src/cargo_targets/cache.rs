//! How large the build caches may grow, what is removed first, and the
//! record that `status` and `doctor` read.

use super::*;
use rustix::fs::{AtFlags, RenameFlags, renameat_with, unlinkat};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use wefton_state_ports::filesystem::CargoCacheSettings;

const RECORDS: &str = "cargo-cache";
const TRASH: &str = "cargo-targets-evicted";
const GIB: u64 = 1024 * 1024 * 1024;
const DAY: u64 = 24 * 60 * 60;
const KEPT_EVICTIONS: usize = 10;
/// Where the all-slots walk remembers the last slot it finished, so the
/// next pass continues after it. A small position; losing it costs order.
const SCAN_POS: &str = "scan.pos";
const RECORD_BYTES: u64 = 512 * 1024;

/// The limits in force, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLimits {
    pub project: u64,
    pub total: u64,
    pub reserve: u64,
    /// The free disk, not the setting or the default, set the total.
    pub disk_bound: bool,
}

/// The limits for a volume of `disk_total` bytes with `disk_free` free
/// while the caches hold `cached`.
///
/// Reserve: a tenth of the volume, from 5 to 50 GiB (never over half of
/// a small volume). Room: free space plus the caches, minus the reserve.
/// All projects: the setting, else half the room, from 8 to 200 GiB.
/// One project: the setting, else half of all, from 4 to 50 GiB. No
/// limit passes the room, so the reserve stays free.
pub fn cache_limits(
    settings: CargoCacheSettings,
    disk_total: u64,
    disk_free: u64,
    cached: u64,
) -> CacheLimits {
    let reserve = (disk_total / 10)
        .clamp(5 * GIB, 50 * GIB)
        .min(disk_total / 2);
    let room = disk_free.saturating_add(cached).saturating_sub(reserve);
    let wanted = settings
        .total_bytes
        .unwrap_or_else(|| (room / 10).clamp(10 * GIB, 200 * GIB));
    let total = wanted.min(room);
    let project = settings
        .project_bytes
        .unwrap_or_else(|| (total / 2).clamp(4 * GIB, 50 * GIB))
        .min(total);
    CacheLimits {
        project,
        total,
        reserve,
        disk_bound: room < wanted,
    }
}

pub const DEFAULT_PROJECT_ENTRIES: u64 = 100_000;
const MOUNTS_LIMIT: u64 = 4 * 1024 * 1024;

fn not_found<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn private_dir(dir: &File) -> io::Result<()> {
    let meta = dir.metadata()?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o7777 != 0o700
    {
        return Err(refused());
    }
    Ok(())
}

fn private_child(parent: &File, name: &str) -> io::Result<File> {
    let dir = pin(parent, name)?;
    private_dir(&dir)?;
    Ok(dir)
}

fn identity(file: &File) -> io::Result<(u64, u64)> {
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

/// A missing lease is possible in a half-made slot or at the very end
/// of deleting trash. All callers also hold the root flock.
fn claim(slot: &File) -> io::Result<Option<Option<File>>> {
    let Some(lease) = not_found(open_lease(slot, false))? else {
        return Ok(Some(None));
    };
    match flock(&lease, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(Some(lease))),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A count can hit a limit before reaching a mount, including a mount
/// deeper than the walk can go. Look for mounts before repairing or
/// moving a slot, and again after moving it. The walk itself still
/// requires NO_XDEV on every open.
struct Mounts(BTreeSet<Vec<u8>>);

impl Mounts {
    fn read(until: Instant) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open("/proc/self/mountinfo")?
            .take(MOUNTS_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MOUNTS_LIMIT || Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let paths = bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| line.split(|byte| *byte == b' ').nth(4))
            .map(<[u8]>::to_vec)
            .collect();
        Ok(Self(paths))
    }

    fn below(&self, dir: &File) -> io::Result<bool> {
        let path = fs::read_link(proc_fd(dir))?;
        let mut escaped = Vec::new();
        for &byte in path.as_os_str().as_bytes() {
            match byte {
                b' ' => escaped.extend(b"\\040"),
                b'\t' => escaped.extend(b"\\011"),
                b'\n' => escaped.extend(b"\\012"),
                b'\\' => escaped.extend(b"\\134"),
                _ => escaped.push(byte),
            }
        }
        if self.0.contains(&escaped) {
            return Ok(true);
        }
        escaped.push(b'/');
        Ok(self
            .0
            .range(escaped.clone()..)
            .next()
            .is_some_and(|path| path.starts_with(&escaped)))
    }
}

#[derive(Clone, Copy)]
struct LimitInput {
    settings: CargoCacheSettings,
    disk: (u64, u64),
    cached: u64,
}

impl LimitInput {
    fn on_disk(
        data: &File,
        settings: CargoCacheSettings,
        until: Instant,
        exclude: Option<(&str, &str)>,
    ) -> io::Result<Self> {
        let disk = rustix::fs::fstatvfs(data)?;
        let mut cached = 0u64;
        visit_records(data, until, |project, row| {
            let skip = exclude.filter(|&(key, _)| project == key).map(|(_, id)| id);
            cached = cached.saturating_add(recorded_bytes(&row, skip));
        });
        Ok(Self {
            settings,
            disk: (
                disk.f_frsize.saturating_mul(disk.f_blocks),
                disk.f_frsize.saturating_mul(disk.f_bavail),
            ),
            cached,
        })
    }

    fn caps(self, slot_bytes: u64) -> CacheLimits {
        cache_limits(
            self.settings,
            self.disk.0,
            self.disk.1,
            self.cached.max(slot_bytes),
        )
    }
}

pub fn effective_cache_limits(
    data: &Path,
    settings: CargoCacheSettings,
    cached: u64,
    until: Instant,
) -> io::Result<CacheLimits> {
    let data = open_dir(data)?;
    check_data_dir(&data)?;
    Ok(LimitInput::on_disk(&data, settings, until, None)?.caps(cached))
}

#[derive(Default)]
struct Evicted {
    bytes: u64,
    reason: &'static str,
}

struct Slot {
    project: String,
    id: String,
    inode: (u64, u64),
    used: SystemTime,
    bytes: u64,
    end: KeptEnd,
}

struct Run {
    data: File,
    root: File,
    trash: File,
    mounts: Mounts,
    limits: LimitInput,
    listing: Walk,
    removed: Vec<String>,
    evicted: BTreeMap<String, Evicted>,
    mounted: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Copy)]
enum Cap {
    Project,
    Closing,
    MeasureOnly,
    Aggregate {
        other: u64,
        reason: &'static str,
        inode: (u64, u64),
    },
}

impl Run {
    fn open(
        data: &Path,
        until: Instant,
        settings: CargoCacheSettings,
        closing: Option<(&str, &str)>,
    ) -> io::Result<Self> {
        let data = open_dir(data)?;
        // ENOSYS and a kernel refusing the required resolve flags both
        // leave all slots and trash alone.
        let root = readable(&private_child(&data, ROOT)?, false)?;
        check_data_dir(&data)?;
        lock_exclusive_until(&root, until, &|| false)?;
        let mounts = Mounts::read(until)?;
        let limits = LimitInput::on_disk(&data, settings, until, closing)?;
        match mkdirat(&data, TRASH, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let trash = private_child(&data, TRASH)?;
        Ok(Self {
            data,
            root,
            trash,
            mounts,
            limits,
            listing: Walk {
                left: MAX_ENTRIES as u64,
                until,
            },
            removed: Vec::new(),
            evicted: BTreeMap::new(),
            mounted: BTreeMap::new(),
        })
    }

    fn note_mount(&mut self, project: &str, id: &str) {
        self.mounted
            .entry(project.to_owned())
            .or_default()
            .insert(id.to_owned());
    }

    /// Both the maintenance pass and turn close use this operation.
    /// Keep the same open slot and exclusive lease until it is either
    /// left in place or verified in trash and the deletion step ends.
    fn clean(
        &mut self,
        project: &str,
        parent: &File,
        id: &str,
        cap: Cap,
        walk: Walk,
        before_move: impl FnOnce(),
    ) -> io::Result<Option<Slot>> {
        let slot = match not_found(private_child(parent, id)) {
            Ok(Some(slot)) => slot,
            Ok(None) => return Ok(None),
            Err(error) if across_mount(&error) => {
                self.note_mount(project, id);
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if self.mounts.below(&slot)? {
            self.note_mount(project, id);
            return Ok(None);
        }
        let inode = identity(&slot)?;
        if matches!(cap, Cap::Aggregate { inode: expected, .. } if expected != inode) {
            return Ok(None);
        }
        let lease = claim(&slot)?;
        let target = match not_found(pin(&slot, "target")) {
            Ok(target) => target,
            Err(error) if across_mount(&error) => {
                self.note_mount(project, id);
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if let Some(target) = &target {
            check_target(target)?;
        }
        let gone = match not_found(worktree_record(&slot))? {
            Some(record) if sha256_hex(record.as_bytes()) == id => {
                missing(&record)? || target.is_none()
            }
            Some(record) if record.len() < MAX_PATH as usize && target.is_none() => true,
            Some(_) => return Err(refused()),
            None if only_ours(&slot)? => true,
            None => return Ok(None),
        };
        let used = slot.metadata()?.modified()?;
        let mut cursor = KeptWalk::default();
        let size = if let Some(target) = target.filter(|_| !gone) {
            let mut measure_walk = Walk {
                left: walk.left,
                until: walk.until - Duration::from_millis(200),
            };
            if measure_walk.available() {
                cursor.begin(Ok(target), lease.is_some());
                cursor.advance(&mut measure_walk, lease.is_some())
            } else {
                KeptUsage {
                    end: KeptEnd::OutOfTime,
                    ..KeptUsage::default()
                }
            }
        } else {
            KeptUsage::default()
        };
        if cursor.obstruction() == KeptEnd::NotEnterable(KeptAccess::Mount) {
            self.note_mount(project, id);
            return Ok(None);
        }
        let caps = if matches!(cap, Cap::Closing) {
            let input = self.limits;
            cache_limits(
                input.settings,
                input.disk.0,
                input.disk.1,
                input.cached.saturating_add(size.bytes),
            )
        } else {
            self.limits.caps(size.bytes)
        };
        let entries_cap = self
            .limits
            .settings
            .project_entries
            .unwrap_or(DEFAULT_PROJECT_ENTRIES);
        let reason = match cap {
            _ if gone => Some("worktree_gone"),
            _ if cursor.obstruction() == KeptEnd::TooDeep => Some("too_deep"),
            Cap::Project | Cap::Closing
                if size.bytes > caps.project || size.entries > entries_cap =>
            {
                Some("project_limit")
            }
            Cap::Aggregate { other, reason, .. }
                if size.end == KeptEnd::Complete
                    && other.saturating_add(size.bytes)
                        > if reason == "project_limit" {
                            caps.project
                        } else {
                            caps.total
                        } =>
            {
                Some(reason)
            }
            _ => None,
        };
        if let (Some(reason), Some(_lease)) = (reason, lease)
            && Instant::now() < walk.until
        {
            before_move();
            let token = TrashName { project, id, inode };
            if self.move_to_trash(parent, &slot, &token, walk.until)? {
                self.removed.push(format!("{ROOT}/{project}/{id}/target"));
                if !gone {
                    let event = self.evicted.entry(project.to_owned()).or_default();
                    event.bytes = event.bytes.saturating_add(size.bytes);
                    event.reason = reason;
                }
                return Ok(None);
            }
        }
        Ok(Some(Slot {
            project: project.to_string(),
            id: id.to_string(),
            inode,
            used,
            bytes: size.bytes,
            end: size.end,
        }))
    }

    fn move_to_trash(
        &mut self,
        parent: &File,
        slot: &File,
        token: &TrashName<'_>,
        until: Instant,
    ) -> io::Result<bool> {
        let name = token.name();
        match mkdirat(&self.trash, name.as_str(), Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let job = private_child(&self.trash, &name)?;
        match renameat_with(parent, token.id, &job, "slot", RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(rustix::io::Errno::NOENT | rustix::io::Errno::BUSY) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        let moved = pin(&job, "slot");
        let verified = moved
            .as_ref()
            .is_ok_and(|moved| identity(moved).ok() == Some(token.inode));
        // If the deadline or mount inventory fails after rename, undo
        // the move. Next maintenance can recover by the inode in the
        // trash name even if the process dies before this check.
        let mounted = Mounts::read(until).and_then(|mounts| mounts.below(slot));
        if !verified || !matches!(mounted, Ok(false)) {
            renameat_with(&job, "slot", parent, token.id, RenameFlags::NOREPLACE)?;
            unlinkat(&self.trash, name.as_str(), AtFlags::REMOVEDIR)?;
            if matches!(mounted, Ok(true)) {
                self.note_mount(token.project, token.id);
            }
            return Ok(false);
        }
        // Deletion may use the original handle, including the lease
        // that was already claimed by clean().
        let mut walk = Walk {
            left: MAX_ENTRIES as u64,
            until,
        };
        finish_job(&job, slot, &mut walk);
        let _ = unlinkat(&self.trash, name.as_str(), AtFlags::REMOVEDIR);
        Ok(true)
    }

    fn empty_trash(&mut self) -> io::Result<()> {
        let mut walk = Walk {
            left: MAX_ENTRIES as u64,
            until: self.listing.until.min(Instant::now() + SLOT_WALK_BUDGET),
        };
        for entry in fs::read_dir(proc_fd(&self.trash))? {
            if !walk.entry() {
                break;
            }
            let name = entry?.file_name();
            let Some(token) = name.to_str().and_then(TrashName::parse) else {
                continue;
            };
            let Ok(job) = private_child(&self.trash, &token.name()) else {
                continue;
            };
            let renamed = self.recover_job(&job, &token, &mut walk).unwrap_or(false);
            let _ = unlinkat(&self.trash, name.as_os_str(), AtFlags::REMOVEDIR);
            if renamed {
                // The new job may appear in this directory stream. Let a
                // fresh pass verify its identity and mounts before deletion.
                break;
            }
        }
        Ok(())
    }

    fn recover_job(
        &mut self,
        job: &File,
        token: &TrashName<'_>,
        walk: &mut Walk,
    ) -> io::Result<bool> {
        let slot = pin(job, "slot")?;
        let mounted = self.mounts.below(&slot)?;
        if mounted {
            self.note_mount(token.project, token.id);
        }
        let inode = identity(&slot)?;
        if mounted || inode != token.inode {
            let parent = private_child(&self.root, token.project)?;
            match renameat_with(job, "slot", &parent, token.id, RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(false),
                Err(rustix::io::Errno::EXIST) if !mounted && inode != token.inode => {}
                Err(error) => return Err(error.into()),
            }
            private_dir(&slot)?;
            if only_ours(&slot)?
                && let Some(_lease) = claim(&slot)?
            {
                let name = TrashName { inode, ..*token }.name();
                match mkdirat(&self.trash, name.as_str(), Mode::RWXU) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
                let own_job = private_child(&self.trash, &name)?;
                renameat_with(job, "slot", &own_job, "slot", RenameFlags::NOREPLACE)?;
                return Ok(true);
            }
            return Ok(false);
        }
        private_dir(&slot)?;
        if only_ours(&slot)?
            && let Some(_lease) = claim(&slot)?
        {
            finish_job(job, &slot, walk);
        }
        Ok(false)
    }

    fn slot_walk(&self, until: Instant) -> Walk {
        Walk {
            left: self
                .limits
                .settings
                .project_entries
                .unwrap_or(DEFAULT_PROJECT_ENTRIES)
                .saturating_add(1),
            until,
        }
    }
}

fn only_ours(slot: &File) -> io::Result<bool> {
    for entry in fs::read_dir(proc_fd(&readable(slot, false)?))?.take(4) {
        let name = entry?.file_name();
        if name != "worktree" && name != "lease" && name != "target" {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The trash name keeps the source place and the identity of the slot
/// that was eligible to move. If the old place is occupied during recovery,
/// a mismatched entry gets a separate job named for its own inode.
#[derive(Clone, Copy)]
struct TrashName<'a> {
    project: &'a str,
    id: &'a str,
    inode: (u64, u64),
}

impl<'a> TrashName<'a> {
    fn name(&self) -> String {
        format!(
            "{}-{}-{}-{}",
            self.project, self.id, self.inode.0, self.inode.1
        )
    }

    fn parse(name: &'a str) -> Option<Self> {
        let (project, tail) = name.split_once('-')?;
        let (id, tail) = tail.split_once('-')?;
        let (dev, ino) = tail.split_once('-')?;
        (key(project) && key(id)).then_some(Self {
            project,
            id,
            inode: (dev.parse().ok()?, ino.parse().ok()?),
        })
    }
}

fn finish_job(job: &File, slot: &File, walk: &mut Walk) {
    if !delete_tree(slot, job, walk, 0, true) {
        return;
    }
    let Ok(children) = readable(job, false).and_then(|dir| fs::read_dir(proc_fd(&dir))) else {
        return;
    };
    let mut finished = true;
    for entry in children {
        if !walk.entry() {
            return;
        }
        let Ok(entry) = entry else { return };
        let name = entry.file_name();
        if name == "slot" {
            continue;
        }
        let Ok(piece) = pin(job, &name) else { return };
        if !identity(&piece)
            .is_ok_and(|(dev, ino)| name == OsStr::new(&format!("deep-{dev}-{ino}")))
        {
            return;
        }
        finished &= delete_tree(&piece, job, walk, 0, false)
            && unlinkat(job, name.as_os_str(), AtFlags::REMOVEDIR).is_ok();
    }
    if finished {
        let _ = unlinkat(slot, "lease", AtFlags::empty());
        let _ = unlinkat(job, "slot", AtFlags::REMOVEDIR);
    }
}

/// Streams entries, keeping the slot lease even while moving a deep
/// branch up to the trash job's root for the next bounded pass.
fn delete_tree(dir: &File, job: &File, walk: &mut Walk, depth: u8, keep_lease: bool) -> bool {
    if !walk.available() {
        return false;
    }
    let Ok(children) = readable(dir, true).and_then(|dir| fs::read_dir(proc_fd(&dir))) else {
        return false;
    };
    let mut done = true;
    for entry in children {
        if !walk.entry() {
            return false;
        }
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        if keep_lease && name == "lease" {
            continue;
        }
        let Ok(child) = pin(dir, &name) else {
            done = false;
            continue;
        };
        let Ok(meta) = child.metadata() else {
            done = false;
            continue;
        };
        if meta.uid() != rustix::process::geteuid().as_raw() {
            done = false;
            continue;
        }
        if !meta.is_dir() {
            done &= unlinkat(dir, name.as_os_str(), AtFlags::empty()).is_ok();
        } else if depth + 1 == WALK_DEPTH {
            promote(dir, &name, job, (meta.dev(), meta.ino()));
            done = false;
        } else {
            done &= delete_tree(&child, job, walk, depth + 1, false)
                && unlinkat(dir, name.as_os_str(), AtFlags::REMOVEDIR).is_ok();
        }
    }
    done
}

fn promote(dir: &File, name: &OsStr, job: &File, (dev, ino): (u64, u64)) {
    let lift = format!("deep-{dev}-{ino}");
    if renameat_with(dir, name, job, lift.as_str(), RenameFlags::NOREPLACE).is_err() {
        return;
    }
    if pin(job, &lift).and_then(|file| identity(&file)).ok() != Some((dev, ino)) {
        let _ = renameat_with(job, lift.as_str(), dir, name, RenameFlags::NOREPLACE);
    }
}

/// Host close has already reaped the tree and released its shared
/// lease. Only this worktree's recorded slot is considered.
pub fn clean_after_turn(
    data: &Path,
    project: &str,
    work: &Path,
    settings: CargoCacheSettings,
) -> io::Result<()> {
    let until = Instant::now() + SLOT_WALK_BUDGET;
    let Some(target) = kept_target_for(data, project, work) else {
        return Ok(());
    };
    let id = target
        .parent()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .ok_or_else(refused)?;
    let selected = sha256_hex(project.as_bytes());
    let mut run = Run::open(data, until, settings, Some((&selected, id)))?;
    let Some(parent) = not_found(private_child(&run.root, &selected))? else {
        return Ok(());
    };
    let slot = run.clean(
        &selected,
        &parent,
        id,
        Cap::Closing,
        run.slot_walk(until),
        || {},
    )?;
    let measured = slot.filter(|slot| slot.end == KeptEnd::Complete);
    if measured.is_some() || !run.removed.is_empty() || !run.mounted.is_empty() {
        record(&run.data, &selected, &mut run.evicted, |fields| {
            fields.insert("project".into(), json!(project));
            if let Some(slot) = measured {
                update_slot_bytes(fields, id, Some(slot.bytes));
            } else if !run.removed.is_empty() {
                update_slot_bytes(fields, id, None);
            }
            if let Some(mounted) = run.mounted.get(&selected) {
                fields.insert("mountedSlots".into(), json!(mounted));
            }
        })?;
    }
    Ok(())
}

fn names(dir: &File, walk: &mut Walk) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(proc_fd(&readable(dir, false)?))? {
        if !walk.entry() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let name = entry?.file_name().into_string().map_err(|_| refused())?;
        if !key(&name) {
            return Err(refused());
        }
        names.push(name);
    }
    names.sort_unstable();
    Ok(names)
}

fn sum(slots: &[Slot], project: Option<&str>) -> u64 {
    slots
        .iter()
        .filter(|slot| project.is_none_or(|id| id == slot.project))
        .map(|slot| slot.bytes)
        .fold(0, u64::saturating_add)
}

pub(crate) fn prune(
    data: &Path,
    project: &str,
    settings: CargoCacheSettings,
) -> io::Result<(Vec<String>, u64)> {
    let until = Instant::now() + PRUNE_BUDGET;
    let mut run = match Run::open(data, until, settings, None) {
        Ok(run) => run,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ENOSYS) =>
        {
            return Ok((Vec::new(), 0));
        }
        Err(error) => return Err(error),
    };
    run.empty_trash()?;
    let selected = sha256_hex(project.as_bytes());
    let resume = owned_dir(&run.data, RECORDS, false)
        .ok()
        .and_then(|dir| read_small(&dir, SCAN_POS, 300).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|pos| {
            pos.split_once(':')
                .is_some_and(|(project, id)| key(project) && key(id))
        });
    let mut position = None;
    let mut slots = Vec::new();
    let mut visited = 0;
    let mut complete = true;
    'projects: for project in names(&run.root, &mut run.listing)? {
        if resume
            .as_ref()
            .is_some_and(|resume| project.as_str() < &resume[..64])
        {
            continue;
        }
        if visited >= MAX_SLOTS || !run.listing.available() {
            complete = false;
            break;
        }
        let parent = match private_child(&run.root, &project) {
            Ok(parent) => parent,
            Err(error) if across_mount(&error) => continue,
            Err(error) => return Err(error),
        };
        let ids = match names(&parent, &mut run.listing) {
            Ok(ids) => ids,
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                complete = false;
                break;
            }
            Err(error) => return Err(error),
        };
        for id in ids {
            let pos = format!("{project}:{id}");
            if resume.as_ref().is_some_and(|resume| pos <= *resume) {
                continue;
            }
            if visited >= MAX_SLOTS || !run.listing.available() {
                complete = false;
                break 'projects;
            }
            let cap = if project == selected {
                Cap::Project
            } else {
                Cap::MeasureOnly
            };
            let walk = run.slot_walk(until.min(Instant::now() + SLOT_WALK_BUDGET));
            if let Some(slot) = run.clean(&project, &parent, &id, cap, walk, || {})? {
                slots.push(slot);
            }
            visited += 1;
            position = Some(pos);
        }
    }
    // Preserve eviction in last-use order for a cap exceeded by several
    // slots together. Recheck and remeasure the candidate under its lease.
    slots.sort_by(|a, b| (a.used, &a.project, &a.id).cmp(&(b.used, &b.project, &b.id)));
    let current = slots.iter().rposition(|slot| slot.project == selected);
    let limits = run.limits.caps(sum(&slots, None));
    let total_reason = if limits.disk_bound {
        "disk_reserve"
    } else {
        "total_limit"
    };
    for (project, limit, reason) in [
        (Some(selected.as_str()), limits.project, "project_limit"),
        (None, limits.total, total_reason),
    ] {
        let mut bytes = sum(&slots, project);
        for (index, slot) in slots.iter_mut().enumerate() {
            if bytes <= limit || !run.listing.available() {
                break;
            }
            if Some(index) == current
                || slot.end != KeptEnd::Complete
                || slot.bytes == 0
                || project.is_some_and(|id| id != slot.project)
            {
                continue;
            }
            let other = bytes.saturating_sub(slot.bytes);
            let parent = private_child(&run.root, &slot.project)?;
            let walk = run.slot_walk(until.min(Instant::now() + SLOT_WALK_BUDGET));
            let cap = Cap::Aggregate {
                other,
                reason,
                inode: slot.inode,
            };
            let removed_before = run.removed.len();
            run.clean(&slot.project, &parent, &slot.id, cap, walk, || {})?;
            if run.removed.len() != removed_before {
                bytes = other;
                slot.bytes = 0;
            }
        }
    }

    let total = sum(&slots, None);
    record(&run.data, &selected, &mut run.evicted, |fields| {
        fields.insert("project".into(), json!(project));
        fields.insert("measuredAt".into(), json!(now()));
        record_slot_bytes(
            fields,
            &selected,
            &slots,
            &run.removed,
            complete && resume.is_none(),
        );
        fields.insert("limitBytes".into(), json!(limits.project));
        fields.insert("totalBytes".into(), json!(total));
        fields.insert("totalLimitBytes".into(), json!(limits.total));
        fields.insert("reserveBytes".into(), json!(limits.reserve));
        fields.remove("mountedSlots");
        if let Some(mounted) = run.mounted.get(&selected) {
            fields.insert("mountedSlots".into(), json!(mounted));
        }
    })?;
    let projects: BTreeSet<_> = run
        .evicted
        .keys()
        .chain(run.mounted.keys())
        .cloned()
        .collect();
    for other in projects.into_iter().filter(|other| other != &selected) {
        record(&run.data, &other, &mut run.evicted, |fields| {
            fields.insert("measuredAt".into(), json!(now()));
            record_slot_bytes(
                fields,
                &other,
                &slots,
                &run.removed,
                complete && resume.is_none(),
            );
            fields.insert("limitBytes".into(), json!(limits.project));
            if let Some(mounted) = run.mounted.get(&other) {
                fields.insert("mountedSlots".into(), json!(mounted));
            }
        })?;
    }
    if complete {
        if let Ok(dir) = owned_dir(&run.data, RECORDS, false) {
            let _ = unlinkat(&dir, SCAN_POS, AtFlags::empty());
        }
    } else if let Some(position) = position {
        let dir = owned_dir(&run.data, RECORDS, true)?;
        write_small(&dir, SCAN_POS, position.as_bytes())?;
    }
    Ok((run.removed, total.saturating_sub(limits.total)))
}

fn read_small(dir: &File, name: &str, max: u64) -> io::Result<Vec<u8>> {
    let file = File::from(openat(
        dir,
        name,
        OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != rustix::process::geteuid().as_raw() || meta.len() > max {
        return Err(refused());
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(refused());
    }
    Ok(bytes)
}

fn write_small(dir: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = format!("{name}.new");
    let _ = unlinkat(dir, tmp.as_str(), AtFlags::empty());
    let mut file = File::from(openat(
        dir,
        tmp.as_str(),
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    file.write_all(bytes)?;
    rustix::fs::renameat(dir, tmp.as_str(), dir, name)?;
    Ok(())
}

fn visit_records(
    data: &File,
    until: Instant,
    mut visit: impl FnMut(&str, serde_json::Map<String, Value>),
) {
    let Ok(dir) = owned_dir(data, RECORDS, false) else {
        return;
    };
    let Ok(entries) = fs::read_dir(proc_fd(&dir)) else {
        return;
    };
    for entry in entries.take(MAX_SLOTS) {
        if Instant::now() >= until {
            break;
        }
        let Some(name) = entry
            .ok()
            .and_then(|entry| entry.file_name().into_string().ok())
        else {
            continue;
        };
        if let Some(id) = name.strip_suffix(".json").filter(|id| key(id)) {
            visit(id, read_record(&dir, &name));
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn read_record(dir: &File, name: &str) -> serde_json::Map<String, Value> {
    read_small(dir, name, RECORD_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn recorded_bytes(fields: &serde_json::Map<String, Value>, skip: Option<&str>) -> u64 {
    fields
        .get("slotBytes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, _)| skip != Some(id))
        .filter_map(|(_, bytes)| bytes.as_u64())
        .fold(0, u64::saturating_add)
}

fn update_slot_bytes(fields: &mut serde_json::Map<String, Value>, id: &str, bytes: Option<u64>) {
    let slots = fields.entry("slotBytes").or_insert_with(|| json!({}));
    if let Some(slots) = slots.as_object_mut() {
        if let Some(bytes) = bytes {
            if slots.len() < MAX_SLOTS || slots.contains_key(id) {
                slots.insert(id.into(), json!(bytes));
            }
        } else {
            slots.remove(id);
        }
    }
}

fn record_slot_bytes(
    fields: &mut serde_json::Map<String, Value>,
    project: &str,
    slots: &[Slot],
    removed: &[String],
    full_pass: bool,
) {
    if full_pass {
        fields.remove("slotBytes");
    }
    for slot in slots.iter().filter(|slot| slot.project == project) {
        update_slot_bytes(fields, &slot.id, Some(slot.bytes));
    }
    let prefix = format!("{ROOT}/{project}/");
    for path in removed.iter().filter_map(|path| path.strip_prefix(&prefix)) {
        if let Some(id) = path.strip_suffix("/target") {
            update_slot_bytes(fields, id, None);
        }
    }
}

/// Update one project's record; written whole, then renamed into place.
fn record(
    data: &File,
    project: &str,
    evicted: &mut std::collections::BTreeMap<String, Evicted>,
    update: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> io::Result<()> {
    let dir = owned_dir(data, RECORDS, true)?;
    let name = format!("{project}.json");
    let mut fields = read_record(&dir, &name);
    update(&mut fields);
    if let Some(evicted) = evicted.remove(project) {
        let mut list = match fields.remove("evictions") {
            Some(Value::Array(list)) => list,
            _ => Vec::new(),
        };
        list.push(json!({"at": now(), "bytes": evicted.bytes, "reason": evicted.reason}));
        list.drain(..list.len().saturating_sub(KEPT_EVICTIONS));
        fields.insert("evictions".into(), Value::Array(list));
    }
    let bytes = serde_json::to_vec(&fields)?;
    write_small(
        &dir,
        &name,
        wefton_foundation::redact::scrub_bytes(&bytes).as_ref(),
    )
}

/// What status and doctor show, as of the last pass over each project.
pub fn cache_reports(data: &Path) -> Vec<Value> {
    let until = Instant::now() + SLOT_WALK_BUDGET;
    let Ok(data) = open_dir(data) else {
        return Vec::new();
    };
    let mut reports = BTreeMap::new();
    visit_records(&data, until, |id, fields| {
        if let Some(fields) = report(fields) {
            reports.insert(id.to_string(), fields);
        }
    });
    reports.into_values().collect()
}

fn report(mut fields: serde_json::Map<String, Value>) -> Option<Value> {
    if fields.is_empty() {
        return None;
    }
    fields.insert("bytes".into(), json!(recorded_bytes(&fields, None)));
    fields.remove("slotBytes");
    let evictions = match fields.remove("evictions") {
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    let recent: Vec<&str> = evictions
        .iter()
        .filter(|entry| {
            entry["at"]
                .as_u64()
                .is_some_and(|at| now().saturating_sub(at) <= DAY)
        })
        .filter_map(|entry| entry["reason"].as_str())
        .collect();
    if recent.len() >= 2 {
        let key = match recent.last() {
            Some(&"project_limit") => "retention.build_cache_project_gb",
            _ => "retention.build_cache_total_gb",
        };
        let advice = if recent.last() == Some(&"disk_reserve") {
            "free disk space / 請清出磁碟空間".to_owned()
        } else {
            format!(
                "raise it with `{raise}` / 請調高此設定",
                raise = wefton_foundation::next_command::PrintedCommand::wefton(&[
                    "project", "limits", "set",
                ])
                .raw(format!("{key}=<GB>")),
            )
        };
        fields.insert(
            "hint".into(),
            json!(format!(
                "the build cache was emptied {} times within a day; {advice}（一天內清除建置快取 {} 次）",
                recent.len(),
                recent.len()
            )),
        );
    }
    if let Some(last) = evictions.last() {
        fields.insert("lastEviction".into(), last.clone());
    }
    Some(Value::Object(fields))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    fn limits(total: u64, free: u64, cached: u64, set: (Option<u64>, Option<u64>)) -> CacheLimits {
        let settings = CargoCacheSettings {
            project_bytes: set.0.map(|n| n * GIB),
            total_bytes: set.1.map(|n| n * GIB),
            project_entries: None,
        };
        cache_limits(settings, total * GIB, free * GIB, cached * GIB)
    }

    const PROJECT: &str = "diskfair-project";

    struct Fixture {
        _base: tempfile::TempDir,
        data: PathBuf,
        work: PathBuf,
        target: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let exe = std::env::current_exe().unwrap();
            let base = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
            let (data, work, target) = Self::at(base.path());
            Self {
                _base: base,
                data,
                work,
                target,
            }
        }

        fn at(base: &Path) -> (PathBuf, PathBuf, PathBuf) {
            let (data, work) = (base.join("data"), base.join("work"));
            fs::create_dir(&data).unwrap();
            fs::create_dir(&work).unwrap();
            // A person's umask may let the group write; the data folder is private.
            fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
            let target = prepare(&data, PROJECT, &work).unwrap().path().to_owned();
            (data, work, target)
        }

        fn clean(
            &self,
            settings: CargoCacheSettings,
            entries: u64,
            before_move: impl FnOnce(),
        ) -> Run {
            let until = Instant::now() + SLOT_WALK_BUDGET;
            let mut run = Run::open(&self.data, until, settings, None).unwrap();
            run.limits.disk = (100 * GIB, 4 * GIB);
            run.limits.cached = 8 * GIB;
            let project = sha256_hex(PROJECT.as_bytes());
            let parent = private_child(&run.root, &project).unwrap();
            let id = self
                .target
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap();
            run.clean(
                &project,
                &parent,
                id,
                Cap::Project,
                Walk {
                    left: entries,
                    until,
                },
                before_move,
            )
            .unwrap();
            run
        }
    }

    fn settings(bytes: u64, entries: u64) -> CargoCacheSettings {
        CargoCacheSettings {
            project_bytes: Some(bytes),
            total_bytes: Some(40 * GIB),
            project_entries: Some(entries),
        }
    }

    #[test]
    fn diskfair_eviction_counts_cached_room_before_applying_the_reserve() {
        let fx = Fixture::new();
        let artifact = fx.target.join("one-gib");
        File::create(&artifact).unwrap().set_len(GIB).unwrap();
        let run = fx.clean(settings(20 * GIB, 100), 100, || panic!("under cap"));
        assert_eq!(run.limits.caps(GIB).project, 2 * GIB);
        assert!(run.removed.is_empty());
        assert_eq!(artifact.metadata().unwrap().len(), GIB);
    }

    #[test]
    fn diskfair_entry_caps_distinguish_proven_over_from_an_unfinished_walk() {
        for (cap, removed) in [(1, true), (10_000_000, false)] {
            let fx = Fixture::new();
            for name in ["a", "b", "c"] {
                File::create(fx.target.join(name)).unwrap();
            }
            // Some entries remain outside this injected budget in both cases.
            let run = fx.clean(settings(GIB, cap), 2, || {});
            assert_eq!(run.removed.len(), usize::from(removed), "cap {cap}");
            assert_eq!(fx.target.exists(), !removed, "cap {cap}");
        }
    }

    #[test]
    fn diskfair_closer_counts_its_measurement_plus_other_recorded_slots() {
        let fx = Fixture::new();
        let artifact = fx.target.join("one-gib");
        File::create(&artifact).unwrap().set_len(GIB).unwrap();
        let project = sha256_hex(PROJECT.as_bytes());
        let id = fx
            .target
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let other_slot = sha256_hex(b"other slot");
        let other_project = sha256_hex(b"other project");
        let mut evicted = BTreeMap::new();
        record(
            &open_dir(&fx.data).unwrap(),
            &project,
            &mut evicted,
            |row| {
                update_slot_bytes(row, id, Some(10 * GIB));
                update_slot_bytes(row, &other_slot, Some(5 * GIB));
            },
        )
        .unwrap();
        record(
            &open_dir(&fx.data).unwrap(),
            &other_project,
            &mut evicted,
            |row| {
                update_slot_bytes(row, &other_slot, Some(2 * GIB));
            },
        )
        .unwrap();
        let until = Instant::now() + SLOT_WALK_BUDGET;
        let mut run = Run::open(
            &fx.data,
            until,
            settings(20 * GIB, 100),
            Some((&project, id)),
        )
        .unwrap();
        run.limits.disk = (100 * GIB, 4 * GIB);
        assert_eq!(run.limits.cached, 7 * GIB);
        let parent = private_child(&run.root, &project).unwrap();
        let slot = run
            .clean(
                &project,
                &parent,
                id,
                Cap::Closing,
                run.slot_walk(until),
                || {},
            )
            .unwrap()
            .unwrap();
        assert_eq!(slot.bytes, GIB);
        assert_eq!(slot.end, KeptEnd::Complete);
        assert!(artifact.exists());
    }

    #[test]
    fn diskfair_closer_repairs_modes_and_distinguishes_expired_counts() {
        let fx = Fixture::new();
        let locked = fx.target.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let project = sha256_hex(PROJECT.as_bytes());
        let id = fx
            .target
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let until = Instant::now() + SLOT_WALK_BUDGET;
        let mut run = Run::open(&fx.data, until, settings(GIB, 100), Some((&project, id))).unwrap();
        let parent = private_child(&run.root, &project).unwrap();
        let walk = Walk { left: 0, until };
        let partial = run
            .clean(&project, &parent, id, Cap::Closing, walk, || {})
            .unwrap()
            .unwrap();
        assert_eq!(partial.end, KeptEnd::OutOfTime);
        let complete = run
            .clean(
                &project,
                &parent,
                id,
                Cap::Closing,
                run.slot_walk(until),
                || {},
            )
            .unwrap()
            .unwrap();
        assert_eq!(complete.end, KeptEnd::Complete);
        let meta = locked.metadata().unwrap();
        assert_eq!(complete.bytes, (meta.blocks() * 512).max(meta.len()));
        assert_eq!(
            locked.metadata().unwrap().permissions().mode() & 0o7777,
            0o700
        );
    }

    #[test]
    fn diskfair_too_deep_is_evicted_by_close_and_maintenance_under_the_cap() {
        for close in [true, false] {
            let fx = Fixture::new();
            let deep = (0..130).fold(fx.target.clone(), |path, _| path.join("d"));
            fs::create_dir_all(&deep).unwrap();
            let settings = settings(GIB, 1_000);
            if close {
                clean_after_turn(&fx.data, PROJECT, &fx.work, settings).unwrap();
            } else {
                prune(&fx.data, PROJECT, settings).unwrap();
            }
            assert!(!fx.target.exists(), "close={close}");
            assert_eq!(
                cache_reports(&fx.data)[0]["lastEviction"]["reason"],
                "too_deep"
            );
            prune(&fx.data, PROJECT, settings).unwrap();
            assert_eq!(fs::read_dir(fx.data.join(TRASH)).unwrap().count(), 0);
        }
    }

    #[test]
    fn diskfair_eviction_restores_a_replacement_at_the_rename_boundary() {
        let fx = Fixture::new();
        let slot = fx.target.parent().unwrap();
        let saved = fx.work.join("measured");
        let artifact = fx.target.join("build");
        File::create(&artifact).unwrap().set_len(GIB).unwrap();
        let run = fx.clean(settings(1, 100), 100, || {
            // This hook is called after the count and while the original
            // lease is still held, immediately before the production rename.
            fs::rename(slot, &saved).unwrap();
            fs::DirBuilder::new().mode(0o700).create(slot).unwrap();
            fs::create_dir(&fx.target).unwrap();
            fs::write(fx.target.join("replacement"), b"whole").unwrap();
        });
        assert!(run.removed.is_empty());
        assert_eq!(fs::read(fx.target.join("replacement")).unwrap(), b"whole");
        assert_eq!(saved.join("target/build").metadata().unwrap().len(), GIB);
        assert_eq!(fs::read_dir(fx.data.join(TRASH)).unwrap().count(), 0);
    }

    #[test]
    fn diskfair_trash_recovers_a_replacement_if_the_process_died_after_rename() {
        let fx = Fixture::new();
        let slot = fx.target.parent().unwrap();
        let (project, id) = (
            sha256_hex(PROJECT.as_bytes()),
            slot.file_name().unwrap().to_str().unwrap(),
        );
        let token = TrashName {
            project: &project,
            id,
            inode: (0, 0),
        };
        let trash = fx.data.join(TRASH);
        fs::DirBuilder::new().mode(0o700).create(&trash).unwrap();
        let job = trash.join(token.name());
        fs::DirBuilder::new().mode(0o700).create(&job).unwrap();
        fs::write(fx.target.join("replacement"), b"whole").unwrap();
        fs::rename(slot, job.join("slot")).unwrap();
        prune(&fx.data, PROJECT, settings(GIB, 100)).unwrap();
        assert_eq!(fs::read(fx.target.join("replacement")).unwrap(), b"whole");
        assert!(!job.exists());
    }

    #[test]
    fn diskfair_trash_finishes_a_130_deep_slot_after_bounded_passes() {
        let fx = Fixture::new();
        let mut path = fx.target.clone();
        for n in 0..130 {
            path = path.join(format!("d{n}"));
            fs::create_dir(&path).unwrap();
        }
        fs::write(path.join("leaf"), b"kept in trash until bounded cleanup").unwrap();
        let settings = settings(GIB, 1);
        let run = fx.clean(settings, 200, || {});
        assert_eq!(run.removed.len(), 1);
        assert!(!fx.target.exists());
        let trash = fx.data.join(TRASH);
        assert_eq!(fs::read_dir(&trash).unwrap().count(), 1);
        drop(run);
        for _ in 0..3 {
            prune(&fx.data, PROJECT, settings).unwrap();
        }
        assert_eq!(fs::read_dir(&trash).unwrap().count(), 0);
    }

    #[test]
    fn diskfair_after_turn_clears_only_its_slot_once_the_lease_is_free() {
        let fx = Fixture::new();
        let other_work = fx.work.with_file_name("other-work");
        fs::create_dir(&other_work).unwrap();
        let other = prepare(&fx.data, PROJECT, &other_work)
            .unwrap()
            .path()
            .to_owned();
        fs::write(other.join("big"), b"other").unwrap();
        let held = prepare(&fx.data, PROJECT, &fx.work).unwrap();
        fs::write(fx.target.join("big"), b"own").unwrap();
        let settings = settings(1, 100);
        clean_after_turn(&fx.data, PROJECT, &fx.work, settings).unwrap();
        assert!(fx.target.join("big").exists());
        drop(held);
        clean_after_turn(&fx.data, PROJECT, &fx.work, settings).unwrap();
        assert!(!fx.target.exists());
        assert_eq!(fs::read(other.join("big")).unwrap(), b"other");
    }

    #[test]
    fn diskfair_trash_retags_a_mismatched_slot_when_its_source_is_taken() {
        let fx = Fixture::new();
        let slot = fx.target.parent().unwrap();
        let id = slot.file_name().unwrap().to_str().unwrap();
        let project = sha256_hex(PROJECT.as_bytes());
        let until = Instant::now() + SLOT_WALK_BUDGET;
        let mut run = Run::open(&fx.data, until, settings(GIB, 100), None).unwrap();
        let actual = identity(&open_dir(slot).unwrap()).unwrap();
        let token = TrashName {
            project: &project,
            id,
            inode: (actual.0, actual.1 ^ 1),
        };
        let trash = fx.data.join(TRASH);
        let old_job = trash.join(token.name());
        fs::DirBuilder::new().mode(0o700).create(&old_job).unwrap();
        fs::rename(slot, old_job.join("slot")).unwrap();
        fs::DirBuilder::new().mode(0o700).create(slot).unwrap();
        fs::create_dir(&fx.target).unwrap();
        fs::write(fx.target.join("witness"), "still here").unwrap();

        run.empty_trash().unwrap();
        let own_job = trash.join(
            TrashName {
                inode: actual,
                ..token
            }
            .name(),
        );
        assert!(own_job.join("slot/target").is_dir());
        assert!(!old_job.exists());
        run.empty_trash().unwrap();
        assert!(!own_job.exists());
        assert_eq!(
            fs::read_to_string(fx.target.join("witness")).unwrap(),
            "still here"
        );
    }

    #[test]
    fn diskfair_mounted_kept_slot_is_never_entered() {
        use std::process::Command;
        const ROOT_ENV: &str = "WEFTON_TEST_DISKFAIR_MOUNT_ROOT";
        const NS_ENV: &str = "WEFTON_TEST_DISKFAIR_PARENT_MOUNT_NS";
        let namespace = fs::read_link("/proc/self/ns/mnt").unwrap();
        let Some(base) = std::env::var_os(ROOT_ENV) else {
            let exe = std::env::current_exe().unwrap();
            let base = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
            let unshare = [
                "--user",
                "--map-root-user",
                "--mount",
                "--propagation",
                "private",
            ];
            let probe = Command::new("unshare")
                .args(unshare)
                .arg("true")
                .output()
                .unwrap();
            if !probe.status.success() {
                eprintln!(
                    "private user and mount namespace unavailable: {}",
                    String::from_utf8_lossy(&probe.stderr)
                );
                return;
            }
            let out = Command::new("unshare")
                .args(unshare)
                .arg(exe)
                .args([
                    "--exact",
                    "cargo_targets::cache::tests::diskfair_mounted_kept_slot_is_never_entered",
                    "--nocapture",
                ])
                .env(ROOT_ENV, base.path())
                .env(NS_ENV, namespace)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            assert!(
                String::from_utf8_lossy(&out.stdout).contains("1 passed"),
                "{out:?}"
            );
            eprintln!("bind mount witness stayed whole in a private namespace");
            return;
        };
        assert_ne!(namespace.as_os_str(), std::env::var_os(NS_ENV).unwrap());
        let base = Path::new(&base);
        let (data, work, target) = Fixture::at(base);
        let witness = base.join("witness");
        fs::DirBuilder::new().mode(0o755).create(&witness).unwrap();
        fs::set_permissions(&witness, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(witness.join("keep"), b"outside the cache").unwrap();
        let mount = target.join("nested");
        fs::create_dir(&mount).unwrap();
        let status = Command::new("mount")
            .arg("--bind")
            .args([&witness, &mount])
            .status()
            .unwrap();
        assert!(status.success());
        let artifact = target.join("build");
        fs::write(&artifact, b"oversized under a one-byte cap").unwrap();

        let launched = prepare_for_turn(
            &data,
            PROJECT,
            &work,
            Instant::now() + Duration::from_secs(1),
            &|| false,
        )
        .unwrap();
        assert_eq!(launched.path(), target);
        assert_eq!(
            fs::metadata(&mount).unwrap().permissions().mode() & 0o7777,
            0o755
        );
        assert!(artifact.exists());
        drop(launched);
        let kept = kept_usage(&target, Instant::now() + SLOT_WALK_BUDGET, 100);
        assert_eq!(kept.end, KeptEnd::NotEnterable(KeptAccess::Mount));
        assert_eq!(kept.entries, 2, "only the target and its artifact count");
        clean_after_turn(&data, PROJECT, &work, settings(1, 1)).unwrap();
        assert!(artifact.exists());
        assert!(cache_reports(&data)[0]["mountedSlots"].as_array().is_some());
        assert!(prune(&data, PROJECT, settings(1, 1)).unwrap().0.is_empty());
        assert_eq!(
            cache_reports(&data)[0]["mountedSlots"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(artifact.exists());
        assert_eq!(
            fs::metadata(&witness).unwrap().permissions().mode() & 0o7777,
            0o755
        );
        assert_eq!(
            fs::read(witness.join("keep")).unwrap(),
            b"outside the cache"
        );
    }

    #[test]
    fn defaults_follow_the_free_disk_and_leave_a_reserve() {
        let got = |limits: CacheLimits| {
            (
                limits.project / GIB,
                limits.total / GIB,
                limits.reserve / GIB,
            )
        };
        assert_eq!(got(limits(1000, 800, 0, (None, None))), (37, 75, 50));
        assert_eq!(got(limits(400, 100, 0, (None, None))), (5, 10, 40));
        // What the caches hold counts as room for them.
        assert_eq!(got(limits(400, 70, 30, (None, None))), (5, 10, 40));
        // A full disk: nothing may grow into the reserve.
        assert_eq!(got(limits(100, 12, 0, (None, None))), (2, 2, 10));
        assert_eq!(got(limits(100, 4, 0, (Some(20), Some(40)))), (0, 0, 10));
        assert!(limits(100, 12, 0, (None, None)).disk_bound);
        assert_eq!(
            got(limits(1000, 800, 0, (Some(100), Some(500)))),
            (100, 500, 50)
        );
    }
}

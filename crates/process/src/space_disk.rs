//! Disk usage walker: one walk over the union of the caller's roots.
//! One answer per look (entries, bytes, `exact`, first reason in `note`).
//! Limits and the deadline are arguments of one look; the walker stores
//! none. Windows uses a bounded traversal by open handles.

#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::collections::{BTreeMap, HashMap};
#[cfg(target_os = "linux")]
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
pub const KIND_INSTALL_ASSETS: &str = "install_assets";
pub const KIND_SHARED_DATA: &str = "shared_data";
pub const KIND_KEPT_VERSIONS: &str = "kept_versions";
pub const KIND_TEMP: &str = "temp";
pub const KIND_CACHE: &str = "cache";
pub const KIND_WORK: &str = "work";
/// The kept cargo build folder bound into turn sandboxes.
pub const KIND_KEPT_BUILDS: &str = "kept_builds";
#[cfg(target_os = "linux")]
pub const KIND_BUILD_SCRATCH: &str = "build_scratch";
/// Entries per look; folders in the list: past either, a lower bound.
pub const ENTRY_CAP: usize = 100_000;
/// Folders deeper than this are not entered: "too deep", a lower bound.
pub const MAX_WALK_DEPTH: usize = 256;
/// A folder begun but not finished this many times is closed as "time".
#[cfg(target_os = "linux")]
const TIME_CLOSE_ATTEMPTS: u8 = 3;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRoot {
    pub kind: String,
    pub path: PathBuf,
}
impl DiskRoot {
    pub fn is_kept_build(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.kind == KIND_BUILD_SCRATCH {
            return true;
        }
        self.kind == KIND_KEPT_BUILDS
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiskWatch {
    pub roots: Vec<DiskRoot>,
    pub budget_bytes: u64,
    pub entries_limit: u64,
    pub kept: Option<KeptBuildBudget>,
    pub memory_bytes: Option<u64>,
    pub reviewer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptBuildBudget {
    pub settings: wefton_state_ports::filesystem::CargoCacheSettings,
    pub start: Option<(u64, u64)>,
    pub cap: Option<u64>,
    #[cfg(target_os = "linux")]
    inherited_obstruction: bool,
    #[cfg(target_os = "linux")]
    pub(crate) private_scratch: bool,
}

impl KeptBuildBudget {
    pub fn new(settings: wefton_state_ports::filesystem::CargoCacheSettings) -> Self {
        Self {
            settings,
            start: None,
            cap: settings.project_bytes,
            #[cfg(target_os = "linux")]
            inherited_obstruction: false,
            #[cfg(target_os = "linux")]
            private_scratch: false,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn stop(
        &mut self,
        usage: wefton_host_state::cargo_targets::KeptUsage,
        obstruction: wefton_host_state::cargo_targets::KeptEnd,
        held: u64,
        data: &Path,
        deadline: Instant,
    ) -> Option<wefton_execution_ports::process::LimitStop> {
        use wefton_execution_ports::process::{LimitResource, LimitStop};
        use wefton_host_state::cargo_targets::{
            DEFAULT_PROJECT_ENTRIES, KeptAccess, KeptEnd, WALK_DEPTH, effective_cache_limits,
        };
        let failure = match obstruction {
            KeptEnd::TooDeep => Some(LimitStop::new(
                LimitResource::KeptBuildDepth,
                Some(u64::from(WALK_DEPTH) + 1),
                Some(u64::from(WALK_DEPTH)),
            )),
            KeptEnd::NotEnterable(KeptAccess::Unreadable) => Some(LimitStop::new(
                LimitResource::KeptBuildUnreadable,
                Some(1),
                Some(0),
            )),
            _ => None,
        };
        // Until the first count got round, nobody can tell what this turn
        // added: a branch found on a later look was as likely there before.
        if self.start.is_none() && failure.is_some() && !self.private_scratch {
            self.inherited_obstruction = true;
        }
        if !self.inherited_obstruction && failure.is_some() {
            return failure;
        }
        let bytes = usage.bytes.saturating_add(held);
        if self.start.is_none() {
            if !self.private_scratch && usage.end == KeptEnd::OutOfTime {
                return None;
            }
            self.cap = effective_cache_limits(
                data,
                self.settings,
                if self.private_scratch { 0 } else { usage.bytes },
                deadline,
            )
            .ok()
            .map(|limits| limits.project)
            .or(self.cap);
            self.start = Some(if self.private_scratch {
                (0, 0)
            } else {
                (bytes, usage.entries)
            });
        }
        let (start_bytes, start_entries) = self.start?;
        let bytes = bytes.saturating_sub(start_bytes);
        let entries = usage.entries.saturating_sub(start_entries);
        let entries_cap = self
            .settings
            .project_entries
            .unwrap_or(DEFAULT_PROJECT_ENTRIES);
        if let Some(cap) = self.cap.filter(|&cap| bytes > cap) {
            Some(LimitStop::new(
                LimitResource::KeptBuilds,
                Some(bytes),
                Some(cap),
            ))
        } else if entries > entries_cap {
            Some(LimitStop::new(
                LimitResource::KeptBuildEntries,
                Some(entries),
                Some(entries_cap),
            ))
        } else {
            None
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskStatus {
    #[default]
    Complete,
    Partial,
    Unconfirmed,
}
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KindUsage {
    pub allocated: u64,
    pub logical: u64,
    pub partial: bool,
}
/// One look's result. `exact` is true only when the list is empty and
/// `note` is empty; `note` names the first reason why not, if any.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiskUsage {
    pub status: DiskStatus,
    pub total_allocated: u64,
    pub total_logical: u64,
    pub entries: u64,
    pub by_kind: BTreeMap<String, KindUsage>,
    pub kept_entries: u64,
    pub kept_charge: u64,
    pub unreadable_entries: u64,
    pub links_skipped: u64,
    pub capped: bool,
    pub note: String,
    pub exact: bool,
}
impl DiskUsage {
    pub fn kept_allocated(&self) -> u64 {
        self.by_kind
            .get(KIND_KEPT_BUILDS)
            .map_or(0, |usage| usage.allocated)
    }

    pub fn seat_allocated(&self) -> u64 {
        self.total_allocated.saturating_sub(self.kept_allocated())
    }

    pub fn seat_entries(&self) -> u64 {
        self.entries.saturating_sub(self.kept_entries)
    }
}

#[cfg(target_os = "linux")]
fn mark_partial(usage: &mut DiskUsage, kind: &str) {
    usage.unreadable_entries += 1;
    note(usage, "unreadable");
    usage.by_kind.entry(kind.to_string()).or_default().partial = true;
}
#[cfg(target_os = "linux")]
fn charge(usage: &mut DiskUsage, kind: &str, allocated: u64, logical: u64) {
    usage.total_allocated = usage.total_allocated.saturating_add(allocated);
    usage.total_logical = usage.total_logical.saturating_add(logical);
    let entry = usage.by_kind.entry(kind.to_string()).or_default();
    entry.allocated = entry.allocated.saturating_add(allocated);
    entry.logical = entry.logical.saturating_add(logical);
}
#[cfg(target_os = "linux")]
fn note(usage: &mut DiskUsage, text: &str) {
    if usage.note.is_empty() {
        usage.note = text.to_string();
    }
}
#[cfg(unix)]
fn order_roots(roots: &[DiskRoot]) -> Vec<DiskRoot> {
    let mut ordered: Vec<DiskRoot> = roots.to_vec();
    ordered.sort_by(|a, b| a.kind.cmp(&b.kind));
    ordered.sort_by_key(|r| std::cmp::Reverse(r.path.components().count()));
    ordered
}
#[cfg(target_os = "linux")]
fn limits_hit(entry_limit: u64, byte_limit: u64, entries: u64, total: u64) -> bool {
    (entry_limit > 0 && entries >= entry_limit) || (byte_limit > 0 && total >= byte_limit)
}
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy)]
pub struct FileStat {
    pub dev: u64,
    pub ino: u64,
    pub is_dir: bool,
    pub is_link: bool,
    pub nlink: u64,
    pub allocated: u64,
    pub size: u64,
}
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderEnd {
    Read,
    Expired,
    Unreadable,
}
#[cfg(target_os = "linux")]
const UNREADABLE: (FolderEnd, Option<FileStat>) = (FolderEnd::Unreadable, None);
#[cfg(target_os = "linux")]
const EXPIRED: (FolderEnd, Option<FileStat>) = (FolderEnd::Expired, None);
/// Reads one folder down `chain`, streaming entries (false stops it).
/// `want` is the expected (device, inode); folders in `counted` are
/// skipped with `(Read, None)`, so nothing is counted twice or rolled back.
#[cfg(target_os = "linux")]
pub trait FolderReader {
    fn scan_folder(
        root: &Path,
        chain: &[OsString],
        want: Option<(u64, u64)>,
        deadline: Instant,
        counted: &mut HashSet<(u64, u64)>,
        visit: &mut dyn FnMut(u64, &OsStr, &FileStat) -> bool,
    ) -> (FolderEnd, Option<FileStat>);
}
/// Linux: openat down, statat per entry, no links, one device.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, Default)]
pub struct UnixReader;
#[cfg(target_os = "linux")]
impl FolderReader for UnixReader {
    // Dense guard style: every fallible step returns on one line.
    #[rustfmt::skip]
    // Device and inode widths vary by platform; the casts pin u64.
    #[allow(clippy::unnecessary_cast)]
    fn scan_folder(
        root: &Path,
        chain: &[OsString],
        want: Option<(u64, u64)>,
        deadline: Instant,
        counted: &mut HashSet<(u64, u64)>,
        visit: &mut dyn FnMut(u64, &OsStr, &FileStat) -> bool,
    ) -> (FolderEnd, Option<FileStat>) {
        use rustix::fs::{AtFlags, Dir, Mode, OFlags, fstat, open, openat, statat};
        use std::os::{fd::AsFd, unix::ffi::OsStrExt};
        let f = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let Ok(mut dir) = open(root, f, Mode::empty()) else { return UNREADABLE };
        let Ok(end) = fstat(&dir) else { return UNREADABLE };
        let device = end.st_dev as u64;
        for name in chain {
            if Instant::now() >= deadline { return EXPIRED }
            let Ok(child) = openat(&dir, Path::new(name), f, Mode::empty()) else { return UNREADABLE };
            dir = child;
            let Ok(end) = fstat(&dir) else { return UNREADABLE };
            if end.st_dev as u64 != device { return UNREADABLE }
        }
        let Ok(end) = fstat(&dir) else { return UNREADABLE };
        let this = FileStat::from_stat(&end);
        if want.is_some_and(|want| (this.dev, this.ino) != want) {
            return (FolderEnd::Unreadable, Some(this));
        }
        if !counted.insert((this.dev, this.ino)) {
            return (FolderEnd::Read, None);
        }
        let Ok(mut entries) = Dir::read_from(dir.as_fd()) else { return UNREADABLE };
        while let Some(next) = entries.read() {
            let Ok(entry) = next else { return UNREADABLE };
            let raw = entry.file_name().to_bytes();
            if raw == b"." || raw == b".." { continue }
            let stat = match statat(dir.as_fd(), entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(_) => return UNREADABLE,
            };
            let stat = FileStat::from_stat(&stat);
            if !visit(this.dev, OsStr::from_bytes(raw), &stat) { return (FolderEnd::Read, Some(this)) }
        }
        (FolderEnd::Read, Some(this))
    }
}
#[cfg(target_os = "linux")]
#[allow(clippy::unnecessary_cast)]
impl FileStat {
    fn from_stat(stat: &rustix::fs::Stat) -> Self {
        use rustix::fs::FileType;
        let kind = FileType::from_raw_mode(stat.st_mode);
        Self {
            dev: stat.st_dev as u64,
            ino: stat.st_ino as u64,
            is_dir: kind == FileType::Directory,
            is_link: kind == FileType::Symlink,
            nlink: stat.st_nlink as u64,
            allocated: (stat.st_blocks as u64).saturating_mul(512),
            size: stat.st_size.max(0) as u64,
        }
    }
}
#[cfg(target_os = "linux")]
pub type PlatformReader = UnixReader;
/// Off Linux use the platform walker. Its handle traversal is also
/// exercised with synthetic entries in Linux tests.
#[cfg(any(not(target_os = "linux"), test))]
#[path = "space_disk_main.rs"]
#[allow(dead_code)]
mod main_walker;
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct Pending {
    root: usize,
    parent: usize,
    name: OsString,
    dev: u64,
    ino: u64,
    done: bool,
    attempts: u8,
}
/// The walk's position: the pending-folder list plus the sums.
#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
pub struct DiskWalker<R = PlatformReader> {
    marker: std::marker::PhantomData<R>,
    roots: Vec<DiskRoot>,
    pending: Vec<Pending>,
    next: usize,
    counted: HashSet<(u64, u64)>,
    seen_linked: HashSet<(u64, u64)>,
    charged_roots: HashMap<(u64, u64), usize>,
    acc: DiskUsage,
    pass_open: bool,
}

#[cfg(target_os = "linux")]
impl DiskWalker<PlatformReader> {
    pub fn new() -> Self {
        Self::default()
    }
}
#[cfg(target_os = "linux")]
impl<R: FolderReader + Default> DiskWalker<R> {
    fn restart(&mut self, ordered: Vec<DiskRoot>) {
        let fresh = |root: usize| Pending {
            root,
            parent: usize::MAX,
            name: OsString::new(),
            dev: 0,
            ino: 0,
            done: false,
            attempts: 0,
        };
        self.pending = (0..ordered.len()).map(fresh).collect();
        self.charged_roots = HashMap::new();
        self.roots = ordered;
        self.next = 0;
        self.counted = HashSet::new();
        self.seen_linked = HashSet::new();
        self.acc = DiskUsage::default();
        self.pass_open = true;
    }
    fn finish_pass(&mut self) -> DiskUsage {
        self.pass_open = false;
        self.pending = Vec::new();
        self.charged_roots = HashMap::new();
        self.counted = HashSet::new();
        self.seen_linked = HashSet::new();
        self.acc.status = if self.acc.note.is_empty() {
            DiskStatus::Complete
        } else {
            DiskStatus::Partial
        };
        self.acc.exact = self.acc.note.is_empty();
        // A per-look yield no longer limits the completed answer.
        if self.acc.exact {
            self.acc.capped = false;
        }
        self.acc.clone()
    }
    fn yield_pass(&mut self) -> DiskUsage {
        self.acc.status = DiskStatus::Unconfirmed;
        self.acc.capped = true;
        self.acc.exact = false;
        self.acc.clone()
    }
    fn look(
        &mut self,
        roots: &[DiskRoot],
        deadline: Instant,
        cap: usize,
        entry_limit: u64,
        byte_limit: u64,
    ) -> DiskUsage {
        let ordered = order_roots(roots);
        if !self.pass_open || self.roots != ordered {
            self.restart(ordered);
        }
        let mut visited = 0;
        loop {
            let settled = self.pending[self.next..]
                .iter()
                .take_while(|p| p.done)
                .count();
            self.next += settled;
            if self.next >= self.pending.len() {
                return self.finish_pass();
            }
            if Instant::now() >= deadline || visited >= cap {
                return self.yield_pass();
            }
            if self.read_next(deadline, entry_limit, byte_limit, &mut visited) {
                return self.acc.clone();
            }
        }
    }
    /// One look with an explicit per-look cap.
    pub fn look_capped(&mut self, roots: &[DiskRoot], deadline: Instant, cap: usize) -> DiskUsage {
        self.look(roots, deadline, cap, 0, 0)
    }
    /// One look over a [`DiskWatch`]: over a limit, the look stops with
    /// what it has and the answer is not exact.
    pub fn look_watch(&mut self, watch: &DiskWatch, deadline: Instant) -> DiskUsage {
        self.look(
            &watch.roots,
            deadline,
            ENTRY_CAP,
            watch.entries_limit,
            watch.budget_bytes,
        )
    }
    /// Reads the folder at the cursor; true ends the look.
    #[rustfmt::skip]
    fn read_next(
        &mut self,
        deadline: Instant,
        entry_limit: u64,
        byte_limit: u64,
        visited: &mut usize,
    ) -> bool {
        let index = self.next;
        let mut chain = Vec::new();
        let mut at = index;
        while self.pending[at].parent != usize::MAX {
            chain.push(self.pending[at].name.clone());
            at = self.pending[at].parent;
        }
        chain.reverse();
        let is_root = chain.is_empty();
        let root_idx = self.pending[index].root;
        let root = &self.roots[root_idx];
        let kept = root.is_kept_build();
        let root_path = root.path.clone();
        let kind = root.kind.clone();
        let slot = &self.pending[index];
        let want = (slot.dev != 0 || slot.ino != 0).then_some((slot.dev, slot.ino));
        let mut timed_out = false;
        // An unfinished read starts over in the next look: keep what to take back.
        let (before, listed) = (self.acc.clone(), self.pending.len());
        let mut linked = Vec::new();
        let acc = &mut self.acc;
        let pending = &mut self.pending;
        let seen_linked = &mut self.seen_linked;
        let mut visit = |folder_dev: u64, name: &OsStr, stat: &FileStat| {
            *visited += 1;
            // Longer roots were read first. Skip their own directory entry
            // here, before testing the limit. A different name for the same
            // inode (a bind mount), or a replacement, is still an entry.
            if stat.is_dir
                && let Some(&i) = self.charged_roots.get(&(stat.dev, stat.ino))
                && self.roots[i].path.strip_prefix(&root_path).is_ok_and(|relative| {
                    relative.iter().eq(chain.iter().map(OsString::as_os_str).chain([name]))
                })
            {
                timed_out = (*visited).is_multiple_of(512) && Instant::now() >= deadline;
                return !timed_out;
            }
            acc.entries += 1;
            if kept {
                acc.kept_entries += 1;
                // Match the cargo cache: allocated blocks or logical bytes
                // (whichever is greater), for each entry below its root.
                if stat.dev == folder_dev {
                    acc.kept_charge = acc.kept_charge.saturating_add(stat.allocated.max(stat.size));
                }
            }
            if stat.dev != folder_dev {
                mark_partial(acc, &kind);
            } else if stat.is_dir {
                let deep = chain.len() + 1 > MAX_WALK_DEPTH;
                let capped = pending.len() >= ENTRY_CAP;
                if deep || capped {
                    note(acc, if deep { "too deep" } else { "too many folders" });
                    mark_partial(acc, &kind);
                } else {
                    pending.push(Pending {
                        root: root_idx,
                        parent: index,
                        name: name.to_os_string(),
                        dev: stat.dev,
                        ino: stat.ino,
                        done: false,
                        attempts: 0,
                    });
                }
            } else {
                acc.links_skipped += u64::from(stat.is_link);
                let id = (stat.dev, stat.ino);
                let logical = if stat.is_link { 0 } else { stat.size };
                if stat.nlink <= 1 {
                    charge(acc, &kind, stat.allocated, logical);
                } else if !seen_linked.contains(&id) {
                    // Never guess whether an untracked link was charged.
                    // Keep counting names, and report a lower bound on bytes.
                    if seen_linked.len() == ENTRY_CAP {
                        note(acc, "too many hard links");
                        acc.capped = true;
                        acc.by_kind.entry(kind.clone()).or_default().partial = true;
                    } else {
                        seen_linked.insert(id);
                        linked.push(id);
                        charge(acc, &kind, stat.allocated, logical);
                    }
                }
            }
            let hit_limit = limits_hit(entry_limit, byte_limit, acc.seat_entries(), acc.seat_allocated());
            timed_out = !hit_limit && (*visited).is_multiple_of(512) && Instant::now() >= deadline;
            !hit_limit && !timed_out
        };
        let (end, this) =
            R::scan_folder(&root_path, &chain, want, deadline, &mut self.counted, &mut visit);
        if let Some(this) = this {
            self.pending[index].dev = this.dev;
            self.pending[index].ino = this.ino;
        }
        match (end, this) {
            (FolderEnd::Read, Some(this)) if timed_out => {
                self.unfinished(index);
                if !self.pending[index].done {
                    // Only a rolled-back read may be retried via another root.
                    self.counted.remove(&(this.dev, this.ino));
                    let note = std::mem::take(&mut self.acc.note);
                    self.acc = before;
                    self.acc.note = note;
                    self.pending.truncate(listed);
                    for id in linked {
                        self.seen_linked.remove(&id);
                    }
                }
                self.yield_pass();
                true
            }
            (FolderEnd::Read, Some(this)) => {
                if is_root {
                    self.charged_roots.insert((this.dev, this.ino), root_idx);
                }
                self.acc.entries += u64::from(is_root);
                if kept && is_root {
                    self.acc.kept_entries += 1;
                }
                *visited += usize::from(is_root);
                charge(&mut self.acc, &kind, this.allocated, 0);
                let over = limits_hit(entry_limit, byte_limit, self.acc.seat_entries(), self.acc.seat_allocated());
                if over {
                    let by_entries = entry_limit > 0 && self.acc.seat_entries() >= entry_limit;
                    note(&mut self.acc, if by_entries { "entry limit" } else { "byte limit" });
                    self.acc.capped = true;
                    self.finish_pass();
                } else {
                    self.pending[index].done = true;
                }
                over
            }
            (FolderEnd::Read, None) => {
                self.pending[index].done = true;
                false
            }
            (FolderEnd::Expired, _) => {
                self.unfinished(index);
                self.yield_pass();
                true
            }
            (FolderEnd::Unreadable, Some(this))
                if is_root && want.is_some_and(|(dev, _)| this.dev != dev) =>
            {
                mark_partial(&mut self.acc, &kind);
                self.finish_pass();
                true
            }
            (FolderEnd::Unreadable, _) => {
                self.pending[index].done = true;
                mark_partial(&mut self.acc, &kind);
                false
            }
        }
    }
    /// A folder begun but not finished: close it as "time" on the third look.
    fn unfinished(&mut self, index: usize) {
        note(&mut self.acc, "time");
        self.pending[index].attempts += 1;
        self.pending[index].done = self.pending[index].attempts >= TIME_CLOSE_ATTEMPTS;
    }
}
/// Walk `roots` to the end over several looks, until `deadline`.
#[cfg(target_os = "linux")]
pub fn walk_roots(roots: &[DiskRoot], deadline: Instant) -> DiskUsage {
    let start = Instant::now();
    let kept_until = start + deadline.saturating_duration_since(start) / 2;
    let (kept, seat): (Vec<_>, Vec<_>) = roots.iter().cloned().partition(DiskRoot::is_kept_build);
    let kept: Vec<_> = kept
        .iter()
        .map(|root| {
            wefton_host_state::cargo_targets::kept_usage(&root.path, kept_until, ENTRY_CAP as u64)
        })
        .collect();
    let mut walker = DiskWalker::new();
    let mut usage = walker.look_capped(&seat, deadline, ENTRY_CAP);
    while usage.status == DiskStatus::Unconfirmed && Instant::now() < deadline {
        usage = walker.look_capped(&seat, deadline, ENTRY_CAP);
    }
    for counted in kept {
        usage.entries = usage.entries.saturating_add(counted.entries);
        usage.kept_entries = usage.kept_entries.saturating_add(counted.entries);
        usage.kept_charge = usage.kept_charge.saturating_add(counted.bytes);
        charge(
            &mut usage,
            KIND_KEPT_BUILDS,
            counted.allocated,
            counted.logical,
        );
        if counted.end != wefton_host_state::cargo_targets::KeptEnd::Complete {
            mark_partial(&mut usage, KIND_KEPT_BUILDS);
            usage.exact = false;
            if usage.status == DiskStatus::Complete {
                usage.status = DiskStatus::Partial;
            }
        }
    }
    usage
}
#[cfg(not(any(target_os = "linux", windows)))]
const ESTIMATE: &str = "entries are not counted on this system";
#[cfg(windows)]
const ESTIMATE: &str = "logical sizes are used on this system";
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Default)]
pub struct DiskWalker {
    #[cfg(unix)]
    last: Option<(Vec<DiskRoot>, DiskUsage)>,
}
#[cfg(not(target_os = "linux"))]
impl DiskWalker {
    pub fn new() -> Self {
        Self::default()
    }
    fn once(roots: &[DiskRoot], deadline: Instant, cap: usize) -> DiskUsage {
        if roots.len() > cap.min(ENTRY_CAP) || Instant::now() >= deadline {
            return DiskUsage {
                status: DiskStatus::Partial,
                exact: false,
                capped: true,
                note: "time or entry limit".into(),
                ..Default::default()
            };
        }
        let input: Vec<main_walker::DiskRoot> = roots
            .iter()
            .map(|root| main_walker::DiskRoot {
                kind: root.kind.clone(),
                path: root.path.clone(),
            })
            .collect();
        let got = main_walker::walk_capped(&input, deadline, cap);
        let mut by_kind = BTreeMap::new();
        for (kind, usage) in &got.by_kind {
            let one = KindUsage {
                allocated: usage.allocated,
                logical: usage.logical,
                partial: usage.partial,
            };
            by_kind.insert(kind.clone(), one);
        }
        let note = if got.status == main_walker::DiskStatus::Unconfirmed {
            "time or entry limit"
        } else if got.unreadable_entries > 0 {
            "unreadable"
        } else {
            ESTIMATE
        };
        DiskUsage {
            status: match got.status {
                main_walker::DiskStatus::Complete => DiskStatus::Complete,
                main_walker::DiskStatus::Partial => DiskStatus::Partial,
                main_walker::DiskStatus::Unconfirmed => DiskStatus::Partial,
            },
            total_allocated: got.total_allocated,
            total_logical: got.total_logical,
            entries: got.entries,
            kept_entries: 0,
            kept_charge: 0,
            by_kind,
            unreadable_entries: got.unreadable_entries,
            links_skipped: got.links_skipped,
            capped: got.capped,
            note: note.to_string(),
            exact: false,
        }
    }
    #[cfg(unix)]
    fn cached(&mut self, roots: &[DiskRoot], deadline: Instant) -> DiskUsage {
        let ordered = order_roots(roots);
        if self.last.as_ref().is_none_or(|(kept, _)| *kept != ordered) {
            self.last = Some((ordered, Self::once(roots, deadline, ENTRY_CAP)));
        }
        let (_, usage) = self.last.as_ref().expect("cached above");
        usage.clone()
    }
    pub fn look_capped(&mut self, roots: &[DiskRoot], deadline: Instant, cap: usize) -> DiskUsage {
        #[cfg(unix)]
        {
            let _ = cap;
            self.cached(roots, deadline)
        }
        #[cfg(not(unix))]
        Self::once(roots, deadline, cap)
    }
    /// One look over a [`DiskWatch`]: only the byte budget applies here.
    pub fn look_watch(&mut self, watch: &DiskWatch, deadline: Instant) -> DiskUsage {
        let mut usage = self.look_capped(&watch.roots, deadline, ENTRY_CAP);
        if watch.budget_bytes > 0 && usage.seat_allocated() >= watch.budget_bytes {
            if usage.note == ESTIMATE {
                usage.note = "byte limit".to_string();
            }
            (usage.status, usage.capped) = (DiskStatus::Partial, true);
        }
        usage
    }
}
/// Walk `roots` until `deadline` with the platform estimate.
#[cfg(not(target_os = "linux"))]
pub fn walk_roots(roots: &[DiskRoot], deadline: Instant) -> DiskUsage {
    DiskWalker::new().look_capped(roots, deadline, ENTRY_CAP)
}
/// Nameless-held blocks on `data_dev` under `roots`. Best effort.
#[cfg(target_os = "linux")]
pub fn held_open_usage(
    cgroup: &Path,
    data_dev: u64,
    roots: &[DiskRoot],
    deadline: Instant,
) -> HeldOpen {
    held_open_capped(cgroup, data_dev, roots, deadline, 65_536)
}
#[cfg(target_os = "linux")]
fn held_open_capped(
    cgroup: &Path,
    data_dev: u64,
    roots: &[DiskRoot],
    deadline: Instant,
    fd_limit: usize,
) -> HeldOpen {
    use rustix::fs::{Dir, Mode, OFlags, open, openat};
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::MetadataExt;
    const MAX_PROCS_BYTES: usize = 512 * 1024;
    let mut sum = HeldOpen {
        partial: true,
        ..Default::default()
    };
    if Instant::now() >= deadline {
        return sum;
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let Ok(file) = open(cgroup.join("cgroup.procs"), flags, Mode::empty()) else {
        return sum;
    };
    let file = std::fs::File::from(file);
    let mut procs = Vec::new();
    if !file.metadata().is_ok_and(|meta| meta.is_file())
        || file
            .take(MAX_PROCS_BYTES as u64 + 1)
            .read_to_end(&mut procs)
            .is_err()
    {
        return sum;
    }
    sum.partial = procs.len() > MAX_PROCS_BYTES;
    procs.truncate(MAX_PROCS_BYTES);
    let mut seen = HashSet::new();
    let mut fds_seen = 0;
    for line in procs.split_inclusive(|byte| *byte == b'\n') {
        if Instant::now() >= deadline {
            sum.partial = true;
            break;
        }
        // Never interpret a PID prefix at the byte bound as a different task.
        let Some(pid) = line
            .strip_suffix(b"\n")
            .and_then(|word| std::str::from_utf8(word).ok())
            .and_then(|word| word.parse::<u32>().ok())
            .filter(|pid| *pid > 1)
        else {
            sum.partial = true;
            continue;
        };
        let Ok(dir) = open(
            format!("/proc/{pid}/fd"),
            flags | OFlags::DIRECTORY,
            Mode::empty(),
        ) else {
            // A pid that vanished mid-scan holds nothing: only a live
            // but unreadable process makes the count uncertain.
            if Path::new(&format!("/proc/{pid}")).exists() {
                sum.partial = true;
            }
            continue;
        };
        let Ok(entries) = Dir::read_from(&dir) else {
            sum.partial = true;
            continue;
        };
        for entry in entries {
            if Instant::now() >= deadline {
                sum.partial = true;
                return sum;
            }
            let Ok(entry) = entry else {
                sum.partial = true;
                break;
            };
            if matches!(entry.file_name().to_bytes(), b"." | b"..") {
                continue;
            }
            if fds_seen >= fd_limit {
                sum.partial = true;
                return sum;
            }
            fds_seen += 1;
            let Ok(file) = openat(
                &dir,
                entry.file_name(),
                OFlags::PATH | OFlags::CLOEXEC,
                Mode::empty(),
            ) else {
                sum.partial = true;
                continue;
            };
            let file = std::fs::File::from(file);
            let Ok(meta) = file.metadata() else {
                sum.partial = true;
                continue;
            };
            if !meta.file_type().is_file()
                || meta.nlink() != 0
                || meta.dev() != data_dev
                || seen.contains(&(meta.dev(), meta.ino()))
            {
                continue;
            }
            let Ok(target) = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
            else {
                sum.partial = true;
                continue;
            };
            if let Some(kept) = fd_budget(&target, roots) {
                seen.insert((meta.dev(), meta.ino()));
                let sum = if kept { &mut sum.kept } else { &mut sum.seat };
                *sum = sum.saturating_add(meta.blocks().saturating_mul(512));
            }
        }
    }
    sum
}
#[cfg(target_os = "linux")]
fn fd_budget(target: &Path, roots: &[DiskRoot]) -> Option<bool> {
    use std::os::unix::ffi::OsStrExt as _;
    let bytes = target.as_os_str().as_bytes();
    let path = bytes.strip_suffix(b" (deleted)").unwrap_or(bytes);
    let path = Path::new(std::ffi::OsStr::from_bytes(path));
    if roots.iter().any(|root| {
        root.is_kept_build()
            && (path.starts_with(&root.path) || path.starts_with(GUEST_KEPT_BUILDS))
    }) {
        Some(true)
    } else {
        roots
            .iter()
            .any(|root| !root.is_kept_build() && path.starts_with(&root.path))
            .then_some(false)
    }
}
/// Mirrors isolation-backends `linux_rust_toolchain::CARGO_TARGET`.
#[cfg(target_os = "linux")]
const GUEST_KEPT_BUILDS: &str = "/tmp/wefton-cargo/target";
#[derive(Default)]
pub struct HeldOpen {
    pub seat: u64,
    pub kept: u64,
    /// The scan missed descriptors. Both counts are lower bounds.
    pub partial: bool,
}
#[cfg(not(target_os = "linux"))]
pub fn held_open_usage(_: &Path, _: u64, _: &[DiskRoot], _: Instant) -> HeldOpen {
    HeldOpen::default()
}
/// Combined lower bound only. Use held_open_usage for completeness.
pub fn held_open_bytes(cgroup: &Path, data_dev: u64, roots: &[DiskRoot], deadline: Instant) -> u64 {
    let held = held_open_usage(cgroup, data_dev, roots, deadline);
    held.seat.saturating_add(held.kept)
}
#[cfg(unix)]
pub fn data_device(dir: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir).ok().map(|meta| meta.dev())
}
#[cfg(not(unix))]
pub fn data_device(_dir: &Path) -> Option<u64> {
    None
}
#[cfg(target_os = "linux")]
pub fn disk_free_bytes(dir: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    Some(stat.f_frsize.saturating_mul(stat.f_bavail))
}
#[cfg(not(target_os = "linux"))]
pub fn disk_free_bytes(_dir: &Path) -> Option<u64> {
    None
}
pub struct MeasuredSpace {
    pub walk: DiskUsage,
    pub held_open: u64,
    pub held_open_partial: bool,
    pub total: u64,
    pub partial: bool,
}
#[derive(Debug, Clone)]
struct SpaceLook {
    prev: Option<u64>,
    total: u64,
    partial: bool,
    cgroup: String,
    at: Instant,
}
static SPACE_LOOKS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, SpaceLook>>> =
    std::sync::OnceLock::new();
fn space_look_map() -> &'static std::sync::Mutex<HashMap<String, SpaceLook>> {
    SPACE_LOOKS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}
pub fn note_space_look(space_id: &str, total: u64, partial: bool, cgroup: &str) {
    if space_id.is_empty() || space_id.len() > 128 {
        return;
    }
    if let Ok(mut map) = space_look_map().lock() {
        let old = map.get(space_id);
        let look = SpaceLook {
            prev: old.map(|look| look.total),
            total,
            partial,
            cgroup: (cgroup.len() <= 512)
                .then(|| cgroup.to_string())
                .or_else(|| old.map(|look| look.cgroup.clone()))
                .unwrap_or_default(),
            at: Instant::now(),
        };
        map.insert(space_id.to_string(), look);
    }
}
// Launch-time reconciliation has a seat-only history. It cannot reset
// a running watch's baseline, which also includes the kept build folder.
static SEAT_LOOKS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, u64>>> =
    std::sync::OnceLock::new();

pub fn note_look_total(space_id: &str, total: u64) {
    if !space_id.is_empty()
        && space_id.len() <= 128
        && let Ok(mut map) = SEAT_LOOKS.get_or_init(Default::default).lock()
    {
        map.insert(space_id.to_string(), total);
    }
}

pub fn last_look_total(space_id: &str) -> Option<u64> {
    SEAT_LOOKS.get()?.lock().ok()?.get(space_id).copied()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorCandidate {
    pub space_id: String,
    pub growth: Option<u64>,
    pub partial: bool,
}
pub const FLOOR_LOOK_STALE: Duration = Duration::from_secs(180);
pub const FLOOR_MIN_GROWTH_BYTES: u64 = 256 * 1024 * 1024;
/// Mirrors policy-rules `policy_limits::DISK_FLOOR_BYTES`.
#[cfg(target_os = "linux")]
pub(crate) const FLOOR_FREE_BYTES: u64 = 1024 * 1024 * 1024;
/// Fresh floor candidates: young looks whose scope still holds processes.
pub fn floor_candidates() -> Vec<FloorCandidate> {
    let now = Instant::now();
    let Ok(map) = space_look_map().lock() else {
        return Vec::new();
    };
    let mut out: Vec<FloorCandidate> = map
        .iter()
        .filter(|(_, look)| {
            now.duration_since(look.at) <= FLOOR_LOOK_STALE
                && !look.cgroup.is_empty()
                && !crate::space_observe::cgroup_procs_empty(Path::new(&look.cgroup))
        })
        .map(|(space_id, look)| FloorCandidate {
            space_id: space_id.clone(),
            growth: look.prev.map(|prev| look.total.saturating_sub(prev)),
            partial: look.partial,
        })
        .collect();
    out.sort_by(|left, right| left.space_id.cmp(&right.space_id));
    out
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FloorDecision {
    Clear,
    Stop {
        space_id: String,
        growth: Option<u64>,
    },
    Wait {
        reason: String,
    },
}
pub fn decide_floor(free: u64, floor: u64, candidates: &[FloorCandidate]) -> FloorDecision {
    if free >= floor {
        return FloorDecision::Clear;
    }
    let best = candidates
        .iter()
        .map(|c| (c, c.growth.unwrap_or(0)))
        .filter(|(_, growth)| *growth >= FLOOR_MIN_GROWTH_BYTES)
        .min_by_key(|(_, growth)| std::cmp::Reverse(*growth));
    if let Some((victim, growth)) = best {
        let id = victim.space_id.clone();
        return FloorDecision::Stop {
            space_id: id,
            growth: Some(growth),
        };
    }
    let mut partials = candidates.iter().filter(|c| c.partial);
    if let (Some(only), None) = (partials.next(), partials.next()) {
        let id = only.space_id.clone();
        return FloorDecision::Stop {
            space_id: id,
            growth: None,
        };
    }
    FloorDecision::Wait { reason: "data disk free space is below the floor, and no space grew enough to be the filler, so new launches wait; free space on the data disk and retry / 資料磁碟可用空間已低於下限，且沒有空間增長到足以判定為填充者，因此新的啟動等待；請釋放資料磁碟空間後重試".to_string() }
}
#[rustfmt::skip]
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn floor_free_bytes_match_policy_rules() {
        assert_eq!(
            FLOOR_FREE_BYTES,
            wefton_policy_rules::policy_limits::DISK_FLOOR_BYTES
        );
    }

    fn root(kind: &str, path: &Path) -> DiskRoot {
        DiskRoot {
            kind: kind.to_string(),
            path: path.to_path_buf(),
        }
    }

    fn open_deadline() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn held_open_bounds_preserve_uncertainty_and_count_deleted_blocks_once() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().canonicalize().unwrap();
        let roots = [root(KIND_WORK, &path)];
        let dev = data_device(&path).unwrap();
        let procs = path.join("cgroup.procs");
        let scan = || held_open_usage(&path, dev, &roots, open_deadline());
        assert!(scan().partial);
        std::fs::write(&procs, "").unwrap();
        assert!(!scan().partial);
        assert!(held_open_usage(&path, dev, &roots, Instant::now()).partial);
        let pid = std::process::id();
        std::fs::write(&procs, format!("{pid}")).unwrap();
        assert!(scan().partial);
        std::fs::write(&procs, format!("{pid}\n")).unwrap();
        assert!(held_open_capped(&path, dev, &roots, open_deadline(), 0).partial);
        let deleted = path.join("deleted");
        std::fs::write(&deleted, vec![1; 8192]).unwrap();
        let file = std::fs::File::open(&deleted).unwrap();
        let _another = file.try_clone().unwrap();
        std::fs::remove_file(deleted).unwrap();
        std::fs::write(&procs, format!("{pid}\n{pid}\n4294967295\n")).unwrap();
        let held = scan();
        use std::os::unix::fs::MetadataExt;
        assert!(!held.partial, "a pid that is gone holds nothing");
        assert!(held.seat > 0);
        assert_eq!(held.seat, file.metadata().unwrap().blocks() * 512);
    }

    #[test]
    fn kept_disk_watch_bytes_and_entries_stay_outside_the_seat_budget() {
        let fixture = tempfile::tempdir().unwrap();
        let work = fixture.path().join("work");
        let cache = fixture.path().join("cache");
        std::fs::create_dir(&work).unwrap();
        std::fs::create_dir(&cache).unwrap();
        std::fs::write(cache.join("artifact"), vec![0; 256 * 1024]).unwrap();
        for n in 0..20 {
            std::fs::File::create(cache.join(format!("entry-{n}"))).unwrap();
        }
        let roots = [
            DiskRoot { kind: KIND_WORK.into(), path: work },
            DiskRoot { kind: KIND_KEPT_BUILDS.into(), path: cache },
        ];
        let disk = DiskWalker::new().look_watch(&watched(&roots, 128 * 1024, 10), Instant::now() + Duration::from_secs(3));
        assert!(disk.exact, "{disk:?}");
        assert_eq!(disk.seat_entries(), 1);
        assert_eq!(disk.kept_entries, 22);
        assert!(disk.kept_charge >= 256 * 1024);
        assert!(disk.total_allocated > 128 * 1024);
        assert!(disk.seat_allocated() < 128 * 1024);
    }

    #[test]
    fn kept_cache_growth_uses_one_complete_start() {
        use wefton_execution_ports::process::LimitResource;
        use wefton_host_state::cargo_targets::{KeptEnd, KeptUsage};
        let data = tempfile::tempdir().unwrap();
        let mut budget = KeptBuildBudget::new(wefton_state_ports::filesystem::CargoCacheSettings {
            project_bytes: Some(20),
            project_entries: Some(5),
            ..Default::default()
        });
        let mut observe = |bytes, entries, end| {
            let usage = KeptUsage { bytes, entries, end, ..Default::default() };
            budget.stop(usage, KeptEnd::Complete, 0, data.path(), open_deadline())
                .map(|stop| stop.resource)
        };
        assert_eq!(observe(20, 2, KeptEnd::OutOfTime), None);
        assert_eq!(observe(200, 20, KeptEnd::Complete), None);
        assert_eq!(observe(100, 10, KeptEnd::Complete), None);
        assert_eq!(observe(201, 21, KeptEnd::Complete), None);
        assert_eq!(observe(230, 24, KeptEnd::OutOfTime), Some(LimitResource::KeptBuilds));
        assert_eq!(observe(200, 26, KeptEnd::Complete), Some(LimitResource::KeptBuildEntries));
    }

    fn watched(roots: &[DiskRoot], budget: u64, limit: u64) -> DiskWatch {
        DiskWatch { roots: roots.to_vec(), budget_bytes: budget, entries_limit: limit, ..DiskWatch::default() }
    }

    #[test]
    fn kinds_sum_to_total() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        let cache = temp.path().join("cache");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(work.join("a"), vec![1u8; 1000]).unwrap();
        std::fs::write(cache.join("b"), vec![2u8; 2000]).unwrap();
        let usage = walk_roots(
            &[root(KIND_WORK, &work), root(KIND_CACHE, &cache)],
            open_deadline(),
        );
        assert_eq!(usage.status, DiskStatus::Complete);
        assert!(usage.exact, "{usage:?}");
        let kinds_alloc: u64 = usage.by_kind.values().map(|k| k.allocated).sum();
        let kinds_logic: u64 = usage.by_kind.values().map(|k| k.logical).sum();
        assert_eq!(kinds_alloc, usage.total_allocated);
        assert_eq!(kinds_logic, usage.total_logical);
        assert_eq!(kinds_logic, 3000);
        assert_eq!(usage.entries, 4);
    }

    #[test]
    fn links_are_never_followed_and_never_stop_the_space() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("real"), vec![3u8; 512]).unwrap();
        symlink(work.join("real"), work.join("file-link")).unwrap();
        symlink(&work, work.join("dir-loop")).unwrap();
        symlink("/nonexistent-wefton-target", work.join("dangling")).unwrap();
        let usage = walk_roots(&[root(KIND_WORK, &work)], open_deadline());
        assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
        assert!(usage.exact, "{usage:?}");
        assert_eq!(usage.links_skipped, 3, "{usage:?}");
        assert_eq!(usage.total_logical, 512);
    }

    #[test]
    fn unreadable_entries_mark_partial_never_zero() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        let locked = work.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(work.join("open.txt"), vec![1u8; 64]).unwrap();
        std::fs::write(locked.join("secret.txt"), vec![2u8; 64]).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let locked_readable = std::fs::read_dir(&locked).is_ok();
        let usage = walk_roots(&[root(KIND_WORK, &work)], open_deadline());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        // As root the lock opens anyway: then the walk is exact.
        let want = if locked_readable { DiskStatus::Complete } else { DiskStatus::Partial };
        assert_eq!(usage.status, want, "{usage:?}");
        assert_eq!(usage.exact, locked_readable, "{usage:?}");
        if !locked_readable {
            assert_eq!(usage.note, "unreadable", "{usage:?}");
            assert!(usage.unreadable_entries > 0, "{usage:?}");
            assert!(usage.by_kind[KIND_WORK].partial, "{usage:?}");
            assert!(usage.total_allocated > 0, "{usage:?}");
        }
    }

    #[test]
    fn nested_roots_walk_the_child_subtree_once() {
        for (relative, yields) in [("cache", 1), ("sub/cache", 2)] {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let cache = home.join(relative);
            std::fs::create_dir_all(&cache).unwrap();
            std::fs::write(home.join("top.bin"), vec![1u8; 1024]).unwrap();
            symlink("/nonexistent-wefton-target", cache.join("link")).unwrap();
            let usage = walk_roots(
                &[root(KIND_WORK, &home), root(KIND_CACHE, &cache)],
                open_deadline(),
            );
            assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
            assert!(usage.exact, "{usage:?}");
            assert_eq!(usage.links_skipped, 1, "{usage:?}");
            let single = walk_roots(&[root(KIND_WORK, &home)], open_deadline());
            assert_eq!(single.entries, usage.entries);
            let watch = watched(&[root(KIND_WORK, &home), root(KIND_CACHE, &cache)], 0, single.entries + 1);
            let observed = DiskWalker::new().look_watch(&watch, open_deadline());
            assert_eq!(observed, usage);
            let mut walker = DiskWalker::new();
            for _ in 0..yields {
                let part = walker.look_capped(&watch.roots, open_deadline(), 1);
                assert_eq!(part.status, DiskStatus::Unconfirmed);
            }
            let done = walker.look_capped(&watch.roots, open_deadline(), 1);
            assert!(done.exact);
            assert_eq!(done.entries, single.entries);
            assert_eq!(single.total_allocated, usage.total_allocated);
            assert_eq!(single.total_logical, usage.total_logical);
            assert_eq!(single.links_skipped, usage.links_skipped);
            assert_eq!(single.unreadable_entries, usage.unreadable_entries);
        }
    }

    #[test]
    fn sparse_hard_links_across_looks_charge_one_allocation() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path();
        let sub = work.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let file = std::fs::File::create(work.join("sparse")).unwrap();
        file.set_len(8 * 1024 * 1024).unwrap();
        std::fs::hard_link(work.join("sparse"), sub.join("second")).unwrap();
        let roots = [root(KIND_WORK, work)];
        let once = walk_roots(&roots, open_deadline());
        let mut walker = DiskWalker::new();
        let first = walker.look_capped(&roots, open_deadline(), 1);
        assert_eq!(first.status, DiskStatus::Unconfirmed);
        let done = walker.look_capped(&roots, open_deadline(), 1);
        assert_eq!(done.status, DiskStatus::Complete);
        assert!(done.exact);
        assert_eq!(done.entries, 4);
        assert_eq!(done.total_logical, 8 * 1024 * 1024);
        let blocks = file.metadata().unwrap().blocks()
            + sub.metadata().unwrap().blocks() + work.metadata().unwrap().blocks();
        assert_eq!(done.total_allocated, blocks * 512);
        assert_eq!(done, once);
    }

    #[test]
    fn deadline_marks_unconfirmed_with_no_number() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("a"), vec![1u8; 64]).unwrap();
        let usage = walk_roots(&[root(KIND_WORK, &work)], Instant::now());
        assert_eq!(usage.status, DiskStatus::Unconfirmed);
        assert!(!usage.exact, "{usage:?}");
        assert_eq!(usage.total_allocated, 0);
        assert!(usage.by_kind.is_empty());
        assert!(usage.capped);
        assert_eq!(usage.entries, 0);
    }

    #[test]
    fn deeper_than_256_levels_counts_as_too_deep() {
        let temp = tempfile::tempdir().unwrap();
        let mut dir = temp.path().to_path_buf();
        for level in 0..300 {
            dir = dir.join(format!("d{level}"));
            std::fs::create_dir(&dir).unwrap();
        }
        std::fs::write(dir.join("leaf"), [1u8; 16]).unwrap();
        let usage = walk_roots(&[root(KIND_WORK, temp.path())], open_deadline());
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert!(!usage.exact, "{usage:?}");
        assert_eq!(usage.note, "too deep", "{usage:?}");
        assert!(usage.unreadable_entries > 0, "{usage:?}");
        assert_eq!(usage.entries, 258, "{usage:?}");
    }

    fn fake(ino: u64, dir: bool, allocated: u64, size: u64) -> FileStat {
        FileStat {
            dev: 7,
            ino,
            is_dir: dir,
            is_link: false,
            nlink: u64::from(dir) + 1,
            allocated,
            size,
        }
    }

    /// One fake folder tree: the struct plus its reader, sharing the one
    /// scan signature. Every name the body touches comes from the call
    /// side, so the body resolves them.
    macro_rules! fake_reader {
        ($name:ident, $root:ident, $chain:ident, $counted:ident, $visit:ident, $body:block) => {
            #[derive(Default)]
            struct $name;
            impl FolderReader for $name {
                fn scan_folder(
                    $root: &Path,
                    $chain: &[OsString],
                    _want: Option<(u64, u64)>,
                    _deadline: Instant,
                    $counted: &mut HashSet<(u64, u64)>,
                    $visit: &mut dyn FnMut(u64, &OsStr, &FileStat) -> bool,
                ) -> (FolderEnd, Option<FileStat>) {
                    $body
                }
            }
        };
    }

    fake_reader!(ManyLinkedFiles, _root, _chain, counted, visit, {
        let this = fake(1, true, 512, 0);
        counted.insert((this.dev, this.ino));
        for index in 0..=ENTRY_CAP {
            let mut stat = fake(2 + index as u64, false, 512, 64);
            stat.nlink = 2;
            if !visit(7, OsStr::new("file"), &stat) {
                break;
            }
        }
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn too_many_link_identities_give_a_bounded_lower_estimate() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<ManyLinkedFiles>::default();
        let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(usage.status, DiskStatus::Partial);
        assert!(!usage.exact);
        assert_eq!(usage.entries, ENTRY_CAP as u64 + 2);
        assert_eq!(usage.total_logical, ENTRY_CAP as u64 * 64);
        assert_eq!(usage.note, "too many hard links");
        assert!(usage.capped && usage.by_kind[KIND_WORK].partial);
        assert_eq!(walker.seen_linked.capacity(), 0);
        assert_eq!(walker.counted.capacity(), 0);
        assert_eq!(walker.pending.capacity(), 0);
    }

    // A root with one folder more than fits the pending list.
    fake_reader!(FakeMany, _root, chain, counted, visit, {
        let this = fake(1, true, 512, 0);
        if !counted.insert((this.dev, this.ino)) {
            return (FolderEnd::Read, None);
        }
        if chain.is_empty() {
            for index in 0..=ENTRY_CAP {
                let name = OsString::from(format!("d{index}"));
                let stat = fake(1000 + index as u64, true, 512, 0);
                if !visit(7, &name, &stat) {
                    return (FolderEnd::Read, Some(this));
                }
            }
        }
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn more_folders_than_fit_count_as_a_lower_bound() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeMany>::default();
        let mut looks = 0;
        let usage = loop {
            looks += 1;
            assert!(looks < 100, "the pass must end");
            let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
            if usage.status != DiskStatus::Unconfirmed {
                break usage;
            }
        };
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert!(!usage.exact, "{usage:?}");
        assert_eq!(usage.note, "too many folders", "{usage:?}");
        assert!(usage.unreadable_entries > 0, "{usage:?}");
    }

    fake_reader!(FakeInterrupted, _root, _chain, _counted, visit, {
        visit(7, OsStr::new("first"), &fake(2, false, 512, 64));
        UNREADABLE
    });

    #[test]
    fn error_inside_a_folder_preserves_the_lower_bound() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeInterrupted>::default();
        let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(usage.status, DiskStatus::Partial);
        assert_eq!(usage.note, "unreadable");
        assert_eq!((usage.entries, usage.total_logical), (1, 64));
        assert!(usage.by_kind[KIND_WORK].partial);
    }

    fake_reader!(FakeLinks, _root, _chain, _counted, visit, {
        for index in 0..=ENTRY_CAP {
            let stat = FileStat { nlink: 2, ..fake(100 + index as u64, false, 512, 64) };
            if !visit(7, OsStr::new("linked"), &stat) {
                break;
            }
        }
        (FolderEnd::Read, Some(fake(1, true, 512, 0)))
    });

    #[test]
    fn excess_hard_links_keep_the_entry_count_and_bound_the_bytes() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeLinks>::default();
        let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert_eq!(usage.note, "too many hard links");
        assert!(!usage.exact);
        assert_eq!(usage.entries, ENTRY_CAP as u64 + 2);
        assert_eq!(usage.total_logical, ENTRY_CAP as u64 * 64);
        assert_eq!(walker.seen_linked.capacity(), 0);
        assert_eq!(walker.pending.capacity(), 0);
    }

    #[test]
    fn sparse_hard_links_across_looks_charge_blocks_once() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path();
        let sub = top.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let file = std::fs::File::create(top.join("sparse")).unwrap();
        file.set_len(16 * 1024 * 1024).unwrap();
        std::fs::hard_link(top.join("sparse"), sub.join("second")).unwrap();
        let roots = [root(KIND_WORK, top)];
        let once = walk_roots(&roots, open_deadline());
        let mut walker = DiskWalker::new();
        let first = walker.look_capped(&roots, open_deadline(), 1);
        assert_eq!(first.status, DiskStatus::Unconfirmed);
        let done = walker.look_capped(&roots, open_deadline(), 1);
        assert_eq!(done.status, DiskStatus::Complete);
        assert_eq!(done.entries, 4);
        assert_eq!(done.total_logical, file.metadata().unwrap().len());
        let blocks = file.metadata().unwrap().blocks() + top.metadata().unwrap().blocks()
            + sub.metadata().unwrap().blocks();
        assert_eq!(done.total_allocated, blocks * 512);
        assert_eq!(done.total_allocated, once.total_allocated);
        assert_eq!(done.total_logical, once.total_logical);
        assert_eq!(done.entries, once.entries);
        assert_eq!(walker.seen_linked.capacity(), 0);
    }

    /// A folder on another device is never entered; its marker stays uncounted.
    static FOREIGN_SCANNED: AtomicBool = AtomicBool::new(false);

    fake_reader!(FakeForeign, _root, chain, counted, visit, {
        if !chain.is_empty() {
            FOREIGN_SCANNED.store(true, Ordering::SeqCst);
            return (FolderEnd::Read, Some(fake(50, true, 512, 0)));
        }
        let this = fake(1, true, 512, 0);
        if !counted.insert((this.dev, this.ino)) {
            return (FolderEnd::Read, None);
        }
        let other = FileStat {
            dev: 9,
            ..fake(50, true, 512, 0)
        };
        visit(7, std::ffi::OsStr::new("other"), &other);
        visit(7, std::ffi::OsStr::new("local"), &fake(51, false, 512, 64));
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn other_devices_are_read_but_never_entered() {
        FOREIGN_SCANNED.store(false, Ordering::SeqCst);
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeForeign>::default();
        let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert!(!usage.exact, "{usage:?}");
        assert!(
            !FOREIGN_SCANNED.load(Ordering::SeqCst),
            "the foreign folder was entered: {usage:?}"
        );
        assert_eq!(usage.unreadable_entries, 1, "{usage:?}");
        assert_eq!(usage.total_logical, 64, "{usage:?}");
    }

    /// A limit stops the look with what it has; the answer is not exact.
    #[test]
    fn r9_repro_limit_stop_is_not_exact() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        for index in 0..10 {
            std::fs::write(work.join(format!("f{index}")), vec![1u8; 1024]).unwrap();
        }
        let roots = [root(KIND_WORK, &work)];
        let watch = watched(&roots, 0, 5);
        let usage = DiskWalker::new().look_watch(&watch, open_deadline());
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert!(!usage.exact, "{usage:?}");
        assert_eq!(usage.note, "entry limit", "{usage:?}");
        assert_eq!(usage.entries, 6, "{usage:?}");
        assert!(usage.total_allocated > 0, "{usage:?}");
        let full = walk_roots(&roots, open_deadline());
        assert!(full.exact, "{full:?}");
        let watch = watched(&roots, full.total_allocated, 0);
        let usage = DiskWalker::new().look_watch(&watch, open_deadline());
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert!(!usage.exact, "{usage:?}");
        assert_eq!(usage.note, "byte limit", "{usage:?}");
        assert_eq!(usage.total_allocated, full.total_allocated, "{usage:?}");
    }

    /// Limits are arguments of one look; a later look counts the whole tree.
    #[test]
    fn r9_repro_limits_do_not_leak_across_looks() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        for index in 0..10 {
            std::fs::write(work.join(format!("f{index}")), vec![1u8; 1024]).unwrap();
        }
        let roots = [root(KIND_WORK, &work)];
        let watch = watched(&roots, 0, 5);
        let mut walker = DiskWalker::new();
        let first = walker.look_watch(&watch, open_deadline());
        assert_eq!(first.entries, 6, "{first:?}");
        let fresh = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(fresh.status, DiskStatus::Complete, "{fresh:?}");
        assert!(fresh.exact, "{fresh:?}");
        assert_eq!(fresh.entries, 11, "{fresh:?}");
    }

    // A child of the root's own identity is skipped, never rolled back.
    fake_reader!(FakeSelfBind, _root, chain, counted, visit, {
        let this = fake(1, true, 512, 0);
        if !counted.insert((this.dev, this.ino)) {
            return (FolderEnd::Read, None);
        }
        if chain.is_empty() {
            visit(7, std::ffi::OsStr::new("file"), &fake(2, false, 512, 64));
            visit(7, std::ffi::OsStr::new("self"), &fake(1, true, 512, 0));
        }
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn r9_repro_self_bind_is_skipped_not_zeroed() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeSelfBind>::default();
        let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
        assert!(usage.exact, "{usage:?}");
        assert!(usage.note.is_empty(), "{usage:?}");
        assert_eq!(usage.entries, 3, "{usage:?}");
        assert_eq!(usage.total_allocated, 1024, "{usage:?}");
        assert_eq!(usage.total_logical, 64, "{usage:?}");
    }

    // A descent that always expires closes as "time" after three looks.
    fake_reader!(FakeExpiredChild, _root, chain, counted, visit, {
        if !chain.is_empty() {
            return EXPIRED;
        }
        let this = fake(1, true, 512, 0);
        if !counted.insert((this.dev, this.ino)) {
            return (FolderEnd::Read, None);
        }
        visit(7, std::ffi::OsStr::new("file"), &fake(2, false, 512, 64));
        visit(7, std::ffi::OsStr::new("child"), &fake(3, true, 512, 0));
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn r9_repro_expired_folder_closes_as_time() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeExpiredChild>::default();
        let mut looks = 0;
        let usage = loop {
            looks += 1;
            assert!(looks < 10, "the expired descent must not livelock");
            let usage = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
            if usage.status != DiskStatus::Unconfirmed {
                break usage;
            }
        };
        assert_eq!(looks, 4, "three unfinished looks, then the pass ends");
        assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
        assert!(!usage.exact, "{usage:?}");
        assert_eq!(usage.note, "time", "{usage:?}");
        assert_eq!(usage.entries, 3, "{usage:?}");
        assert_eq!(usage.total_allocated, 1024, "{usage:?}");
        assert_eq!(usage.total_logical, 64, "{usage:?}");
    }

    // A folder that never fits in one look: every attempt reads it from the start.
    fake_reader!(FakeSlowFolder, _root, _chain, counted, visit, {
        let this = fake(1, true, 512, 0);
        counted.insert((this.dev, this.ino));
        for index in 0..512 {
            if index == 511 {
                std::thread::sleep(Duration::from_millis(50));
            }
            let name = OsString::from(format!("f{index}"));
            let stat = fake(100 + index as u64, false, 512, 64);
            if !visit(7, &name, &stat) {
                break;
            }
        }
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn resumed_folder_is_counted_once() {
        let roots = [root(KIND_WORK, Path::new("/fake"))];
        let mut walker = DiskWalker::<FakeSlowFolder>::default();
        let mut looks = 0;
        let usage = loop {
            looks += 1;
            assert!(looks < 10, "the folder must close");
            let deadline = Instant::now() + Duration::from_millis(10);
            let usage = walker.look_capped(&roots, deadline, ENTRY_CAP);
            assert!(usage.entries <= 512, "counted twice: {usage:?}");
            if usage.status != DiskStatus::Unconfirmed {
                break usage;
            }
        };
        assert_eq!(usage.note, "time", "{usage:?}");
        assert_eq!(usage.entries, 512, "{usage:?}");
        assert_eq!(usage.total_logical, 512 * 64, "{usage:?}");
    }

    /// A root whose device changes ends the walk, not exact.
    static ROOT_SWAP_SCANS: AtomicUsize = AtomicUsize::new(0);
    static ROOT_SWAP_SECOND: AtomicBool = AtomicBool::new(false);

    fake_reader!(FakeRootSwap, root, _chain, counted, visit, {
        if root.as_os_str() == "/fake-b" {
            ROOT_SWAP_SECOND.store(true, Ordering::SeqCst);
            return (FolderEnd::Read, Some(fake(2, true, 512, 0)));
        }
        if ROOT_SWAP_SCANS.fetch_add(1, Ordering::SeqCst) > 0 {
            let base = fake(1, true, 512, 0);
            let moved = FileStat { dev: 9, ..base };
            return (FolderEnd::Unreadable, Some(moved));
        }
        let this = fake(1, true, 512, 0);
        counted.insert((this.dev, this.ino));
        for index in 0..511 {
            let name = OsString::from(format!("f{index}"));
            let stat = fake(100 + index as u64, false, 512, 64);
            if !visit(7, &name, &stat) {
                return (FolderEnd::Read, Some(this));
            }
        }
        // Sleep past the look's short deadline: entry 512 then ends
        // the look mid-folder, deterministically, on any host.
        std::thread::sleep(Duration::from_millis(50));
        let stat = fake(700, false, 512, 64);
        visit(7, std::ffi::OsStr::new("f511"), &stat);
        (FolderEnd::Read, Some(this))
    });

    #[test]
    fn r9_repro_root_device_change_ends_the_walk() {
        ROOT_SWAP_SCANS.store(0, Ordering::SeqCst);
        ROOT_SWAP_SECOND.store(false, Ordering::SeqCst);
        let roots =
            [root("a", Path::new("/fake-a")), root("z", Path::new("/fake-b"))];
        let mut walker = DiskWalker::<FakeRootSwap>::default();
        let first = walker.look_capped(
            &roots,
            Instant::now() + Duration::from_millis(10),
            ENTRY_CAP,
        );
        assert_eq!(first.status, DiskStatus::Unconfirmed, "{first:?}");
        assert_eq!(first.note, "time", "{first:?}");
        let done = walker.look_capped(&roots, open_deadline(), ENTRY_CAP);
        assert_eq!(done.status, DiskStatus::Partial, "{done:?}");
        assert!(!done.exact, "{done:?}");
        assert!(done.unreadable_entries > 0, "{done:?}");
        assert!(
            !ROOT_SWAP_SECOND.load(Ordering::SeqCst),
            "the walk ends at the changed root: {done:?}"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod kept_walk_tests {
    use super::*;
    use wefton_execution_ports::process::LimitResource;
    use wefton_host_state::cargo_targets::{KeptEnd, KeptWalk};

    /// Nothing changes on disk: a deep branch an earlier turn left is found
    /// on a later look of the first count, and the turn goes on. The same
    /// branch made after the first count stops it.
    #[test]
    fn depth_found_before_the_first_count_ends_is_inherited() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("target");
        let deep = (0..130).fold(target.clone(), |path, _| path.join("d"));
        let look = |walk: &mut KeptWalk, budget: &mut KeptBuildBudget, entries| {
            let until = Instant::now() + Duration::from_secs(5);
            let usage = walk.look(&target, until, entries);
            budget.stop(usage, walk.obstruction(), 0, base.path(), until)
        };
        std::fs::create_dir_all(&deep).unwrap();
        let mut budget = KeptBuildBudget::new(Default::default());
        let mut walk = KeptWalk::default();
        for nth in 0..4 {
            assert!(look(&mut walk, &mut budget, 50).is_none(), "look {nth}");
        }

        std::fs::remove_dir_all(target.join("d")).unwrap();
        let mut budget = KeptBuildBudget::new(Default::default());
        let mut walk = KeptWalk::default();
        assert!(look(&mut walk, &mut budget, 10_000).is_none());
        std::fs::create_dir_all(&deep).unwrap();
        let stop = (0..4).find_map(|_| look(&mut walk, &mut budget, 10_000));
        assert_eq!(
            stop.expect("the turn made it too deep").resource,
            wefton_execution_ports::process::LimitResource::KeptBuildDepth
        );
    }

    #[test]
    fn diskfair_kept_walk_resumes_inside_one_folder_over_three_looks() {
        let data = tempfile::tempdir().unwrap();
        for index in 0..5 {
            std::fs::write(data.path().join(index.to_string()), b"entry").unwrap();
        }
        let until = Instant::now() + Duration::from_secs(5);
        let mut walk = KeptWalk::default();
        let mut budget = KeptBuildBudget::new(Default::default());
        for (entries, end) in [
            (3, KeptEnd::OutOfTime),
            (5, KeptEnd::OutOfTime),
            (6, KeptEnd::Complete),
        ] {
            let usage = walk.look(data.path(), until, 2);
            assert_eq!((usage.entries, usage.end), (entries, end));
            assert!(
                budget
                    .stop(usage, walk.obstruction(), 0, data.path(), until)
                    .is_none()
            );
            assert_eq!(
                budget.start,
                (end == KeptEnd::Complete).then_some((usage.bytes, entries))
            );
        }
    }

    #[test]
    fn diskfair_kept_watch_caps_the_reachable_part_around_a_mount() {
        use wefton_host_state::cargo_targets::{KeptAccess, KeptUsage};
        let data = tempfile::tempdir().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let mut budget = KeptBuildBudget::new(wefton_state_ports::filesystem::CargoCacheSettings {
            project_bytes: Some(20),
            ..Default::default()
        });
        let end = KeptEnd::NotEnterable(KeptAccess::Mount);
        let usage = KeptUsage {
            bytes: 10,
            entries: 2,
            end,
            ..Default::default()
        };
        assert!(budget.stop(usage, end, 0, data.path(), until).is_none());
        assert_eq!(budget.start, Some((10, 2)));
        let after = KeptUsage { bytes: 40, ..usage };
        assert_eq!(
            budget
                .stop(after, end, 0, data.path(), until)
                .unwrap()
                .resource,
            LimitResource::KeptBuilds
        );
    }

    #[test]
    fn rvq_r4_deep_kept_folder_disables_the_growth_cap() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("target");
        std::fs::create_dir_all((0..130).fold(target.clone(), |path, _| path.join("d"))).unwrap();
        let mut budget = KeptBuildBudget::new(wefton_state_ports::filesystem::CargoCacheSettings {
            project_bytes: Some(2 << 20),
            ..Default::default()
        });
        let mut walk = KeptWalk::default();
        for step in 0..3 {
            std::fs::write(target.join(format!("big{step}")), vec![1u8; 8 << 20]).unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            let usage = walk.look(&target, until, 100_000);
            assert_eq!(usage.end, KeptEnd::TooDeep);
            let stop = budget.stop(usage, walk.obstruction(), 0, base.path(), until);
            assert!(
                budget.start.is_some(),
                "no start ever: kept growth is never compared with its cap"
            );
            assert_eq!(
                stop.map(|stop| stop.resource),
                (step > 0).then_some(LimitResource::KeptBuilds)
            );
        }
    }
}

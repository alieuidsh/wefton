//! Scan red roots, enumerate readable objects, and plan one launch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use wefton_foundation::core_error::WeftonError;

use crate::red_list_rules::CompiledRedList;

use super::{
    MAX_DEPTH, MAX_ENTRIES, MAX_ROOTS, MAX_WALKERS, Reading, RedListLaunch, RedListPlan, RedObject,
    Seen, Target, at, canonical, check_walk, flags_of, held, is_red, key, ledger_dir, lock, native,
    object_limit, refused, under,
};

struct Walk<'a> {
    end: Option<std::time::Instant>,
    red: &'a CompiledRedList,
    probe: &'a native::AgentProbe,
    keep: BTreeSet<String>,
    /// Granted paths: never hidden, and neither is anything below them.
    exempt: Vec<String>,
    found: BTreeMap<String, RedObject>,
    visited: BTreeSet<String>,
    remaining: usize,
    scanned: usize,
}

impl Walk<'_> {
    fn tick(&mut self, path: &Path) -> Result<(), WeftonError> {
        check_walk(self.end)?;
        self.scanned += 1;
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| refused("red_list_scan_limit", Some(path)))?;
        Ok(())
    }

    fn covered(&self, key: &str) -> bool {
        if self.found.contains_key(key) || self.exempt.iter().any(|granted| under(key, granted)) {
            return true;
        }
        let mut end = key.len();
        while let Some(slash) = key[..end].rfind('/') {
            if self
                .found
                .get(&key[..slash])
                .is_some_and(|object| object.directory)
            {
                return true;
            }
            end = slash;
        }
        false
    }

    /// A folder on the way to a kept root (strictly above it).
    fn leads_to_keep(&self, key: &str) -> bool {
        self.keep.iter().any(|kept| kept != key && under(kept, key))
    }

    fn red(&self, path: &Path, directory: bool) -> Result<bool, WeftonError> {
        is_red(self.red, path, directory).map_err(at(path))
    }

    fn root(&mut self, path: &Path, limit: Option<usize>) -> Result<(), WeftonError> {
        let Some(real) = canonical(path)? else {
            return Ok(());
        };
        let meta = std::fs::symlink_metadata(&real)
            .map_err(|_| refused("red_list_scan_failed", Some(&real)))?;
        let root_key = key(&real);
        if self.covered(&root_key) {
            return Ok(());
        }
        if !self.keep.contains(&root_key) && self.red(&real, meta.is_dir())? {
            return self.candidate(&real, meta.is_dir());
        }
        if meta.is_dir() {
            self.dir(&real, 0, limit)
        } else {
            Ok(())
        }
    }

    fn dir(&mut self, dir: &Path, depth: usize, limit: Option<usize>) -> Result<(), WeftonError> {
        check_walk(self.end)?;
        if limit == Some(0) || (limit.is_none() && !self.visited.insert(key(dir))) {
            return Ok(());
        }
        let entries =
            std::fs::read_dir(dir).map_err(|_| refused("red_list_scan_failed", Some(dir)))?;
        for entry in entries {
            let entry = entry.map_err(|_| refused("red_list_scan_failed", Some(dir)))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|_| refused("red_list_scan_failed", Some(&path)))?;
            self.entry(&path, kind, depth + 1, limit.map(|left| left - 1))?;
        }
        Ok(())
    }

    fn entry(
        &mut self,
        path: &Path,
        kind: std::fs::FileType,
        depth: usize,
        limit: Option<usize>,
    ) -> Result<(), WeftonError> {
        let entry_key = key(path);
        if self.covered(&entry_key) {
            return Ok(());
        }
        self.tick(path)?;
        if depth > MAX_DEPTH {
            return Err(refused("red_list_scan_limit", Some(path)));
        }
        if kind.is_symlink() {
            // A link name cannot make its target red; check the target as itself.
            if let Some(real) = canonical(path)? {
                let meta = std::fs::metadata(&real)
                    .map_err(|_| refused("red_list_scan_failed", Some(&real)))?;
                let real_key = key(&real);
                if !self.covered(&real_key)
                    && !self.keep.contains(&real_key)
                    && self.red(&real, meta.is_dir())?
                {
                    self.candidate(&real, meta.is_dir())?;
                }
            }
            return Ok(());
        }
        let directory = kind.is_dir();
        let kept = self.keep.contains(&entry_key);
        if !kept && self.red(path, directory)? {
            return self.candidate(path, directory);
        }
        // Read or write reach descends: a folder the agent can write but
        // not list still hides red children the agent opens by full path.
        if directory
            && limit != Some(0)
            && (kept
                || self.leads_to_keep(&entry_key)
                || self.probe.path_readable(path).map_err(at(path))?
                || self.probe.path_writable(path).map_err(at(path))?)
        {
            self.dir(path, depth, limit)?;
        }
        Ok(())
    }

    /// Records a red root. It is recorded whether or not the agent can read it: the agent may
    /// still open a readable object below it by its full path, which the target walk covers.
    fn candidate(&mut self, path: &Path, directory: bool) -> Result<(), WeftonError> {
        check_walk(self.end)?;
        let candidate_key = key(path);
        if self.covered(&candidate_key) || self.keep.contains(&candidate_key) {
            return Ok(());
        }
        if directory && self.leads_to_keep(&candidate_key) {
            // A red folder that holds a kept root: hide everything else in it.
            let entries =
                std::fs::read_dir(path).map_err(|_| refused("red_list_scan_failed", Some(path)))?;
            for entry in entries {
                let entry = entry.map_err(|_| refused("red_list_scan_failed", Some(path)))?;
                let child = entry.path();
                let kind = entry
                    .file_type()
                    .map_err(|_| refused("red_list_scan_failed", Some(&child)))?;
                if kind.is_symlink() || self.keep.contains(&key(&child)) {
                    continue;
                }
                self.tick(&child)?;
                self.candidate(&child, kind.is_dir())?;
            }
            return Ok(());
        }
        if directory {
            let below = format!("{candidate_key}/");
            let nested: Vec<String> = self
                .found
                .range(below.clone()..)
                .take_while(|(found, _)| found.starts_with(&below))
                .map(|(found, _)| found.clone())
                .collect();
            for found in nested {
                self.found.remove(&found);
            }
        }
        if self.found.len() >= MAX_ROOTS {
            return Err(refused("red_list_mask_limit", Some(path)));
        }
        self.found.insert(
            candidate_key,
            RedObject {
                path: path.to_owned(),
                directory,
            },
        );
        Ok(())
    }
}

struct Queue {
    pending: Vec<(PathBuf, usize, usize)>,
    busy: usize,
    failed: Option<WeftonError>,
}

pub(super) fn read_roots(
    objects: &[RedObject],
    shared: Option<Reading>,
    mut budget: usize,
    end: Option<std::time::Instant>,
) -> Result<(Reading, usize), WeftonError> {
    let mut previous = shared.unwrap_or_default();
    let mut reading = Reading::default();
    let mut unread = Vec::new();
    for object in objects {
        let name = key(&object.path);
        if let Some(group) = previous.groups.remove(&name)
            && group.first().is_some_and(|root| {
                root.path == object.path && root.identity.directory == object.directory
            })
        {
            budget = budget
                .checked_sub(group.len())
                .ok_or_else(|| refused("red_list_scan_limit", Some(&object.path)))?;
            reading.groups.insert(name, group);
        } else {
            unread.push(object);
        }
    }
    reading.shared_roots = reading.groups.len();
    let scanned = enumerate(&unread, budget, &mut reading, end)?;
    Ok((reading, scanned))
}

fn enumerate(
    roots: &[&RedObject],
    budget: usize,
    reading: &mut Reading,
    end: Option<std::time::Instant>,
) -> Result<usize, WeftonError> {
    if roots.is_empty() {
        return Ok(0);
    }
    let queue = Mutex::new(Queue {
        pending: roots
            .iter()
            .enumerate()
            .map(|(index, root)| (root.path.clone(), 0, index))
            .collect(),
        busy: 0,
        failed: None,
    });
    let wake = std::sync::Condvar::new();
    let scanned = AtomicUsize::new(0);
    let folders = Mutex::new(BTreeSet::new());
    let walkers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(MAX_WALKERS);
    let results = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..walkers {
            let Ok(handle) = std::thread::Builder::new().spawn_scoped(scope, || {
                walker(&queue, &wake, &scanned, budget, &folders, end)
            }) else {
                break;
            };
            handles.push(handle);
        }
        let mut results = vec![Ok(walker(&queue, &wake, &scanned, budget, &folders, end))];
        results.extend(handles.into_iter().map(|handle| handle.join()));
        results
    });
    if let Some(error) = held(&queue).failed.take() {
        return Err(error);
    }
    let mut groups: Vec<Vec<Seen>> = roots.iter().map(|_| Vec::new()).collect();
    for result in results {
        for (index, seen) in result.map_err(|_| refused("red_list_scan_failed", None))? {
            groups[index].push(seen);
        }
    }
    for (root, mut group) in roots.iter().zip(groups) {
        group.sort_by_cached_key(|seen| key(&seen.path));
        reading.groups.insert(key(&root.path), group);
    }
    Ok(scanned.into_inner())
}

fn walker(
    queue: &Mutex<Queue>,
    wake: &std::sync::Condvar,
    scanned: &AtomicUsize,
    budget: usize,
    folders: &Mutex<BTreeSet<(u64, u128)>>,
    end: Option<std::time::Instant>,
) -> Vec<(usize, Seen)> {
    let mut found = Vec::new();
    let mut kept: std::collections::HashSet<Arc<native::Security>> = Default::default();
    let mut guard = held(queue);
    loop {
        if guard.failed.is_some() {
            return found;
        }
        let Some((path, depth, root)) = guard.pending.pop() else {
            if guard.busy == 0 {
                wake.notify_all();
                return found;
            }
            guard = wake
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        };
        guard.busy += 1;
        drop(guard);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check_walk(end)?;
            visit(&path, depth, scanned, budget, folders)
        }))
        .unwrap_or_else(|_| Err(refused("red_list_scan_failed", Some(&path))));
        let children = match outcome {
            Ok(Some((identity, security, children))) => {
                let security = match kept.get(&security) {
                    Some(same) => Arc::clone(same),
                    None => {
                        let new = Arc::new(security);
                        kept.insert(Arc::clone(&new));
                        new
                    }
                };
                found.push((
                    root,
                    Seen {
                        path,
                        identity,
                        security,
                    },
                ));
                Ok(children)
            }
            Ok(None) => Ok(Vec::new()),
            Err(error) => Err(error),
        };
        guard = held(queue);
        guard.busy -= 1;
        match children {
            Ok(children) if children.is_empty() => {
                if guard.busy == 0 && guard.pending.is_empty() {
                    wake.notify_all();
                }
            }
            Ok(children) => {
                guard
                    .pending
                    .extend(children.into_iter().map(|child| (child, depth + 1, root)));
                wake.notify_all();
            }
            Err(error) => {
                guard.failed.get_or_insert(error);
                wake.notify_all();
            }
        }
    }
}

type Visited = Option<(native::Identity, native::Security, Vec<PathBuf>)>;

fn visit(
    path: &Path,
    depth: usize,
    scanned: &AtomicUsize,
    budget: usize,
    folders: &Mutex<BTreeSet<(u64, u128)>>,
) -> Result<Visited, WeftonError> {
    if scanned.fetch_add(1, Ordering::Relaxed) >= budget || depth > MAX_DEPTH {
        return Err(refused("red_list_scan_limit", Some(path)));
    }
    let handle = match native::open(path, native::READ_ACCESS) {
        native::Opened::Found(handle) => handle,
        native::Opened::Missing => return Ok(None),
        native::Opened::Denied => return Err(refused("red_list_owner_cannot_read", Some(path))),
    };
    let identity = native::identity(&handle).map_err(at(path))?;
    if depth == 0 {
        native::volume_check(&handle).map_err(|reason| refused(reason, Some(path)))?;
    }
    let security = native::security(&handle).map_err(at(path))?;
    drop(handle);
    let mut children = Vec::new();
    if identity.directory
        && !identity.link
        && held(folders).insert((identity.volume, identity.file_id))
    {
        let entries =
            std::fs::read_dir(path).map_err(|_| refused("red_list_scan_failed", Some(path)))?;
        for entry in entries {
            children.push(
                entry
                    .map_err(|_| refused("red_list_scan_failed", Some(path)))?
                    .path(),
            );
        }
    }
    Ok(Some((identity, security, children)))
}

fn decide(
    reading: &Reading,
    probe: &native::AgentProbe,
    sid: &native::Sid,
    end: Option<std::time::Instant>,
) -> Result<Vec<Target>, WeftonError> {
    let limit = object_limit();
    let mut seen = BTreeSet::new();
    let mut allowed = std::collections::HashMap::new();
    let mut targets = Vec::new();
    for entry in reading.groups.values().flatten() {
        check_walk(end)?;
        if !seen.insert((entry.identity.volume, entry.identity.file_id)) {
            continue;
        }
        let reachable = match allowed.get(&Arc::as_ptr(&entry.security)) {
            Some(reachable) => *reachable,
            None => {
                // Read or write reach counts: a write-without-read object
                // must still lose its access.
                let reachable = probe.allows(&entry.security).map_err(at(&entry.path))?
                    || probe
                        .allows_write(&entry.security)
                        .map_err(at(&entry.path))?;
                allowed.insert(Arc::as_ptr(&entry.security), reachable);
                reachable
            }
        };
        if !reachable {
            continue;
        }
        if targets.len() >= limit {
            return Err(refused("red_list_mask_limit", Some(&entry.path)));
        }
        let present = native::count_equal_in(&entry.security, sid, flags_of(&entry.identity))
            .map_err(at(&entry.path))?;
        targets.push(Target {
            path: entry.path.clone(),
            identity: entry.identity,
            present,
        });
    }
    Ok(targets)
}

/// Finds the red objects of this launch and every object below them the agent token can read.
/// Changes no access entry, but plans under the ledger lock like a launch does.
pub fn plan(launch: &RedListLaunch, red: &CompiledRedList) -> Result<RedListPlan, WeftonError> {
    check_sid(launch)?;
    let dir = ledger_dir(&launch.data_root)?;
    let _lock = lock(&dir)?;
    let probe = native::AgentProbe::new(&launch.restricting_sids).map_err(at(&launch.data_root))?;
    plan_with(launch, red, &probe, None, None).map(|(plan, ..)| plan)
}

pub(super) fn plan_with(
    launch: &RedListLaunch,
    red: &CompiledRedList,
    probe: &native::AgentProbe,
    shared: Option<Reading>,
    end: Option<std::time::Instant>,
) -> Result<(RedListPlan, Vec<Target>, Reading), WeftonError> {
    let mut keep_paths = Vec::new();
    for path in launch
        .scope_roots
        .iter()
        .chain(&launch.granted)
        .chain([&launch.data_root])
    {
        keep_paths.extend(canonical(path)?);
    }
    let mut exempt = Vec::new();
    for path in &launch.granted {
        exempt.extend(canonical(path)?.map(|real| key(&real)));
    }
    let mut walk = Walk {
        end,
        red,
        probe,
        keep: keep_paths.iter().map(|path| key(path)).collect(),
        exempt,
        found: BTreeMap::new(),
        visited: BTreeSet::new(),
        remaining: MAX_ENTRIES,
        scanned: 0,
    };
    // A red folder above a kept root (the data folder's `worktrees`) hides its other entries.
    for kept in &keep_paths {
        for ancestor in kept.ancestors().skip(1) {
            if ancestor.parent().is_some() && walk.red(ancestor, true)? {
                walk.candidate(ancestor, true)?;
            }
        }
    }
    for direct in red.direct_paths() {
        check_walk(end)?;
        if let Some(real) = canonical(direct)? {
            let meta = std::fs::metadata(&real)
                .map_err(|_| refused("red_list_scan_failed", Some(&real)))?;
            walk.candidate(&real, meta.is_dir())?;
        }
    }
    let mut unlimited: Vec<PathBuf> = keep_paths.clone();
    unlimited.extend(launch.homes.iter().map(PathBuf::from));
    for root in &unlimited {
        walk.root(root, None)?;
    }
    for (root, depth) in red.walk_roots() {
        walk.root(root, *depth)?;
    }
    let objects: Vec<RedObject> = walk.found.into_values().collect();
    let sid = native::Sid::parse(&launch.agent_sid).map_err(at(&launch.data_root))?;
    let (reading, more) = read_roots(
        &objects,
        shared,
        MAX_ENTRIES.saturating_sub(walk.scanned),
        end,
    )?;
    let targets = decide(&reading, probe, &sid, end)?;
    Ok((
        RedListPlan {
            objects,
            targets: targets.iter().map(|target| target.path.clone()).collect(),
            entries_scanned: walk.scanned + more,
        },
        targets,
        reading,
    ))
}

pub(super) fn check_sid(launch: &RedListLaunch) -> Result<(), WeftonError> {
    let place = Some(launch.data_root.as_path());
    let in_token = launch
        .restricting_sids
        .iter()
        .any(|sid| sid.eq_ignore_ascii_case(&launch.agent_sid));
    if !in_token {
        return Err(refused("red_list_sid_not_restricting", place));
    }
    // A deny for a SID the owner's own token carries would lock the owner out.
    let sid = native::Sid::parse(&launch.agent_sid).map_err(at(&launch.data_root))?;
    if native::in_own_token(&sid).map_err(at(&launch.data_root))? {
        return Err(refused("red_list_sid_owned", place));
    }
    Ok(())
}

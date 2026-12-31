use crate::reap::Waited;
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use wefton_contracts::platform_tree_records::{ProcessTreeIdentity, TreeCloseMode};
use wefton_execution_ports::process::{
    ChildHandle, LimitResource, LimitStop, ProcessSpawnRequest, Reconciled, SpawnOutcome,
    SpawnReconcileToken,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

#[cfg(test)]
thread_local! {
    static INJECT_SPAWN_FAULT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static OBSERVED_PENDING: std::cell::Cell<Option<(u64, u32, bool)>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
fn injected(flag: u8) -> bool {
    INJECT_SPAWN_FAULT.with(|fault| fault.get() & flag != 0)
}
#[cfg(test)]
const FAIL_IDENTITY: u8 = 1;
#[cfg(test)]
const FAIL_RETAIN: u8 = 2;
#[cfg(test)]
const FAIL_CLOSE: u8 = 4;
// One-shot hook fired after the child is spawned but before the parent reads
// post-spawn state. Tests use it to move the fake OOM counter inside the
// launch window; it is never set in release builds.
#[cfg(test)]
static AFTER_SPAWN: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

struct Owned {
    tree: Option<ProcessTreeIdentity>,
    child: Waited,
    closed: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub(super) struct CgroupOomEvidence {
    path: std::path::PathBuf,
    baseline: u64,
}

/// The scope of this tree ended and nothing could say why.
pub(super) fn end_reason_unreadable(tree: &ProcessTreeIdentity) -> bool {
    scope_watch::unreadable(&tree.tree_id)
}

pub(super) fn process_limit(
    tree: &ProcessTreeIdentity,
) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
    scope_watch::process_limit(&tree.tree_id)
}

pub(super) fn scope_path(tree: &ProcessTreeIdentity) -> Option<std::path::PathBuf> {
    scope_watch::scope_path(&tree.tree_id)
}
/// The resource whose breach action stopped this tree (`disk`,
/// `disk_entries`, `disk_floor`, `processes`), if the supervisor or a
/// reconcile pass stopped it. The turn failure names the limit from this.
pub(super) fn limit_stop_reason(tree: &ProcessTreeIdentity) -> Option<LimitStop> {
    let slot = super::lookup(tree).filter(|s| s.identity == *tree)?;
    if oom_killed(tree) {
        slot.notify_memory();
        // A reusable session may survive an OOM in one of its children.
        // Do not attribute the sticky evidence to every subsequent turn.
        if !slot
            .memory_reported
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return Some(scope_watch::memory_stop(&tree.tree_id));
        }
    }
    scope_watch::killed_for(&tree.tree_id)
}

pub(super) fn recorded_limit_stop(tree_id: &str) -> Option<LimitStop> {
    scope_watch::killed_for(tree_id)
}

pub(super) fn oom_killed(tree: &ProcessTreeIdentity) -> bool {
    let Some(slot) = super::lookup(tree).filter(|s| s.identity == *tree) else {
        return false;
    };
    if slot
        .receipt
        .get()
        .is_some_and(crate::scope_holder::positive)
    {
        return true;
    }
    // The watcher may run late: ask for an ended scope here too.
    scope_watch::settle_ended(&tree.tree_id);
    if scope_watch::latched(&tree.tree_id) {
        return true;
    }
    let Ok(guard) = slot.try_lock() else {
        return false;
    };
    if guard.0 != *tree {
        return false;
    }
    let Some(evidence) = guard.2.as_ref() else {
        return false;
    };
    crate::cgroup_oom::read_oom_kill_count(&evidence.path)
        .is_some_and(|count| count > evidence.baseline)
}

mod scope_watch {
    use super::{LimitResource, LimitStop};
    use std::collections::HashMap;
    #[cfg(test)]
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use wefton_execution_ports::process::ProcessLimitEvidence;

    struct SampleState {
        space_id: String,
        tree_id: String,
        data_dir: std::path::PathBuf,
        last_sample: std::time::Instant,
        at_cap_samples: u32,
        killed_for: Option<LimitStop>,
        /// Last sample written to the usage file: the retire flush merges
        /// over it, so a final read never clobbers a recorded breach with
        /// gaps.
        last: Option<crate::space_observe::CgroupSample>,
        /// Mid-turn disk enforcement, attached after registration.
        disk_watch: Option<crate::space_disk::DiskWatch>,
        last_disk_check: Option<std::time::Instant>,
        /// The kept walk position: each check goes on where the last one
        /// stopped until the pass over the tree ends.
        disk_walker: crate::space_disk::DiskWalker,
        kept_walker: wefton_host_state::cargo_targets::KeptWalk,
        build_scratch: Option<std::path::PathBuf>,
        /// Throttling marks of the last minute for the slowed judgment.
        throttle_window: std::collections::VecDeque<crate::space_observe::ThrottleMark>,
        /// Throttling marks of the run slice for the same window: when the
        /// slice (all agents together), not this scope, throttled.
        throttle_window_pool: std::collections::VecDeque<crate::space_observe::ThrottleMark>,
    }

    struct Watch {
        path: std::path::PathBuf,
        events: Option<std::fs::File>,
        memory_events: Option<std::fs::File>,
        latch: Arc<AtomicBool>,
        sample: Mutex<Option<SampleState>>,
        process_limit: Mutex<Option<ProcessLimitEvidence>>,
        /// The scope's unit, when it has this product's name.
        unit: Option<String>,
        /// What the manager said, asked once after the scope ended.
        ended: Mutex<Option<crate::scope_unit::UnitEnd>>,
    }

    impl Watch {
        fn oom_count(&self) -> Option<u64> {
            use std::os::unix::fs::FileExt as _;
            let Some(file) = self.memory_events.as_ref() else {
                return crate::cgroup_oom::read_oom_kill_count(&self.path);
            };
            let mut bytes = [0; 4096];
            let len = file.read_at(&mut bytes, 0).ok()?;
            if len == bytes.len() {
                return None;
            }
            let events = std::str::from_utf8(&bytes[..len]).ok()?;
            crate::cgroup_oom::memory_events_oom_kill_count(events)
        }
    }

    /// Read why an ended scope ended and clear its unit, once. A scope with
    /// no cgroup known is read only after its tree ended.
    fn settle(watch: &Watch) {
        let Some(unit) = watch.unit.as_deref() else {
            return;
        };
        let Ok(mut ended) = watch.ended.lock() else {
            return;
        };
        if ended.is_some() {
            return;
        }
        // The counter first, while there may still be one.
        if watch.oom_count().is_some_and(|count| count > 0) {
            watch.latch.store(true, Ordering::Release);
        }
        let end = crate::scope_unit::settle(unit);
        if end == crate::scope_unit::UnitEnd::MemoryKill {
            watch.latch.store(true, Ordering::Release);
        }
        *ended = Some(end);
    }

    fn find(tree_id: &str) -> Option<Arc<Watch>> {
        registry().lock().ok()?.get(tree_id).cloned()
    }

    pub(super) fn process_limit(tree_id: &str) -> Option<ProcessLimitEvidence> {
        let watch = find(tree_id)?;
        *watch.process_limit.lock().ok()?
    }

    pub(super) fn scope_path(tree_id: &str) -> Option<std::path::PathBuf> {
        let watch = find(tree_id)?;
        watch.events.as_ref()?;
        watch.unit.as_ref()?;
        Some(watch.path.clone())
    }

    fn gone(path: &std::path::Path) -> bool {
        !path.join("cgroup.procs").exists()
    }

    pub(super) fn settle_ended(tree_id: &str) {
        if let Some(watch) = find(tree_id)
            && gone(&watch.path)
        {
            settle(&watch);
        }
    }

    /// Attach mid-turn disk enforcement to a registered watch. The first
    /// check runs seconds after the attach, then at most every minute: a
    /// disk walk is bounded but far heavier than a cgroup read. Missing or
    /// ended trees are a silent no-op.
    pub(super) fn watch_disk(tree_id: &str, mut watch: crate::space_disk::DiskWatch) {
        let Some(registered) = find(tree_id) else {
            return;
        };
        let Ok(mut sample) = registered.sample.lock() else {
            return;
        };
        let Some(state) = sample.as_mut() else {
            return;
        };
        use crate::space_disk::{DiskRoot, KIND_BUILD_SCRATCH};
        watch.roots.retain(|root| root.kind != KIND_BUILD_SCRATCH);
        if let Some(path) = &state.build_scratch {
            watch.roots.retain(|root| !root.is_kept_build());
            watch.roots.push(DiskRoot {
                kind: KIND_BUILD_SCRATCH.into(),
                path: path.clone(),
            });
            if let Some(budget) = &mut watch.kept {
                budget.private_scratch = true;
            }
        }
        state.kept_walker = Default::default();
        state.disk_watch = Some(watch);
        // Backdate so the first check lands seconds after the attach.
        state.last_disk_check = std::time::Instant::now().checked_sub(
            crate::space_observe::DISK_CHECK_PERIOD - crate::space_observe::DISK_FIRST_CHECK,
        );
    }

    pub(super) fn build_scratch(tree_id: &str, path: std::path::PathBuf) {
        if let Some(watch) = find(tree_id)
            && let Ok(mut sample) = watch.sample.lock()
            && let Some(state) = sample.as_mut()
        {
            state.build_scratch = Some(path);
        }
    }

    pub(super) fn unreadable(tree_id: &str) -> bool {
        settle_ended(tree_id);
        find(tree_id).is_some_and(|watch| {
            !watch.latch.load(Ordering::Acquire)
                && watch
                    .ended
                    .lock()
                    .is_ok_and(|ended| *ended == Some(crate::scope_unit::UnitEnd::Unreadable))
        })
    }

    /// Watch a unit whose cgroup was never found (it ended at once).
    pub(super) fn register_unit(tree_id: String, unit: String) {
        insert(
            tree_id,
            Watch {
                path: std::path::PathBuf::new(),
                events: None,
                memory_events: None,
                latch: Arc::new(AtomicBool::new(false)),
                sample: Mutex::new(None),
                process_limit: Mutex::new(None),
                unit: Some(unit),
                ended: Mutex::new(None),
            },
        );
    }

    // Test-only fault: fail the next watcher spawn exactly once, and count
    // every spawn attempt so tests can prove a later registration recovers
    // with a single running worker.
    #[cfg(test)]
    static FAIL_NEXT_WATCH_SPAWN: AtomicBool = AtomicBool::new(false);
    #[cfg(test)]
    static WATCH_SPAWN_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    // Test-only hold: the worker waits here, as it does when a loaded
    // computer does not run it for a while.
    #[cfg(test)]
    pub(super) static HOLD: AtomicBool = AtomicBool::new(false);

    #[cfg(test)]
    pub(super) fn path_for_test(tree_id: &str) -> Option<std::path::PathBuf> {
        registry()
            .lock()
            .ok()?
            .get(tree_id)
            .map(|watch| watch.path.clone())
    }

    fn registry() -> &'static Mutex<HashMap<String, Arc<Watch>>> {
        static WATCHES: OnceLock<Mutex<HashMap<String, Arc<Watch>>>> = OnceLock::new();
        WATCHES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn registered() -> &'static Condvar {
        static REGISTERED: Condvar = Condvar::new();
        &REGISTERED
    }

    fn started() -> &'static AtomicBool {
        static STARTED: AtomicBool = AtomicBool::new(false);
        &STARTED
    }

    pub(super) fn latched(tree_id: &str) -> bool {
        find(tree_id).is_some_and(|watch| {
            if watch.latch.load(Ordering::Acquire) {
                return true;
            }
            if watch.oom_count().is_some_and(|count| count > 0) {
                watch.latch.store(true, Ordering::Release);
                return true;
            }
            false
        })
    }

    pub(super) fn killed_for(tree_id: &str) -> Option<LimitStop> {
        let watch = registry().lock().ok()?.get(tree_id).cloned()?;
        let sample = watch.sample.lock().ok()?;
        let state = sample.as_ref()?;
        state.killed_for.clone().or_else(|| {
            crate::space_observe::read_external_limit_stop(
                &state.data_dir,
                &state.space_id,
                tree_id,
            )
            .map(|stop| with_space(state, stop))
        })
    }

    pub(super) fn memory_stop(tree_id: &str) -> LimitStop {
        let mut stop = LimitStop::new(LimitResource::Memory, None, None);
        if let Some(watch) = find(tree_id) {
            let now = crate::space_observe::sample_cgroup(&watch.path);
            stop.observed = now.memory_peak.or(now.memory_current);
            stop.budget = now.memory_max;
            if let Ok(sample) = watch.sample.lock()
                && let Some(state) = sample.as_ref()
            {
                if let Some(last) = &state.last {
                    stop.observed = stop.observed.or(last.memory_peak).or(last.memory_current);
                    stop.budget = stop.budget.or(last.memory_max);
                }
                let memory = state
                    .disk_watch
                    .as_ref()
                    .and_then(|watch| watch.memory_bytes);
                stop.budget = stop.budget.or(memory);
                stop.space_id.clone_from(&state.space_id);
                stop.reviewer = state
                    .disk_watch
                    .as_ref()
                    .is_some_and(|watch| watch.reviewer);
            }
        }
        stop
    }

    fn with_space(state: &SampleState, mut stop: LimitStop) -> LimitStop {
        stop.space_id.clone_from(&state.space_id);
        stop.reviewer = state
            .disk_watch
            .as_ref()
            .is_some_and(|watch| watch.reviewer);
        stop
    }

    fn spawn_watcher() -> std::io::Result<()> {
        #[cfg(test)]
        {
            WATCH_SPAWN_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
            if FAIL_NEXT_WATCH_SPAWN.swap(false, Ordering::SeqCst) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ResourceBusy,
                    "injected watcher spawn failure",
                ));
            }
        }
        std::thread::Builder::new()
            .name("wefton-scope-oom".into())
            .spawn(watch_loop)
            .map(|_| ())
            .map_err(|error| std::io::Error::other(error.to_string()))
    }

    pub(super) fn register(tree_id: String, path: std::path::PathBuf) {
        register_inner(tree_id, path, None);
    }

    /// Register a watch that also samples the cgroup once a second into the
    /// space usage file and stops the tree after 5 consecutive samples at
    /// the process cap.
    pub(super) fn register_sampled(
        tree_id: String,
        path: std::path::PathBuf,
        space_id: String,
        data_dir: std::path::PathBuf,
    ) {
        register_inner(
            tree_id.clone(),
            path,
            Some(SampleState {
                space_id,
                tree_id,
                data_dir,
                last_sample: std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_secs(2))
                    .unwrap_or_else(std::time::Instant::now),
                at_cap_samples: 0,
                killed_for: None,
                last: None,
                disk_watch: None,
                last_disk_check: None,
                disk_walker: crate::space_disk::DiskWalker::new(),
                kept_walker: Default::default(),
                build_scratch: None,
                throttle_window: std::collections::VecDeque::new(),
                throttle_window_pool: std::collections::VecDeque::new(),
            }),
        );
    }

    fn register_inner(tree_id: String, path: std::path::PathBuf, sample: Option<SampleState>) {
        let latch = Arc::new(AtomicBool::new(false));
        if crate::cgroup_oom::read_oom_kill_count(&path).is_some_and(|count| count > 0) {
            latch.store(true, Ordering::Release);
        }
        let events = std::fs::File::open(path.join("cgroup.events")).ok();
        let memory_events = std::fs::File::open(path.join("memory.events")).ok();
        let unit = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| {
                name.strip_suffix(".scope")
                    .is_some_and(crate::scope_unit::is_own_unit)
            })
            .map(str::to_owned);
        insert(
            tree_id,
            Watch {
                path,
                events,
                memory_events,
                latch,
                sample: Mutex::new(sample),
                process_limit: Mutex::new(None),
                unit,
                ended: Mutex::new(None),
            },
        );
    }

    fn insert(tree_id: String, watch: Watch) {
        let watch = Arc::new(watch);
        if registry()
            .lock()
            .map(|mut map| map.insert(tree_id, watch))
            .is_err()
        {
            return;
        }
        registered().notify_all();
        // Start the worker exactly once. A failed spawn rolls back to
        // not-started so a later registration retries; entries stay
        // readable through immediate counter checks until a worker runs.
        if !started().swap(true, Ordering::AcqRel) && spawn_watcher().is_err() {
            started().store(false, Ordering::Release);
        }
    }

    #[cfg(test)]
    pub(super) fn reset_for_test() {
        if let Ok(mut map) = registry().lock() {
            map.clear();
        }
        started().store(false, Ordering::Release);
        WATCH_SPAWN_ATTEMPTS.store(0, Ordering::SeqCst);
        FAIL_NEXT_WATCH_SPAWN.store(false, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(super) fn registered_for_test(tree_id: &str) -> bool {
        registry()
            .lock()
            .map(|map| map.contains_key(tree_id))
            .unwrap_or(false)
    }

    #[cfg(test)]
    pub(super) fn spawn_attempts_for_test() -> usize {
        WATCH_SPAWN_ATTEMPTS.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn fail_next_spawn_for_test() {
        FAIL_NEXT_WATCH_SPAWN.store(true, Ordering::SeqCst);
    }

    fn snapshot() -> Vec<(String, Arc<Watch>)> {
        registry()
            .try_lock()
            .map(|map| {
                map.iter()
                    .map(|(id, watch)| (id.clone(), watch.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn prune(dead: &[String]) {
        if dead.is_empty() {
            return;
        }
        if let Ok(mut map) = registry().try_lock() {
            for id in dead {
                map.remove(id);
            }
        }
    }

    fn watch_loop() {
        use std::os::unix::{fs::FileExt as _, io::AsRawFd as _};

        loop {
            #[cfg(test)]
            while HOLD.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let watches = snapshot();
            if watches.is_empty() {
                let Ok(map) = registry().lock() else {
                    return;
                };
                drop(registered().wait_timeout_while(
                    map,
                    std::time::Duration::from_secs(60),
                    |map| map.is_empty(),
                ));
                continue;
            }
            let events: Vec<_> = watches
                .iter()
                .filter_map(|(_, watch)| watch.events.as_ref().filter(|_| !gone(&watch.path)))
                .collect();
            let mut fds: Vec<_> = events
                .iter()
                .map(|file| libc::pollfd {
                    fd: file.as_raw_fd(),
                    events: libc::POLLPRI | libc::POLLERR,
                    revents: 0,
                })
                .collect();
            poll_fds(&mut fds, 100);
            // Kernfs leaves POLLPRI asserted until this very open file is
            // read. Checking its path or reading memory.events cannot
            // acknowledge it.
            let mut retry = false;
            for (file, fd) in events.iter().zip(fds) {
                if fd.revents != 0 && file.read_at(&mut [0; 256], 0).is_err() {
                    retry = true;
                }
            }
            let mut dead = Vec::new();
            let owned_missing = |id: &String| {
                super::super::owned()
                    .try_lock()
                    .map(|map| !map.contains_key(id))
                    .unwrap_or(false)
            };
            for (id, watch) in &watches {
                if owned_missing(id) {
                    // One final sample before the watch is gone: an OOM or
                    // fork refusal that landed after the last tick must not
                    // die with the watch.
                    flush_final_sample(watch);
                    settle(watch);
                    dead.push(id.clone());
                    continue;
                }
                // Ended: read why and clear the unit at once.
                if !watch.path.as_os_str().is_empty() && gone(&watch.path) {
                    settle(watch);
                }
                // A fresh OOM forces a sample past the 1 s throttle: the
                // scope dies within milliseconds and the counters go with it.
                let mut force = false;
                if !watch.latch.load(Ordering::Acquire)
                    && watch.oom_count().is_some_and(|count| count > 0)
                {
                    watch.latch.store(true, Ordering::Release);
                    force = true;
                }
                tick_sample(watch, force);
                if watch.latch.load(Ordering::Acquire)
                    && let Some(slot) = super::super::owned()
                        .try_lock()
                        .ok()
                        .and_then(|m| m.get(id).cloned())
                {
                    slot.notify_memory();
                }
            }
            // Release this pass's snapshot before retiring entries, so a
            // retired watch closes its events file as it leaves the registry.
            drop(watches);
            prune(&dead);
            if retry {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn tick_for_test(
        path: std::path::PathBuf,
        space_id: &str,
        data_dir: std::path::PathBuf,
        at_cap_samples: u32,
        killed_for: Option<String>,
    ) -> (u32, Option<String>) {
        tick_for_test_full(
            path,
            space_id,
            data_dir,
            at_cap_samples,
            killed_for,
            std::time::Duration::from_secs(2),
            false,
            None,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tick_for_test_full(
        path: std::path::PathBuf,
        space_id: &str,
        data_dir: std::path::PathBuf,
        at_cap_samples: u32,
        killed_for: Option<String>,
        age: std::time::Duration,
        force: bool,
        last: Option<crate::space_observe::CgroupSample>,
    ) -> (u32, Option<String>) {
        let watch = Watch {
            path,
            events: None,
            memory_events: None,
            latch: Arc::new(AtomicBool::new(false)),
            unit: None,
            ended: Mutex::new(None),
            sample: Mutex::new(Some(SampleState {
                space_id: space_id.to_string(),
                tree_id: "tree_test".to_string(),
                data_dir,
                last_sample: std::time::Instant::now()
                    .checked_sub(age)
                    .unwrap_or_else(std::time::Instant::now),
                at_cap_samples,
                killed_for: killed_for
                    .map(|_| LimitStop::new(LimitResource::Processes, None, None)),
                last,
                disk_watch: None,
                last_disk_check: None,
                disk_walker: crate::space_disk::DiskWalker::new(),
                kept_walker: Default::default(),
                build_scratch: None,
                throttle_window: std::collections::VecDeque::new(),
                throttle_window_pool: std::collections::VecDeque::new(),
            })),
            process_limit: Mutex::new(None),
        };
        tick_sample(&watch, force);
        let sample = watch.sample.lock().unwrap();
        let state = sample.as_ref().unwrap();
        (
            state.at_cap_samples,
            state
                .killed_for
                .as_ref()
                .map(|stop| stop.resource.name().to_string()),
        )
    }

    /// One tick with a disk watch attached and its throttle expired.
    #[cfg(test)]
    pub(super) fn tick_for_test_disk(
        path: std::path::PathBuf,
        space_id: &str,
        data_dir: std::path::PathBuf,
        disk_watch: crate::space_disk::DiskWatch,
    ) -> Option<String> {
        ticks_for_test_disk(path, space_id, data_dir, disk_watch, || false)
    }

    #[cfg(test)]
    pub(super) fn ticks_for_test_disk(
        path: std::path::PathBuf,
        space_id: &str,
        data_dir: std::path::PathBuf,
        disk_watch: crate::space_disk::DiskWatch,
        between: impl FnOnce() -> bool,
    ) -> Option<String> {
        let watch = Watch {
            path,
            events: None,
            memory_events: None,
            latch: Arc::new(AtomicBool::new(false)),
            unit: None,
            ended: Mutex::new(None),
            process_limit: Mutex::new(None),
            sample: Mutex::new(Some(SampleState {
                space_id: space_id.to_string(),
                tree_id: "tree_test".to_string(),
                data_dir,
                last_sample: std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_secs(2))
                    .unwrap_or_else(std::time::Instant::now),
                at_cap_samples: 0,
                killed_for: None,
                last: None,
                disk_watch: Some(disk_watch),
                last_disk_check: std::time::Instant::now()
                    .checked_sub(crate::space_observe::DISK_CHECK_PERIOD),
                disk_walker: crate::space_disk::DiskWalker::new(),
                kept_walker: Default::default(),
                build_scratch: None,
                throttle_window: std::collections::VecDeque::new(),
                throttle_window_pool: std::collections::VecDeque::new(),
            })),
        };
        tick_sample(&watch, false);
        if between() {
            watch
                .sample
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .last_disk_check =
                std::time::Instant::now().checked_sub(crate::space_observe::DISK_CHECK_PERIOD);
            tick_sample(&watch, true);
        }
        let sample = watch.sample.lock().unwrap();
        sample
            .as_ref()
            .unwrap()
            .killed_for
            .as_ref()
            .map(|stop| stop.resource.name().to_string())
    }

    #[cfg(test)]
    pub(super) fn flush_for_test(
        path: std::path::PathBuf,
        space_id: &str,
        data_dir: std::path::PathBuf,
        last: Option<crate::space_observe::CgroupSample>,
    ) {
        let watch = Watch {
            path,
            events: None,
            memory_events: None,
            latch: Arc::new(AtomicBool::new(false)),
            unit: None,
            ended: Mutex::new(None),
            sample: Mutex::new(Some(SampleState {
                space_id: space_id.to_string(),
                tree_id: "tree_test".to_string(),
                data_dir,
                last_sample: std::time::Instant::now(),
                at_cap_samples: 0,
                killed_for: None,
                last,
                disk_watch: None,
                last_disk_check: None,
                disk_walker: crate::space_disk::DiskWalker::new(),
                kept_walker: Default::default(),
                build_scratch: None,
                throttle_window: std::collections::VecDeque::new(),
                throttle_window_pool: std::collections::VecDeque::new(),
            })),
            process_limit: Mutex::new(None),
        };
        flush_final_sample(&watch);
    }

    fn tick_sample(watch: &Watch, force: bool) {
        use crate::space_observe as observe;
        let Ok(mut sample) = watch.sample.try_lock() else {
            return;
        };
        let Some(state) = sample.as_mut() else {
            return;
        };
        if !force
            && state.last_sample.elapsed()
                < std::time::Duration::from_millis(observe::SAMPLE_PERIOD_MS)
        {
            return;
        }
        state.last_sample = std::time::Instant::now();
        let sample = observe::sample_cgroup(&watch.path);
        // The scope may disappear between the poll and this read. Keep the
        // last usable sample, including any fork refusals, for close.
        if sample == observe::CgroupSample::default() {
            return;
        }
        // The run slice throttles beside this scope: its cgroup is the
        // scope's parent, and its marks share the same minute window.
        let slice_sample = watch
            .path
            .parent()
            .map(observe::sample_cgroup)
            .unwrap_or_default();
        let cpu_slowed_pool =
            observe::judge_throttled(&mut state.throttle_window_pool, &slice_sample);
        // Disk, throttled: a walk is heavy next to a cgroup read. Past the
        // budget the turn ends here; the breach row is written at close from
        // `killed_for`, and nothing is deleted, ever.
        let disk = if state.killed_for.is_none()
            && state
                .last_disk_check
                .is_some_and(|at| at.elapsed() >= observe::DISK_CHECK_PERIOD)
        {
            state.disk_watch.clone()
        } else {
            None
        };
        if let Some(mut disk) = disk {
            use wefton_host_state::cargo_targets::KeptEnd;
            let now = std::time::Instant::now();
            state.last_disk_check = Some(now);
            let deadline = now + observe::DISK_WALK_BUDGET;
            let kept = disk
                .kept
                .and_then(|_| disk.roots.iter().find(|root| root.is_kept_build()))
                .map(|root| {
                    state.kept_walker.look(
                        &root.path,
                        now + observe::DISK_WALK_BUDGET / 2,
                        crate::space_disk::ENTRY_CAP as u64,
                    )
                });
            let all_roots = std::mem::take(&mut disk.roots);
            disk.roots.extend(
                all_roots
                    .iter()
                    .filter(|root| !root.is_kept_build())
                    .cloned(),
            );
            let walk = state.disk_walker.look_watch(&disk, deadline);
            // Unlinked files still charge the tree that holds them open.
            let held = crate::space_disk::data_device(&state.data_dir)
                .map(|dev| {
                    crate::space_disk::held_open_usage(&watch.path, dev, &all_roots, deadline)
                })
                .unwrap_or_default();
            let total = walk.total_allocated.saturating_add(held.seat);
            let floor_total = total
                .saturating_add(kept.as_ref().map_or(0, |usage| usage.allocated))
                .saturating_add(held.kept);
            crate::space_disk::note_space_look(
                &state.space_id,
                floor_total,
                !walk.exact
                    || kept
                        .as_ref()
                        .is_some_and(|usage| usage.end != KeptEnd::Complete),
                &watch.path.to_string_lossy(),
            );
            let stop = if disk.budget_bytes > 0 && total >= disk.budget_bytes {
                Some(LimitStop::new(
                    LimitResource::Disk,
                    Some(total),
                    Some(disk.budget_bytes),
                ))
            } else if disk.entries_limit > 0 && walk.entries >= disk.entries_limit {
                Some(LimitStop::new(
                    LimitResource::Entries,
                    Some(walk.entries),
                    Some(disk.entries_limit),
                ))
            } else {
                kept.and_then(|usage| {
                    let budget = state.disk_watch.as_mut()?.kept.as_mut()?;
                    budget.stop(
                        usage,
                        state.kept_walker.obstruction(),
                        held.kept,
                        &state.data_dir,
                        deadline,
                    )
                })
            };
            if let Some(stop) = stop {
                // Publish the measured reason before ending the scope.
                state.killed_for = Some(with_space(state, stop));
                if !observe::kill_and_verify_zero(
                    &watch.path,
                    observe::SCOPE_UNIT_PREFIX,
                    std::time::Instant::now() + std::time::Duration::from_millis(5000),
                ) {
                    state.killed_for = None;
                }
            }
            // The host floor is looked at by this regular look while turns
            // run, not only before a launch: the fresh looks of every space
            // decide, and this sampler stops its own tree when it is the
            // one. Another space's sampler stops that one.
            floor_tick(state, &watch.path);
        }
        if state.killed_for.is_none() && observe::pids_at_cap(&sample) {
            state.at_cap_samples = state.at_cap_samples.saturating_add(1);
            if state.at_cap_samples >= observe::PIDS_AT_CAP_SAMPLES_TO_STOP {
                state.killed_for = Some(with_space(
                    state,
                    LimitStop::new(
                        LimitResource::Processes,
                        sample.pids_current,
                        sample.pids_max,
                    ),
                ));
                if !observe::kill_and_verify_zero(
                    &watch.path,
                    observe::SCOPE_UNIT_PREFIX,
                    std::time::Instant::now() + std::time::Duration::from_millis(5000),
                ) {
                    state.killed_for = None;
                } else if let Some(tasks) = sample.pids_max
                    && let Ok(mut evidence) = watch.process_limit.lock()
                {
                    *evidence = Some(ProcessLimitEvidence {
                        tasks,
                        stopped_by_host: true,
                    });
                }
            }
        } else if !observe::pids_at_cap(&sample) {
            state.at_cap_samples = 0;
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
            .unwrap_or(0);
        let cpu_slowed = observe::judge_throttled(&mut state.throttle_window, &sample);
        if observe::write_observation_with_pool(
            &state.data_dir,
            &state.space_id,
            &state.tree_id,
            now_ms,
            &sample,
            state.at_cap_samples,
            state.killed_for.as_ref().map(|stop| stop.resource.name()),
            cpu_slowed,
            cpu_slowed_pool,
            &watch.path,
            state.killed_for.as_ref(),
        )
        .is_ok()
        {
            state.last = Some(sample);
        }
    }

    /// The host floor in the supervisor's regular look: free space under
    /// the floor stops the space that grew most since its last look (rule
    /// a), else the only space whose size cannot be seen (rule b), else
    /// nobody. Only the sampler of the victim's own tree stops it, through
    /// its own scope.
    fn floor_tick(state: &mut SampleState, scope: &std::path::Path) {
        use crate::space_observe as observe;
        if state.killed_for.is_some() {
            return;
        }
        let Some(free) = crate::space_disk::disk_free_bytes(&state.data_dir) else {
            return;
        };
        let floor = crate::space_disk::FLOOR_FREE_BYTES;
        if free >= floor {
            return;
        }
        let candidates = crate::space_disk::floor_candidates();
        let stop = match crate::space_disk::decide_floor(free, floor, &candidates) {
            crate::space_disk::FloorDecision::Stop { space_id, growth }
                if space_id == state.space_id =>
            {
                Some(growth.is_some())
            }
            _ => None,
        };
        let Some(grew) = stop else {
            return;
        };
        if observe::cgroup_procs_empty(scope) {
            return;
        }
        // The reason is stored BEFORE the stop is carried out, so no reader
        // in between sees a bare exit; a refused stop clears it again.
        state.killed_for = Some(with_space(
            state,
            LimitStop::new(
                if grew {
                    LimitResource::DiskFloor
                } else {
                    LimitResource::DiskFloorUnseen
                },
                Some(free),
                Some(floor),
            ),
        ));
        if !observe::kill_and_verify_zero(
            scope,
            observe::SCOPE_UNIT_PREFIX,
            std::time::Instant::now() + std::time::Duration::from_millis(5000),
        ) {
            state.killed_for = None;
        }
    }

    /// A last sample for a retiring watch. Only new positive breach
    /// counters are persisted, merged over the last written sample: a
    /// final read of an already-removed cgroup must never clobber recorded
    /// counters with gaps, and a zero-only read must not freshen a dead
    /// tree back to life.
    fn flush_final_sample(watch: &Watch) {
        use crate::space_observe as observe;
        let mut sample = watch
            .sample
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = sample.as_mut() else {
            return;
        };
        let fresh = observe::sample_cgroup(&watch.path);
        let last_oom = state.last.as_ref().and_then(|last| last.oom_kill);
        let last_pids = state.last.as_ref().and_then(|last| last.pids_max_events);
        let adds_oom = fresh.oom_kill.is_some_and(|count| count > 0) && fresh.oom_kill != last_oom;
        let adds_pids = fresh.pids_max_events.is_some_and(|count| count > 0)
            && fresh.pids_max_events != last_pids;
        if !adds_oom && !adds_pids {
            return;
        }
        let mut merged = fresh;
        merged.oom_kill = merged.oom_kill.or(last_oom);
        merged.pids_max_events = merged.pids_max_events.or(last_pids);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
            .unwrap_or(0);
        let cpu_slowed = observe::judge_throttled(&mut state.throttle_window, &merged);
        if observe::write_observation_with_pool(
            &state.data_dir,
            &state.space_id,
            &state.tree_id,
            now_ms,
            &merged,
            state.at_cap_samples,
            state.killed_for.as_ref().map(|stop| stop.resource.name()),
            cpu_slowed,
            false,
            &watch.path,
            state.killed_for.as_ref(),
        )
        .is_ok()
        {
            state.last = Some(merged);
        }
    }

    #[allow(unsafe_code)]
    fn poll_fds(fds: &mut [libc::pollfd], timeout_ms: libc::c_int) {
        if fds.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(timeout_ms.max(0) as u64));
            return;
        }
        // SAFETY: `fds` is a live exclusive borrow of valid `pollfd` structs;
        let _ = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
    }
}

fn registry() -> &'static Mutex<BTreeMap<u64, Owned>> {
    static CHILDREN: OnceLock<Mutex<BTreeMap<u64, Owned>>> = OnceLock::new();
    CHILDREN.get_or_init(|| Mutex::new(BTreeMap::new()))
}

#[cfg(test)]
fn owned() -> MutexGuard<'static, BTreeMap<u64, Owned>> {
    match registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
fn error(message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn cleanup_unconfirmed(pid: u32) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "group identity unavailable".into(),
        details: [
            (
                "group_id".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
            ),
            (
                "reason".into(),
                JsonValue::String("cleanup_unconfirmed".into()),
            ),
        ]
        .into_iter()
        .collect(),
    }
}
fn sequence() -> Result<u64, WeftonError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        value.checked_add(1)
    })
    .map_err(|_| error("spawn identity exhausted", "spawn_identity_exhausted"))
}
fn fail_owned(
    children: &mut BTreeMap<u64, Owned>,
    sequence: u64,
    original: WeftonError,
    deadline: Instant,
) -> WeftonError {
    fail_owned_with(children, sequence, original, deadline, Instant::now)
}

fn fail_owned_with(
    children: &mut BTreeMap<u64, Owned>,
    sequence: u64,
    original: WeftonError,
    deadline: Instant,
    now: impl Fn() -> Instant,
) -> WeftonError {
    let Some(entry) = children.get_mut(&sequence) else {
        return cleanup_unconfirmed(0);
    };
    let pid = entry.child.id_for_words();
    let deadline = deadline.min(now() + Duration::from_secs(1));
    if now() >= deadline {
        leave_pending(sequence, pid);
        return cleanup_unconfirmed(pid);
    }
    #[cfg(test)]
    let closed = if injected(FAIL_CLOSE) {
        Err(error("injected close failure", "injected_close"))
    } else {
        crate::process_group::close_group(&mut entry.child, TreeCloseMode::Cancel, deadline)
    };
    #[cfg(not(test))]
    let closed =
        crate::process_group::close_group(&mut entry.child, TreeCloseMode::Cancel, deadline);
    match closed {
        Ok(_) => {
            entry.closed.store(true, Ordering::Release);
            children.remove(&sequence);
            original
        }
        Err(_) => {
            leave_pending(sequence, pid);
            cleanup_unconfirmed(pid)
        }
    }
}
/// A launch that failed after the child existed: its end is owed even when no
/// other launch comes.
fn leave_pending(sequence: u64, pid: u32) {
    crate::left_over::keep(format!("launch:{sequence}"), pid, true, move || {
        let end = Instant::now() + Duration::from_secs(1);
        crate::process_group::lock_before(registry(), || Instant::now() >= end).is_some_and(
            |mut children| {
                retry_close(&mut children, sequence, end);
                !children.contains_key(&sequence)
            },
        )
    });
}
fn reconcile_pending(children: &mut BTreeMap<u64, Owned>, deadline: Instant) {
    let end = deadline.min(Instant::now() + Duration::from_secs(1));
    let pending: Vec<u64> = children
        .iter()
        .filter_map(|(&id, entry)| entry.tree.is_none().then_some(id))
        .collect();
    for id in pending {
        if Instant::now() >= end {
            break;
        }
        retry_close(children, id, end);
    }
}

fn retry_close(children: &mut BTreeMap<u64, Owned>, id: u64, end: Instant) {
    if let Some(entry) = children.get_mut(&id)
        && crate::process_group::close_group(&mut entry.child, TreeCloseMode::Cancel, end).is_ok()
    {
        entry.closed.store(true, Ordering::Release);
        children.remove(&id);
    }
}

pub(super) fn reconcile_uncertain(token: &SpawnReconcileToken) -> Reconciled {
    super::reconcile::resolve(token, |sequence| {
        let end = Instant::now() + Duration::from_secs(1);
        if let Some(mut children) =
            crate::process_group::lock_before(registry(), || Instant::now() >= end)
        {
            retry_close(&mut children, sequence, end);
        }
        crate::process_group::reconcile_registration(end);
    })
}

enum LaunchFailure {
    Refused(WeftonError),
    Uncertain {
        sequence: u64,
        pid: Option<u32>,
        closed: Arc<AtomicBool>,
    },
}
impl From<WeftonError> for LaunchFailure {
    fn from(error: WeftonError) -> Self {
        Self::Refused(error)
    }
}
fn failed(
    children: &mut BTreeMap<u64, Owned>,
    sequence: u64,
    original: WeftonError,
    deadline: Instant,
) -> LaunchFailure {
    let pid = children
        .get(&sequence)
        .map(|entry| entry.child.id_for_words());
    let error = fail_owned(children, sequence, original, deadline);
    #[cfg(test)]
    if injected(FAIL_CLOSE)
        && let Some(entry) = children.get(&sequence)
    {
        OBSERVED_PENDING.with(|seen| {
            seen.set(Some((
                sequence,
                entry.child.id_for_words(),
                entry.tree.is_none(),
            )))
        });
    }
    if children.contains_key(&sequence) || pid.is_none() {
        let closed = children
            .get(&sequence)
            .map(|entry| entry.closed.clone())
            .unwrap_or_default();
        LaunchFailure::Uncertain {
            sequence,
            pid,
            closed,
        }
    } else {
        LaunchFailure::Refused(error)
    }
}
fn group_failure(
    sequence: u64,
    (error, pid): (WeftonError, Option<crate::process_group::PendingGroup>),
) -> LaunchFailure {
    match pid {
        Some((pid, closed)) => LaunchFailure::Uncertain {
            sequence,
            pid: Some(pid),
            closed,
        },
        None => LaunchFailure::Refused(error),
    }
}
fn legacy(error: LaunchFailure) -> WeftonError {
    match error {
        LaunchFailure::Refused(error) => error,
        LaunchFailure::Uncertain { pid, .. } => cleanup_unconfirmed(pid.unwrap_or(0)),
    }
}

fn launch(
    request: &ProcessSpawnRequest,
    piped: bool,
    detached: bool,
) -> Result<(ProcessTreeIdentity, Option<ChildHandle>), WeftonError> {
    let deadline = crate::process_group::spawn_deadline(&request.deadline)?;
    launch_before_owned(request, piped, deadline, Instant::now, None, detached).map_err(legacy)
}

fn discover_scope_cgroup(root: u32, end: Instant) -> Option<std::path::PathBuf> {
    let mine = self_cgroup_line();
    let mut delay_ms = 1;
    loop {
        if let Some(scope) = scope_cgroup_for_pid(root, &mine) {
            return Some(scope);
        }
        for child in child_pids(root) {
            if let Some(scope) = scope_cgroup_for_pid(child, &mine) {
                return Some(scope);
            }
        }
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(delay_ms)));
        delay_ms = (2 * delay_ms).min(10);
    }
}

fn read_proc_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(64 * 1024).read_to_string(&mut text).ok()?;
    if text.len() >= 64 * 1024 {
        return None;
    }
    Some(text)
}

pub(crate) fn scope_cgroup_for_pid(pid: u32, self_line: &str) -> Option<std::path::PathBuf> {
    let proc = format!("/proc/{pid}/cgroup");
    let text = read_proc_file(std::path::Path::new(&proc))?;
    parse_scope_cgroup(&text, self_line)
}

fn parse_scope_cgroup(text: &str, self_line: &str) -> Option<std::path::PathBuf> {
    let line = text.lines().next()?;
    if line == self_line {
        return None;
    }
    let relative = line.strip_prefix("0::")?;
    if !relative.ends_with(".scope") {
        return None;
    }
    let path = std::path::Path::new("/sys/fs/cgroup").join(relative.trim_start_matches('/'));
    if path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return None;
    }
    Some(path)
}

pub(super) fn child_pids(pid: u32) -> Vec<u32> {
    let proc = format!("/proc/{pid}/task/{pid}/children");
    let text = read_proc_file(std::path::Path::new(&proc)).unwrap_or_default();
    text.split_whitespace()
        .filter_map(|word| word.parse::<u32>().ok())
        .take(4096)
        .collect()
}

pub(super) fn self_cgroup_line() -> String {
    read_proc_file(std::path::Path::new("/proc/self/cgroup"))
        .as_deref()
        .and_then(|text| text.lines().next().map(str::to_string))
        .unwrap_or_default()
}

fn launch_before_owned(
    request: &ProcessSpawnRequest,
    piped: bool,
    deadline: Instant,
    now: impl Fn() -> Instant,
    work: Option<(&wefton_contracts::platform_tree_records::WorkIdentity, &str)>,
    detached: bool,
) -> Result<(ProcessTreeIdentity, Option<ChildHandle>), LaunchFailure> {
    if now() >= deadline {
        return Err(crate::process_group::spawn_timeout().into());
    }
    if let Some(why) = crate::left_over::refusal() {
        return Err(error(&why, "left_over_full").into());
    }
    let sequence = sequence()?;
    let mut children = crate::process_group::lock_before(registry(), || now() >= deadline)
        .ok_or_else(crate::process_group::spawn_timeout)?;
    reconcile_pending(&mut children, deadline);
    if Instant::now() >= deadline {
        return Err(crate::process_group::spawn_timeout().into());
    }
    // Read the OOM baseline before the child exists: a worker OOM that lands
    // between exec and the post-spawn read would otherwise be stored as its
    // own baseline and never recognized.
    let oom_baseline = request.controls.cgroup.as_ref().and_then(|placement| {
        if !placement.path.is_absolute() {
            return None;
        }
        crate::cgroup_oom::read_oom_kill_count(&placement.path)
    });
    let (child, receipt) =
        crate::process_group::spawn_group_leader_owned(request, piped, deadline, detached)
            .map_err(|failure| group_failure(sequence, failure))?;
    let pid = child.id_for_words();
    children.insert(
        sequence,
        Owned {
            tree: None,
            child,
            closed: Arc::default(),
        },
    );
    #[cfg(test)]
    if let Some(hook) = AFTER_SPAWN.lock().unwrap().take() {
        hook();
    }
    if Instant::now() >= deadline {
        return Err(failed(
            &mut children,
            sequence,
            crate::process_group::spawn_timeout(),
            deadline,
        ));
    }
    let look_up = |children: &std::collections::BTreeMap<u64, Owned>| {
        children
            .get(&sequence)
            .map(|owned| crate::process_group::group_identity(&owned.child, deadline))
            .unwrap_or_else(|| Err(crate::process_group::spawn_timeout()))
    };
    #[cfg(test)]
    let identity = if injected(FAIL_IDENTITY) {
        Err(error("injected identity failure", "injected_identity"))
    } else {
        look_up(&children)
    };
    #[cfg(not(test))]
    let identity = look_up(&children);
    let (boot, start) = match identity {
        Ok(value) => value,
        Err(error) => return Err(failed(&mut children, sequence, error, deadline)),
    };
    let mut tree = super::identity::identity(
        &boot,
        pid,
        &start.to_string(),
        rustix::process::geteuid().as_raw(),
        sequence,
        crate::wall_now(),
    );
    if let Some((work, work_ref)) = work {
        tree.scope = work.scope.clone();
        tree.work_identity_ref = work_ref.to_owned();
        tree.owner_epoch = work.owner_epoch;
    }
    if Instant::now() >= deadline {
        return Err(failed(
            &mut children,
            sequence,
            crate::process_group::spawn_timeout(),
            deadline,
        ));
    }
    let Some(entry) = children.get_mut(&sequence) else {
        return Err(LaunchFailure::Uncertain {
            sequence,
            pid: Some(pid),
            closed: Arc::default(),
        });
    };
    let handle = if piped {
        match (
            entry.child.take_stdin(),
            entry.child.take_stdout(),
            entry.child.take_stderr(),
        ) {
            (Some(stdin), Some(stdout), Some(stderr)) => Some(ChildHandle {
                tree: tree.clone(),
                stdin: Box::new(stdin),
                stdout: Box::new(stdout),
                stderr: Box::new(stderr),
            }),
            _ => {
                return Err(failed(
                    &mut children,
                    sequence,
                    error("process pipes unavailable", "process_pipes_unavailable"),
                    deadline,
                ));
            }
        }
    } else {
        None
    };
    let child = children
        .remove(&sequence)
        .expect("pending child exists")
        .child;
    let cgroup = request.controls.cgroup.as_ref().and_then(|placement| {
        if !placement.path.is_absolute() {
            return None;
        }
        oom_baseline.map(|baseline| CgroupOomEvidence {
            path: placement.path.clone(),
            baseline,
        })
    });
    #[cfg(test)]
    let retained = if injected(FAIL_RETAIN) {
        Err(child)
    } else {
        super::retain_tree(tree.clone(), child, cgroup, deadline, &now)
    };
    #[cfg(not(test))]
    let retained = super::retain_tree(tree.clone(), child, cgroup, deadline, &now);
    match retained {
        Ok(()) => {
            if let Some(read) = receipt
                && let Some(slot) = super::lookup(&tree)
            {
                let _ = slot.receipt.set(read);
            }
            if request.controls.systemd_scope_oom && request.controls.cgroup.is_none() {
                let unit = request
                    .argv
                    .iter()
                    .take_while(|arg| *arg != "--")
                    .find_map(|arg| arg.strip_prefix("--unit="))
                    .filter(|unit| crate::scope_unit::is_own_unit(unit));
                let end = deadline.min(
                    Instant::now()
                        .checked_add(Duration::from_secs(5))
                        .unwrap_or(deadline),
                );
                if let Some(scope) = discover_scope_cgroup(pid, end).filter(|path| {
                    unit.is_some_and(|unit| {
                        path.file_name()
                            .and_then(|s| s.to_str())
                            .and_then(|s| s.strip_suffix(".scope"))
                            == Some(unit)
                    })
                }) {
                    if let Some(unit) = unit
                        && let Ok(start) = tree.root_start_identity.parse()
                        && let Some(cgroup) = crate::kill_tree::OwnedCgroup::open(pid, start, unit)
                        && let Some(slot) = super::lookup(&tree)
                    {
                        let _ = slot.cgroup.set(cgroup);
                    }
                    match work {
                        Some((identity, _)) => scope_watch::register_sampled(
                            tree.tree_id.clone(),
                            scope,
                            identity.agent_id.clone(),
                            std::path::PathBuf::from(&identity.scope.data_dir_identity),
                        ),
                        None => scope_watch::register(tree.tree_id.clone(), scope),
                    }
                } else if let Some(unit) = unit {
                    scope_watch::register_unit(tree.tree_id.clone(), format!("{unit}.scope"));
                }
            }
            Ok((tree, handle))
        }
        Err(child) => {
            children.insert(
                sequence,
                Owned {
                    tree: None,
                    child,
                    closed: Arc::default(),
                },
            );
            Err(failed(
                &mut children,
                sequence,
                crate::process_group::spawn_timeout(),
                deadline,
            ))
        }
    }
}

pub(super) fn spawn(request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
    let (_, handle) = launch(request, true, false)?;
    handle.ok_or_else(|| error("process pipes unavailable", "process_pipes_unavailable"))
}

pub(super) fn spawn_owned(request: &ProcessSpawnRequest) -> SpawnOutcome {
    spawn_piped(request, false)
}

pub(super) fn spawn_runner_turn(request: &ProcessSpawnRequest) -> SpawnOutcome {
    // Only the daemon -> session edge survives. The session's own children
    // still die with their host, including the sandbox and vendor.
    spawn_piped(request, true)
}

fn spawn_piped(request: &ProcessSpawnRequest, detached: bool) -> SpawnOutcome {
    let result = crate::process_group::spawn_deadline(&request.deadline)
        .map_err(LaunchFailure::Refused)
        .and_then(|deadline| {
            launch_before_owned(request, true, deadline, Instant::now, None, detached)
        });
    outcome(result)
}

pub(super) fn spawn_owned_scoped(
    request: &ProcessSpawnRequest,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    work_ref: &str,
) -> SpawnOutcome {
    let root = std::path::Path::new(&work.scope.data_dir_identity);
    let valid_root = root.is_absolute()
        && std::fs::canonicalize(root).is_ok_and(|path| path == root && path.is_dir());
    if work.scope.os != "linux"
        || work.scope.user_identity != format!("uid:{}", rustix::process::geteuid().as_raw())
        || work.scope.project_id.as_deref() != Some(work.project_id.as_str())
        || work.project_id.is_empty()
        || work.agent_id.is_empty()
        || work.run_id.is_empty()
        || work.session_id.is_empty()
        || work.attempt_id.is_empty()
        || work.runtime_id.is_empty()
        || work.mode.is_empty()
        || work.owner_epoch == 0
        || work_ref.is_empty()
        || !valid_root
    {
        let mut refusal = error("invalid scoped work identity", "scoped_work_invalid");
        refusal.code = ErrorCode::InvalidInput;
        return SpawnOutcome::Refused(refusal);
    }
    let result = crate::process_group::spawn_deadline(&request.deadline)
        .map_err(LaunchFailure::Refused)
        .and_then(|deadline| {
            launch_before_owned(
                request,
                true,
                deadline,
                Instant::now,
                Some((work, work_ref)),
                false,
            )
        });
    outcome(result)
}

fn outcome(
    result: Result<(ProcessTreeIdentity, Option<ChildHandle>), LaunchFailure>,
) -> SpawnOutcome {
    match result {
        Ok((_, Some(handle))) => SpawnOutcome::Started(handle),
        Ok((_, None)) => unreachable!("piped launch returns a handle"),
        Err(LaunchFailure::Refused(error)) => SpawnOutcome::Refused(error),
        Err(LaunchFailure::Uncertain {
            sequence,
            pid,
            closed,
        }) => SpawnOutcome::Uncertain {
            token: super::reconcile::issue(sequence, pid.unwrap_or(0), closed),
            root_pid: pid,
        },
    }
}

pub(super) fn spawn_detached(
    request: &ProcessSpawnRequest,
) -> Result<ProcessTreeIdentity, WeftonError> {
    launch(request, false, true).map(|(tree, _)| tree)
}

/// Attach mid-turn disk enforcement to a launched tree. The supervisor
/// thread walks the watched roots on its own cadence; a tree the registry
/// has already dropped keeps no watch.
pub(super) fn build_scratch(tree: &ProcessTreeIdentity, path: std::path::PathBuf) {
    scope_watch::build_scratch(&tree.tree_id, path);
}

pub(super) fn watch_disk(tree: &ProcessTreeIdentity, watch: &crate::space_disk::DiskWatch) {
    scope_watch::watch_disk(&tree.tree_id, watch.clone());
}

pub(super) fn wait_exit(
    tree: &ProcessTreeIdentity,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::Pid;
    use wefton_contracts::platform_records::ClockEvidence;
    let mut remaining = Duration::from_millis(deadline.remaining_ms);
    if matches!(
        deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) && let Some(absolute) = deadline.absolute_not_after_utc
    {
        remaining = remaining.min(
            absolute
                .duration_since(crate::wall_now())
                .unwrap_or_default(),
        );
    }
    let end = Instant::now()
        .checked_add(remaining)
        .ok_or_else(|| error("invalid wait deadline", "deadline_invalid"))?;
    // A contended pending registry with zero remaining budget stays
    // unavailable. With positive budget, an owned tree is observable through
    // its retained slot and a non-reaping wait alone, independently of any
    // unrelated launch holding the pending registry.
    if remaining.is_zero() && registry().try_lock().is_err() {
        return Err(error("root wait failed", "root_wait_unavailable"));
    }
    let mut pidfd = None;
    let mut try_pidfd = true;
    loop {
        {
            let map = match super::owned().try_lock() {
                Ok(map) => map,
                Err(_) if Instant::now() >= end => {
                    return Err(error("root wait failed", "root_wait_unavailable"));
                }
                Err(_) => {
                    std::thread::sleep(
                        end.saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(1)),
                    );
                    continue;
                }
            };
            let Some(slot) = map.get(&tree.tree_id).cloned() else {
                return Err(error("group identity unavailable", "cleanup_unconfirmed"));
            };
            drop(map);
            let guard = match slot.try_lock() {
                Ok(guard) => guard,
                Err(_) if Instant::now() >= end => {
                    return Err(error("root wait failed", "root_wait_unavailable"));
                }
                Err(_) => {
                    std::thread::sleep(
                        end.saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(1)),
                    );
                    continue;
                }
            };
            if guard.0 != *tree {
                return Err(error("group identity unavailable", "cleanup_unconfirmed"));
            }
            match guard.1.ended() {
                Ok(Some(status)) => {
                    use std::os::unix::process::ExitStatusExt;
                    let report =
                        crate::process_group::group_exit(tree.root_pid, status.into_raw())?;
                    return Ok(Some(wefton_execution_ports::process::ChildExit {
                        exit_code: report.exit_code,
                        signal: report.signal,
                    }));
                }
                Ok(None) => {}
                Err(_) => return Err(error("root wait failed", "root_wait_failed")),
            }
            let pid = i32::try_from(tree.root_pid)
                .ok()
                .and_then(Pid::from_raw)
                .ok_or_else(|| error("group identity unavailable", "cleanup_unconfirmed"))?;
            // The retained slot still owns the unreaped child here.
            if try_pidfd && !remaining.is_zero() {
                try_pidfd = false;
                if slot.pidfd.get().is_none()
                    && let Some(fd) = crate::proc_ref::open_poll_pidfd(pid)
                {
                    let _ = slot.pidfd.set(Arc::new(fd));
                }
                pidfd = slot.pidfd.get().cloned();
            }
        }
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        if let Some(fd) = pidfd.as_ref() {
            let timeout = Timespec {
                tv_sec: remaining.as_secs() as i64,
                tv_nsec: remaining.subsec_nanos().into(),
            };
            match poll(
                &mut [PollFd::new(fd.as_ref(), PollFlags::IN)],
                Some(&timeout),
            ) {
                Ok(0) => return Ok(None),
                Ok(_) | Err(rustix::io::Errno::INTR) => continue,
                Err(_) => pidfd = None,
            }
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};

    struct ChildGuard(Waited);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            crate::kill_tree::kill_tree(Some(&mut self.0), true);
            let _ = self.0.wait();
        }
    }

    fn exited_request() -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "/bin/sh".into(),
            argv: vec!["-c".into(), "exit 7".into()],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "independent-wait".into(),
                phase: "spawn".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }

    fn positive_deadline(ms: u64) -> PlatformDeadline {
        PlatformDeadline {
            operation_id: "independent-wait".into(),
            phase: "wait".into(),
            remaining_ms: ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        }
    }

    #[test]
    fn crprocess_06_independent_wait() {
        let tree = match spawn_owned(&exited_request()) {
            SpawnOutcome::Started(handle) => handle.tree,
            _ => panic!("owned spawn did not start"),
        };
        // The child exits at once; observe it with the non-reaping check so
        // the test does not depend on scheduling.
        let start = Instant::now();
        loop {
            match wait_exit(&tree, &positive_deadline(100)) {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(error) => panic!("uncontended wait must observe the exit: {error:?}"),
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "owned child never exited"
            );
        }
        // Hold only the pending launch registry for the entire budgeted wait,
        // as an unrelated launch does through scope discovery.
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let holder = std::thread::spawn(move || {
            let _guard = registry().lock().unwrap();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let observed = wait_exit(&tree, &positive_deadline(250));
        barrier.wait();
        match holder.join() {
            Ok(()) => {}
            Err(_) => panic!("registry holder panicked"),
        }
        match observed {
            Ok(Some(exit)) => assert_eq!(
                exit.exit_code,
                Some(7),
                "exited owned tree must report its exact code despite the held registry"
            ),
            Ok(None) => panic!(
                "exited owned tree must stay observable independently of pending launch B: still pending"
            ),
            Err(error) => panic!(
                "exited owned tree must stay observable independently of pending launch B: {error:?}"
            ),
        }
        // The tree remains owned and closes successfully afterwards.
        {
            let map = super::super::owned();
            let slot = map
                .lock()
                .unwrap()
                .remove(&tree.tree_id)
                .expect("slot must stay retained");
            let mut entry = slot.lock().unwrap();
            let end = Instant::now() + Duration::from_secs(5);
            match crate::process_group::close_group(&mut entry.1, TreeCloseMode::Cancel, end) {
                Ok(_) => {}
                Err(error) => panic!("close after independent wait must succeed: {error:?}"),
            }
        }
        match crate::process_group::live_descendants(&tree) {
            Ok(members) => assert!(
                members.is_empty(),
                "closed tree must have no live descendants"
            ),
            Err(error) => panic!("membership must stay readable: {error:?}"),
        }
    }

    #[test]
    fn crprocess_06_independent_wait_running() {
        let handle = spawn_plain();
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let holder = std::thread::spawn(move || {
            let _guard = registry().lock().unwrap();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let observed = wait_exit(&handle.tree, &positive_deadline(30));
        barrier.wait();
        holder.join().unwrap();
        close_slot(&handle.tree.tree_id);
        match observed {
            Ok(None) => {}
            Ok(Some(exit)) => panic!(
                "running owned tree must return Ok(None) when pending registry is held, got exit {:?}",
                exit.exit_code
            ),
            Err(error) => panic!(
                "running owned tree must return Ok(None) when pending registry is held: {error:?}"
            ),
        }
    }

    #[test]
    fn injected_identity_retain_and_close_failures_keep_owner() {
        struct FaultReset;
        impl Drop for FaultReset {
            fn drop(&mut self) {
                INJECT_SPAWN_FAULT.with(|fault| fault.set(0));
            }
        }
        let _reset = FaultReset;
        let request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "/bin/sleep".into(),
            argv: vec!["30".into()],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "fault-test".into(),
                phase: "spawn".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        for fault in [FAIL_IDENTITY | FAIL_CLOSE, FAIL_RETAIN | FAIL_CLOSE] {
            INJECT_SPAWN_FAULT.with(|value| value.set(fault));
            let (sequence, pid, token) = match spawn_owned(&request) {
                SpawnOutcome::Uncertain {
                    token,
                    root_pid: Some(pid),
                } => {
                    let seq = token
                        .0
                        .strip_prefix("native-pending:")
                        .unwrap()
                        .split(';')
                        .next()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap();
                    (seq, pid, token)
                }
                _ => panic!("injected post-spawn failure must remain uncertain"),
            };
            assert_eq!(
                OBSERVED_PENDING.with(|seen| seen.take()),
                Some((sequence, pid, true))
            );
            INJECT_SPAWN_FAULT.with(|value| value.set(0));
            for _ in 0..2 {
                assert!(matches!(
                    reconcile_uncertain(&token),
                    Reconciled::ClosedAbsent(_)
                ));
            }
            let previous_owner = SpawnReconcileToken(format!("{}-previous-owner", token.0));
            assert!(matches!(
                reconcile_uncertain(&previous_owner),
                Reconciled::StillPending
            ));
        }
        INJECT_SPAWN_FAULT.with(|value| value.set(FAIL_IDENTITY));
        assert!(matches!(spawn_owned(&request), SpawnOutcome::Refused(_)));
    }

    #[test]
    fn owned_outcomes_cover_uncertain_and_pre_spawn_failure() {
        struct MapGuard(BTreeMap<u64, Owned>);
        impl Drop for MapGuard {
            fn drop(&mut self) {
                for entry in self.0.values_mut() {
                    crate::kill_tree::kill_tree(Some(&mut entry.child), true);
                    let _ = entry.child.wait();
                }
            }
        }
        let mut cmd = std::process::Command::new("/bin/sleep");
        cmd.arg("30").env(
            crate::test_guard::MARKER_ENV,
            crate::test_guard::marker_value(),
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        let child = cmd.spawn().map(crate::reap::Waited::of_new).unwrap();
        let pid = child.id_for_words();
        let mut children = MapGuard(BTreeMap::from([(
            3,
            Owned {
                tree: None,
                child,
                closed: Arc::default(),
            },
        )]));
        let failure = failed(
            &mut children.0,
            3,
            error("retain", "retain"),
            Instant::now(),
        );
        let missing = failed(&mut children.0, 2, error("id", "id"), Instant::now());
        let registration = group_failure(
            1,
            (
                error("registration", "registration"),
                Some((pid, Arc::default())),
            ),
        );
        for failure in [registration, missing, failure] {
            match outcome(Err(failure)) {
                SpawnOutcome::Uncertain { token, .. } => {
                    assert!(token.0.contains("native-pending:"));
                    assert!(token.0.contains("group-cleanup:"));
                }
                _ => panic!("uncertain launch was misclassified"),
            }
        }
        let mut child = children.0.remove(&3).unwrap().child;
        let _ = child.kill();
        let _ = child.wait();
        let mut request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "/definitely/not/a/program".into(),
            argv: vec![],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "test".into(),
                phase: "test".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        assert!(matches!(spawn_owned(&request), SpawnOutcome::Refused(_)));
        request.command = "/bin/true".into();
        let handle = match spawn_owned(&request) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("clean spawn did not start"),
        };
        let map = super::super::owned();
        let slot = map.lock().unwrap().remove(&handle.tree.tree_id).unwrap();
        let mut entry = slot.lock().unwrap();
        use crate::process_group::close_group;
        let end = Instant::now() + Duration::from_secs(1);
        let _ = close_group(&mut entry.1, TreeCloseMode::Cancel, end);
    }

    fn placed_request(cgroup: Option<std::path::PathBuf>) -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls {
                stdio_null: false,
                cgroup: cgroup
                    .map(|path| wefton_execution_ports::process::CgroupPlacement { path }),
                inherited_fds: vec![],
                systemd_scope_oom: false,
            },
            command: "/bin/sleep".into(),
            argv: vec!["30".into()],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "oom-test".into(),
                phase: "spawn".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }

    fn close_slot(tree_id: &str) {
        let map = super::super::owned();
        let slot = map.lock().unwrap().remove(tree_id).unwrap();
        let mut entry = slot.lock().unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        let _ = crate::process_group::close_group(&mut entry.1, TreeCloseMode::Cancel, end);
    }

    #[test]
    fn sampled_watch_writes_usage_and_stops_after_five_at_cap() {
        let scratch = scratch_dir("wefton-sample-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-0000000000000009.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("pids.current"), "32\n").unwrap();
        std::fs::write(cgroup.join("pids.max"), "32\n").unwrap();
        std::fs::write(cgroup.join("pids.events"), "max 1\n").unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 0\n").unwrap();
        std::fs::write(cgroup.join("memory.current"), "7\n").unwrap();
        std::fs::write(cgroup.join("cgroup.procs"), "").unwrap();
        std::fs::write(cgroup.join("cgroup.kill"), "").unwrap();
        let data = scratch.path().join("data");
        // The sampler never creates data dirs, only usage files inside them.
        std::fs::create_dir_all(&data).unwrap();
        // Four samples at the cap: counted, tree untouched.
        let (samples, killed) = super::scope_watch::tick_for_test(
            cgroup.clone(),
            "agent_sample1",
            data.clone(),
            3,
            None,
        );
        assert_eq!((samples, killed), (4, None));
        assert_eq!(
            std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
            ""
        );
        // The fifth consecutive sample stops the tree and records why.
        let (samples, killed) = super::scope_watch::tick_for_test(
            cgroup.clone(),
            "agent_sample1",
            data.clone(),
            4,
            None,
        );
        assert_eq!(samples, 5);
        assert_eq!(killed.as_deref(), Some("processes"));
        assert_eq!(
            std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
            "1"
        );
        let body = std::fs::read_to_string(data.join("usage/spaces/agent_sample1.json")).unwrap();
        assert!(body.contains("\"pidsCurrent\":32"), "{body}");
        assert!(body.contains("\"pidsAtCapSamples\":5"), "{body}");
        assert!(body.contains("\"killedFor\":\"processes\""), "{body}");
        // Off the cap the counter resets.
        std::fs::write(cgroup.join("pids.current"), "3\n").unwrap();
        let (samples, _) = super::scope_watch::tick_for_test(
            cgroup.clone(),
            "agent_sample1",
            data.clone(),
            4,
            None,
        );
        assert_eq!(samples, 0);

        let usage = data.join("usage/spaces/agent_sample1.json");
        let final_sample = std::fs::read_to_string(&usage).unwrap();
        std::fs::remove_dir_all(&cgroup).unwrap();
        super::scope_watch::tick_for_test(cgroup, "agent_sample1", data, 0, None);
        assert_eq!(std::fs::read_to_string(usage).unwrap(), final_sample);
    }

    #[test]
    fn disk_watch_stops_tree_past_budget_and_records_why() {
        let scratch = scratch_dir("wefton-sample-disk-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000d.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("pids.current"), "1\n").unwrap();
        std::fs::write(cgroup.join("pids.max"), "32\n").unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 0\n").unwrap();
        std::fs::write(cgroup.join("memory.current"), "7\n").unwrap();
        std::fs::write(cgroup.join("cgroup.procs"), "").unwrap();
        std::fs::write(cgroup.join("cgroup.kill"), "").unwrap();
        let root = scratch.path().join("work");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("big.bin"), vec![0xABu8; 1 << 20]).unwrap();
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let killed = super::scope_watch::tick_for_test_disk(
            cgroup.clone(),
            "agent_disk",
            data.clone(),
            crate::space_disk::DiskWatch {
                roots: vec![crate::space_disk::DiskRoot {
                    kind: crate::space_disk::KIND_WORK.to_string(),
                    path: root,
                }],
                budget_bytes: 1,
                entries_limit: u64::MAX,
                ..crate::space_disk::DiskWatch::default()
            },
        );
        assert_eq!(killed.as_deref(), Some("disk"));
        assert_eq!(
            std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
            "1"
        );
        let body = std::fs::read_to_string(data.join("usage/spaces/agent_disk.json")).unwrap();
        assert!(body.contains("\"killedFor\":\"disk\""), "{body}");
    }

    fn diskfair_kept_watch_with(
        before: impl FnOnce(&std::path::Path),
        between: impl FnOnce(&std::path::Path),
    ) -> Option<String> {
        let scratch = scratch_dir("wefton-rvq-kept-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-00000000000000ee.scope");
        std::fs::create_dir(&cgroup).unwrap();
        for (f, v) in [
            ("pids.current", "1\n"),
            ("pids.max", "32\n"),
            ("memory.events", "oom_kill 0\n"),
            ("memory.current", "7\n"),
            ("cgroup.procs", ""),
            ("cgroup.kill", ""),
        ] {
            std::fs::write(cgroup.join(f), v).unwrap();
        }
        let root = scratch.path().join("kept");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("big.bin"), vec![0xABu8; 8 << 20]).unwrap();
        before(&root);
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let stop = super::scope_watch::ticks_for_test_disk(
            cgroup,
            "agent_rvq",
            data,
            crate::space_disk::DiskWatch {
                roots: vec![crate::space_disk::DiskRoot {
                    kind: crate::space_disk::KIND_KEPT_BUILDS.to_string(),
                    path: root.clone(),
                }],
                budget_bytes: 1 << 30,
                entries_limit: 10,
                kept: Some(crate::space_disk::KeptBuildBudget::new(
                    wefton_state_ports::filesystem::CargoCacheSettings {
                        project_bytes: Some(1 << 20),
                        total_bytes: None,
                        project_entries: Some(100),
                    },
                )),
                ..crate::space_disk::DiskWatch::default()
            },
            || {
                between(&root);
                true
            },
        );
        let unreadable = root.join("unreadable");
        if unreadable.exists() {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(unreadable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        stop
    }

    fn diskfair_kept_watch(growth: u64, empties: usize) -> Option<String> {
        diskfair_kept_watch_with(
            |_| {},
            |root| {
                std::fs::File::create(root.join("growth"))
                    .unwrap()
                    .set_len(growth)
                    .unwrap();
                for n in 0..empties {
                    std::fs::File::create(root.join(format!("e{n}"))).unwrap();
                }
            },
        )
    }

    #[test]
    fn diskfair_kept_watch_stops_new_depth_or_unreadability() {
        let deep = |root: &std::path::Path| {
            let deepest = (0..130).fold(root.to_owned(), |path, _| path.join("d"));
            std::fs::create_dir_all(deepest).unwrap();
        };
        let unreadable = |root: &std::path::Path| {
            use std::os::unix::fs::PermissionsExt as _;
            let folder = root.join("unreadable");
            std::fs::create_dir(&folder).unwrap();
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        };
        assert_eq!(
            diskfair_kept_watch_with(|_| {}, deep).as_deref(),
            Some("kept_build_depth")
        );
        assert_eq!(
            diskfair_kept_watch_with(|_| {}, unreadable).as_deref(),
            Some("kept_build_unreadable")
        );
        assert_eq!(diskfair_kept_watch_with(deep, |_| {}), None);
        assert_eq!(diskfair_kept_watch_with(unreadable, |_| {}), None);
    }

    #[test]
    fn diskfair_kept_watch_counts_growth_from_a_large_start() {
        assert_eq!(diskfair_kept_watch(1 << 20, 0), None);
        assert_eq!(
            diskfair_kept_watch(2 << 20, 0).as_deref(),
            Some("kept_builds")
        );
        assert_eq!(
            diskfair_kept_watch(0, 101).as_deref(),
            Some("kept_build_entries")
        );
    }

    #[test]
    fn disk_watch_stops_tree_at_the_byte_budget() {
        let scratch = scratch_dir("wefton-sample-disk-at-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000e.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("pids.current"), "1\n").unwrap();
        std::fs::write(cgroup.join("pids.max"), "32\n").unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 0\n").unwrap();
        std::fs::write(cgroup.join("memory.current"), "7\n").unwrap();
        std::fs::write(cgroup.join("cgroup.procs"), "").unwrap();
        std::fs::write(cgroup.join("cgroup.kill"), "").unwrap();
        let root = scratch.path().join("work");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("f.bin"), vec![0xABu8; 4096]).unwrap();
        // At the limit the turn ends: the budget is exactly the walk total.
        let roots = vec![crate::space_disk::DiskRoot {
            kind: crate::space_disk::KIND_WORK.to_string(),
            path: root,
        }];
        let total = crate::space_disk::walk_roots(
            &roots,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .total_allocated;
        assert!(total > 0);
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let killed = super::scope_watch::tick_for_test_disk(
            cgroup.clone(),
            "agent_disk_at",
            data,
            crate::space_disk::DiskWatch {
                roots,
                budget_bytes: total,
                entries_limit: u64::MAX,
                ..crate::space_disk::DiskWatch::default()
            },
        );
        assert_eq!(killed.as_deref(), Some("disk"));
        assert_eq!(
            std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
            "1"
        );
    }

    #[test]
    fn disk_watch_stops_tree_above_the_entry_cap_with_its_own_reason() {
        let scratch = scratch_dir("wefton-sample-disk-entries-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000f.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("pids.current"), "1\n").unwrap();
        std::fs::write(cgroup.join("pids.max"), "32\n").unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 0\n").unwrap();
        std::fs::write(cgroup.join("memory.current"), "7\n").unwrap();
        std::fs::write(cgroup.join("cgroup.procs"), "").unwrap();
        std::fs::write(cgroup.join("cgroup.kill"), "").unwrap();
        let root = scratch.path().join("work");
        std::fs::create_dir(&root).unwrap();
        for name in ["a", "b", "c", "d", "e"] {
            std::fs::write(root.join(name), [1u8]).unwrap();
        }
        // Six entries (the directory and five files), bytes far under; the pass stops at five.
        // budget: only the entry cap trips, with its own reason.
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let killed = super::scope_watch::tick_for_test_disk(
            cgroup.clone(),
            "agent_disk_entries",
            data.clone(),
            crate::space_disk::DiskWatch {
                roots: vec![crate::space_disk::DiskRoot {
                    kind: crate::space_disk::KIND_WORK.to_string(),
                    path: root,
                }],
                budget_bytes: 1 << 30,
                entries_limit: 5,
                ..crate::space_disk::DiskWatch::default()
            },
        );
        assert_eq!(killed.as_deref(), Some("disk_entries"));
        assert_eq!(
            std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
            "1"
        );
        let body =
            std::fs::read_to_string(data.join("usage/spaces/agent_disk_entries.json")).unwrap();
        assert!(body.contains("\"killedFor\":\"disk_entries\""), "{body}");
    }

    #[test]
    fn disk_watch_under_budget_leaves_tree_alone() {
        let scratch = scratch_dir("wefton-sample-disk-ok-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000e.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("pids.current"), "1\n").unwrap();
        std::fs::write(cgroup.join("pids.max"), "32\n").unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 0\n").unwrap();
        std::fs::write(cgroup.join("memory.current"), "7\n").unwrap();
        std::fs::write(cgroup.join("cgroup.procs"), "").unwrap();
        std::fs::write(cgroup.join("cgroup.kill"), "").unwrap();
        let root = scratch.path().join("work");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("small.bin"), vec![0xABu8; 1024]).unwrap();
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let killed = super::scope_watch::tick_for_test_disk(
            cgroup.clone(),
            "agent_disk_ok",
            data.clone(),
            crate::space_disk::DiskWatch {
                roots: vec![crate::space_disk::DiskRoot {
                    kind: crate::space_disk::KIND_WORK.to_string(),
                    path: root,
                }],
                budget_bytes: 1 << 30,
                entries_limit: u64::MAX,
                ..crate::space_disk::DiskWatch::default()
            },
        );
        assert_eq!(killed, None);
        assert_eq!(
            std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
            ""
        );
    }

    #[test]
    fn forced_tick_records_an_oom_inside_the_throttle_window() {
        let scratch = scratch_dir("wefton-sample-force-");
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000a.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 1\n").unwrap();
        std::fs::write(cgroup.join("memory.current"), "7\n").unwrap();
        std::fs::write(cgroup.join("pids.current"), "1\n").unwrap();
        std::fs::write(cgroup.join("pids.max"), "32\n").unwrap();
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        // A normal tick 100 ms after the last sample writes nothing.
        super::scope_watch::tick_for_test_full(
            cgroup.clone(),
            "agent_forced",
            data.clone(),
            0,
            None,
            Duration::from_millis(100),
            false,
            None,
        );
        assert!(!data.join("usage/spaces/agent_forced.json").exists());
        // A forced tick (fresh OOM latch) records the OOM through the same
        // window.
        super::scope_watch::tick_for_test_full(
            cgroup,
            "agent_forced",
            data.clone(),
            0,
            None,
            Duration::from_millis(100),
            true,
            None,
        );
        let body = std::fs::read_to_string(data.join("usage/spaces/agent_forced.json")).unwrap();
        assert!(body.contains("\"oomKill\":1"), "{body}");
        // Revert check: without the force flag the OOM inside the window is
        // dropped when the watch retires.
    }

    #[test]
    fn retire_flush_keeps_new_breaches_and_never_clobbers() {
        use crate::space_observe::CgroupSample;
        let scratch = scratch_dir("wefton-sample-flush-");
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        // A new OOM that landed after the last tick is flushed on retire,
        // merged over the last written sample.
        let cgroup = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000b.scope");
        std::fs::create_dir(&cgroup).unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 2\n").unwrap();
        std::fs::write(cgroup.join("pids.events"), "max 1\n").unwrap();
        let last = CgroupSample {
            oom_kill: Some(1),
            ..CgroupSample::default()
        };
        super::scope_watch::flush_for_test(cgroup, "agent_flush1", data.clone(), Some(last));
        let body = std::fs::read_to_string(data.join("usage/spaces/agent_flush1.json")).unwrap();
        assert!(body.contains("\"oomKill\":2"), "{body}");
        assert!(body.contains("\"pidsMaxEvents\":1"), "{body}");
        // A removed cgroup (all gaps) writes nothing over a recorded OOM.
        let gone = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000c.scope");
        let last = CgroupSample {
            oom_kill: Some(3),
            ..CgroupSample::default()
        };
        super::scope_watch::flush_for_test(gone, "agent_flush2", data.clone(), Some(last));
        assert!(!data.join("usage/spaces/agent_flush2.json").exists());
        // A zero-only read writes nothing either: it must not freshen a
        // dead tree back to life.
        let quiet = scratch
            .path()
            .join("wefton-bwrap-9-9-000000000000000d.scope");
        std::fs::create_dir(&quiet).unwrap();
        std::fs::write(quiet.join("memory.events"), "oom_kill 0\n").unwrap();
        super::scope_watch::flush_for_test(quiet, "agent_flush3", data.clone(), None);
        assert!(!data.join("usage/spaces/agent_flush3.json").exists());
        // Revert check: flushing unconditionally clobbers the recorded
        // oomKill with null or re-freshens dead trees with zeros.
    }

    #[test]
    fn crprocess_06_early_oom() {
        struct HookReset;
        impl Drop for HookReset {
            fn drop(&mut self) {
                *AFTER_SPAWN.lock().unwrap() = None;
            }
        }
        let _reset = HookReset;
        let scratch = scratch_dir("wefton-oom-early-");
        let dir = scratch.path().to_path_buf();
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        // A 0-to-1 transition inside the launch window (after the child
        // exists, before the parent retains the tree) is a new OOM.
        std::fs::write(dir.join("memory.events"), "oom_kill 0\n").unwrap();
        *AFTER_SPAWN.lock().unwrap() = Some(Box::new({
            let dir = dir.clone();
            move || {
                std::fs::write(dir.join("memory.events"), "oom_kill 1\n").unwrap();
            }
        }));
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        assert!(
            oom_killed(&handle.tree),
            "an OOM during launch must not hide in the starting counter"
        );
        close_slot(&handle.tree.tree_id);
        // An unchanged historical count is not a new OOM.
        std::fs::write(dir.join("memory.events"), "low 0\noom_kill 2\n").unwrap();
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        assert!(
            !oom_killed(&handle.tree),
            "an unchanged counter must not report an OOM"
        );
        close_slot(&handle.tree.tree_id);
        // An unavailable baseline stays negative even with a later count.
        std::fs::remove_file(dir.join("memory.events")).unwrap();
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        std::fs::write(dir.join("memory.events"), "oom_kill 5\n").unwrap();
        assert!(
            !oom_killed(&handle.tree),
            "a later count is not an OOM when no baseline was observed"
        );
        close_slot(&handle.tree.tree_id);
        scratch.close().unwrap();
    }

    // A scratch directory that is removed when the test ends, on success
    // and when an assertion unwinds alike.
    fn scratch_dir(prefix: &str) -> tempfile::TempDir {
        tempfile::Builder::new().prefix(prefix).tempdir().unwrap()
    }

    fn plain_request() -> ProcessSpawnRequest {
        ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "/bin/sleep".into(),
            argv: vec!["30".into()],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "watch-test".into(),
                phase: "spawn".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }

    fn spawn_plain() -> ChildHandle {
        match spawn_owned(&plain_request()) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("plain spawn did not start"),
        }
    }

    fn open_targets() -> Vec<std::path::PathBuf> {
        let mut targets = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
            return targets;
        };
        for entry in entries.flatten() {
            if let Ok(target) = std::fs::read_link(entry.path()) {
                targets.push(target);
            }
        }
        targets
    }

    #[test]
    fn crprocess_06_watch_retry() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                scope_watch::reset_for_test();
            }
        }
        let _reset = Reset;
        scope_watch::reset_for_test();
        let scratch = scratch_dir("wefton-watch-retry-");
        let base = scratch.path().to_path_buf();
        for name in ["a", "b", "c"] {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cgroup.events"), "populated 0\n").unwrap();
            std::fs::write(dir.join("memory.events"), "oom_kill 0\n").unwrap();
        }
        let ha = spawn_plain();
        let hb = spawn_plain();
        // Exactly one injected spawn failure: the first watch is kept with
        // its readable events file but no worker runs yet.
        scope_watch::fail_next_spawn_for_test();
        scope_watch::register(ha.tree.tree_id.clone(), base.join("a"));
        assert!(
            scope_watch::registered_for_test(&ha.tree.tree_id),
            "failed registration must keep the watch readable"
        );
        assert_eq!(scope_watch::spawn_attempts_for_test(), 1);
        // The next registration recovers: exactly one worker starts.
        scope_watch::register(hb.tree.tree_id.clone(), base.join("b"));
        assert_eq!(
            scope_watch::spawn_attempts_for_test(),
            2,
            "recovery must start a single watcher"
        );
        // Closing both trees retires their entries and event files.
        close_slot(&ha.tree.tree_id);
        close_slot(&hb.tree.tree_id);
        let start = Instant::now();
        while scope_watch::registered_for_test(&ha.tree.tree_id)
            || scope_watch::registered_for_test(&hb.tree.tree_id)
        {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "retired watches must be pruned"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        for name in ["a", "b"] {
            let events = base.join(name).join("cgroup.events");
            assert!(
                !open_targets().contains(&events),
                "retired watch must release its events file"
            );
        }
        // A later registration reuses the single worker and latches a later
        // increment; closing retires it as well.
        let hc = spawn_plain();
        scope_watch::register(hc.tree.tree_id.clone(), base.join("c"));
        assert_eq!(
            scope_watch::spawn_attempts_for_test(),
            2,
            "no second worker may start"
        );
        std::fs::write(base.join("c").join("memory.events"), "oom_kill 1\n").unwrap();
        let start = Instant::now();
        while !oom_killed(&hc.tree) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "worker must latch the later increment"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        close_slot(&hc.tree.tree_id);
        let start = Instant::now();
        while scope_watch::registered_for_test(&hc.tree.tree_id) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "closed watch must be retired"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        scratch.close().unwrap();
    }

    #[test]
    fn real_iso_scope_oom_is_reported_when_the_watcher_is_late() {
        let usable = std::process::Command::new("/usr/bin/systemd-run")
            .args(["--user", "--scope", "--quiet", "true"])
            .status()
            .is_ok_and(|status| status.success());
        if !usable {
            eprintln!("SKIP late watcher: no user scope on this host");
            return;
        }
        let mut request = placed_request(None);
        request.controls.systemd_scope_oom = true;
        request.command = "/usr/bin/systemd-run".into();
        let hog = "import time\ntime.sleep(1)\nb=[]\nwhile True: b.append(bytearray(b'x')*(1<<20))";
        request.argv = [
            "--user",
            "--scope",
            "--quiet",
            &format!("--unit=wefton-bwrap-{}-1-late", std::process::id()),
            "-p",
            "MemoryMax=50M",
            "-p",
            "MemorySwapMax=0",
            "--",
            "/usr/bin/python3",
            "-c",
            hog,
        ]
        .map(str::to_owned)
        .into();
        // systemd-run reaches the user manager through these.
        for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Ok(value) = std::env::var(name) {
                request.environment.insert(name.to_owned(), value);
            }
        }
        // The watcher is held from before the launch until the scope is gone.
        scope_watch::HOLD.store(true, std::sync::atomic::Ordering::Release);
        let SpawnOutcome::Started(handle) = spawn_owned(&request) else {
            panic!("scope spawn did not start");
        };
        let scope = scope_watch::path_for_test(&handle.tree.tree_id).expect("scope is watched");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while scope.exists() {
            assert!(std::time::Instant::now() < until, "the scope never ended");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        scope_watch::HOLD.store(false, std::sync::atomic::Ordering::Release);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut seen = oom_killed(&handle.tree);
        while !seen && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
            seen = oom_killed(&handle.tree);
        }
        close_slot(&handle.tree.tree_id);
        assert!(seen, "the scope's OOM was lost: the watcher came too late");
    }

    /// Whether this host runs a systemd user manager that takes scopes.
    fn rv8_user_scope() -> bool {
        std::process::Command::new("/usr/bin/systemd-run")
            .args(["--user", "--scope", "--quiet", "true"])
            .status()
            .is_ok_and(|status| status.success())
    }

    /// A scoped sleep of `secs`, like the reviewer's: the scope is the
    /// tree's cgroup, `tag` keeps parallel tests apart.
    fn rv8_scoped_request(tag: &str, secs: &str) -> ProcessSpawnRequest {
        let mut request = placed_request(None);
        request.controls.systemd_scope_oom = true;
        request.command = "/usr/bin/systemd-run".into();
        let unique = format!(
            "{}-{tag}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|age| age.as_nanos())
                .unwrap_or(0),
        );
        request.argv = [
            "--user",
            "--scope",
            "--quiet",
            &format!("--unit=wefton-bwrap-{}-1-{unique}", std::process::id()),
            "--",
            "/bin/sleep",
            secs,
        ]
        .map(str::to_owned)
        .into();
        // systemd-run reaches the user manager through these.
        for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Ok(value) = std::env::var(name) {
                request.environment.insert(name.to_owned(), value);
            }
        }
        request
    }

    fn rv8_close(
        tree: &ProcessTreeIdentity,
        mode: TreeCloseMode,
        remaining_ms: u64,
        cancel_ref: &str,
    ) -> wefton_contracts::platform_tree_records::TreeCloseRequest {
        wefton_contracts::platform_tree_records::TreeCloseRequest {
            interface_revision: "r".into(),
            schema_version: 1,
            request_id: "rv8".into(),
            scope: tree.scope.clone(),
            reason_code: "rv8".into(),
            tree: tree.clone(),
            mode,
            cancel_ref: cancel_ref.into(),
            reason: "rv8".into(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "rv8".into(),
                phase: "rv8".into(),
                remaining_ms,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
            },
        }
    }

    /// Whoever the owner is by then, a live tree left behind is ended on
    /// the way out: no test leaves a sleep behind, green or red.
    struct Rv8Guard {
        port: crate::tree_supervision::NativeTreeSupervisor,
        tree: ProcessTreeIdentity,
    }

    impl Drop for Rv8Guard {
        fn drop(&mut self) {
            use wefton_execution_ports::process::ProcessPort as _;
            let close = rv8_close(&self.tree, TreeCloseMode::Cancel, 5_000, "");
            let _ = self.port.close_tree(&close);
        }
    }

    fn rv8_gone(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_err()
    }

    fn rv8_has_cgroup(tree: &ProcessTreeIdentity) -> bool {
        crate::tree_supervision::lookup(tree).is_some_and(|slot| slot.cgroup.get().is_some())
    }

    #[test]
    fn real_iso_scoped_drain_close_is_reaped_by_the_left_over_worker() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;
        use wefton_execution_ports::process::ProcessPort as _;
        if !rv8_user_scope() {
            eprintln!("SKIP scoped drain reap: no user scope on this host");
            return;
        }
        let port = crate::tree_supervision::native_tree_supervisor(false);
        let SpawnOutcome::Started(handle) = spawn_owned(&rv8_scoped_request("drainreap", "3"))
        else {
            panic!("scope spawn did not start");
        };
        let pid = handle.tree.root_pid;
        assert!(pid > 1);
        assert!(rv8_has_cgroup(&handle.tree), "the scope is the test");
        let _guard = Rv8Guard {
            port: port.clone(),
            tree: handle.tree.clone(),
        };
        let began = Instant::now();
        let result = port
            .close_tree(&rv8_close(&handle.tree, TreeCloseMode::Drain, 200, ""))
            .unwrap();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        let limit = began + Duration::from_secs(45);
        while !rv8_gone(pid) {
            assert!(Instant::now() < limit, "the ended root stayed a zombie");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn real_iso_cancel_scope_not_drained_in_time_is_ended_by_the_worker() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;
        use wefton_execution_ports::process::ProcessPort as _;
        if !rv8_user_scope() {
            eprintln!("SKIP cancel handover: no user scope on this host");
            return;
        }
        let port = crate::tree_supervision::native_tree_supervisor(false);
        let SpawnOutcome::Started(handle) = spawn_owned(&rv8_scoped_request("cancelown", "300"))
        else {
            panic!("scope spawn did not start");
        };
        let pid = handle.tree.root_pid;
        assert!(pid > 1);
        assert!(rv8_has_cgroup(&handle.tree), "the scope is the test");
        let _guard = Rv8Guard {
            port: port.clone(),
            tree: handle.tree.clone(),
        };
        // No budget at all: the close cannot drain in time, so the live
        // tree is handed over and the worker ends it.
        let result = port
            .close_tree(&rv8_close(&handle.tree, TreeCloseMode::Cancel, 0, ""))
            .unwrap();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        let limit = Instant::now() + Duration::from_secs(30);
        while !rv8_gone(pid) {
            assert!(Instant::now() < limit, "the live tree was never ended");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn real_iso_drain_close_takes_no_floor_on_a_scoped_tree() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;
        use wefton_execution_ports::process::ProcessPort as _;
        if !rv8_user_scope() {
            eprintln!("SKIP drain floor: no user scope on this host");
            return;
        }
        let port = crate::tree_supervision::native_tree_supervisor(false);
        let SpawnOutcome::Started(handle) = spawn_owned(&rv8_scoped_request("drainfloor", "300"))
        else {
            panic!("scope spawn did not start");
        };
        assert!(rv8_has_cgroup(&handle.tree), "the scope is the test");
        let _guard = Rv8Guard {
            port: port.clone(),
            tree: handle.tree.clone(),
        };
        let began = Instant::now();
        let result = port
            .close_tree(&rv8_close(&handle.tree, TreeCloseMode::Drain, 200, ""))
            .unwrap();
        let took = began.elapsed();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        assert!(
            took < Duration::from_millis(1500),
            "a drain never takes the 2 s floor: {took:?}"
        );
    }

    #[test]
    fn real_iso_cancel_close_floors_only_the_last_reap() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;
        use wefton_execution_ports::process::ProcessPort as _;
        if !rv8_user_scope() {
            eprintln!("SKIP cancel floor: no user scope on this host");
            return;
        }
        let port = crate::tree_supervision::native_tree_supervisor(false);
        // The stand-in never ends: the floor waits, then hands over; the
        // close itself ends nothing.
        let SpawnOutcome::Started(stand) = spawn_owned(&rv8_scoped_request("floorstand", "300"))
        else {
            panic!("scope spawn did not start");
        };
        assert!(rv8_has_cgroup(&stand.tree), "the scope is the test");
        let _guard_stand = Rv8Guard {
            port: port.clone(),
            tree: stand.tree.clone(),
        };
        let result = port
            .close_tree(&rv8_close(&stand.tree, TreeCloseMode::Cancel, 0, ""))
            .unwrap();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        assert!(
            !rv8_gone(stand.tree.root_pid),
            "the floor waits for the reap, it never kills"
        );
        // This one ends by itself inside the floor: the close reaps it.
        let SpawnOutcome::Started(short) = spawn_owned(&rv8_scoped_request("floorreap", "1"))
        else {
            panic!("scope spawn did not start");
        };
        assert!(rv8_has_cgroup(&short.tree), "the scope is the test");
        let _guard_short = Rv8Guard {
            port: port.clone(),
            tree: short.tree.clone(),
        };
        let result = port
            .close_tree(&rv8_close(&short.tree, TreeCloseMode::Cancel, 0, ""))
            .unwrap();
        assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
    }

    #[test]
    fn real_iso_cancel_during_drain_close_is_seen_within_the_wait() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;
        use wefton_execution_ports::process::ProcessPort as _;
        if !rv8_user_scope() {
            eprintln!("SKIP cancel wait: no user scope on this host");
            return;
        }
        let supervisor = crate::tree_supervision::native_tree_supervisor(false);
        let fired = Arc::new(AtomicBool::new(false));
        let port = supervisor
            .with_launch_cancellation("rv8/cancel", fired.clone())
            .expect("scoped port");
        let SpawnOutcome::Started(handle) = spawn_owned(&rv8_scoped_request("cancelwait", "300"))
        else {
            panic!("scope spawn did not start");
        };
        assert!(rv8_has_cgroup(&handle.tree), "the scope is the test");
        let _guard = Rv8Guard {
            port: supervisor.clone(),
            tree: handle.tree.clone(),
        };
        let pid = handle.tree.root_pid;
        let closer = std::thread::spawn(move || {
            port.close_tree(&rv8_close(
                &handle.tree,
                TreeCloseMode::Drain,
                30_000,
                "rv8/cancel",
            ))
        });
        std::thread::sleep(Duration::from_millis(100));
        fired.store(true, Ordering::Release);
        let began = Instant::now();
        let result = closer.join().expect("closer runs").unwrap();
        assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
        assert!(rv8_gone(pid), "a cancelled drain ends the tree");
        // Seen within the 50 ms waits, not at the next 2 s mark.
        assert!(
            began.elapsed() < Duration::from_millis(1500),
            "cancellation must be seen every 50 ms"
        );
    }

    #[test]
    fn real_iso_cancel_seen_while_the_slot_lock_is_held_hands_over_an_end() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;
        use wefton_execution_ports::process::ProcessPort as _;
        if !rv8_user_scope() {
            eprintln!("SKIP lock cancel: no user scope on this host");
            return;
        }
        let supervisor = crate::tree_supervision::native_tree_supervisor(false);
        let fired = Arc::new(AtomicBool::new(false));
        let port = supervisor
            .with_launch_cancellation("rv8/lockcancel", fired.clone())
            .expect("scoped port");
        let SpawnOutcome::Started(handle) = spawn_owned(&rv8_scoped_request("lockcancel", "300"))
        else {
            panic!("scope spawn did not start");
        };
        assert!(rv8_has_cgroup(&handle.tree), "the scope is the test");
        let _guard = Rv8Guard {
            port: supervisor.clone(),
            tree: handle.tree.clone(),
        };
        let pid = handle.tree.root_pid;
        let slot = crate::tree_supervision::lookup(&handle.tree).expect("retained");
        let held = slot.lock().unwrap();
        let closer = std::thread::spawn(move || {
            port.close_tree(&rv8_close(
                &handle.tree,
                TreeCloseMode::Drain,
                500,
                "rv8/lockcancel",
            ))
        });
        std::thread::sleep(Duration::from_millis(100));
        fired.store(true, Ordering::Release);
        let result = closer.join().expect("closer runs").unwrap();
        assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
        drop(held);
        // The handover carries the cancel: the worker ends the live tree
        // instead of only waiting for its end.
        let limit = Instant::now() + Duration::from_secs(30);
        while !rv8_gone(pid) {
            assert!(
                Instant::now() < limit,
                "the worker only reaped, never ended"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn oom_killed_follows_placed_cgroup_counter_against_baseline() {
        let scratch = scratch_dir("wefton-oom-placed-");
        let dir = scratch.path().to_path_buf();
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill 0\n").unwrap();
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        assert!(
            !oom_killed(&handle.tree),
            "no counter increase means no OOM claimed"
        );
        std::fs::write(dir.join("memory.events"), "low 0\noom_kill 2\n").unwrap();
        assert!(
            oom_killed(&handle.tree),
            "counter increase over baseline is platform OOM evidence"
        );
        close_slot(&handle.tree.tree_id);
        scratch.close().unwrap();
    }

    #[test]
    fn oom_killed_false_when_baseline_was_unavailable() {
        let scratch = scratch_dir("wefton-oom-nobase-");
        let dir = scratch.path().to_path_buf();
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill invalid\n").unwrap();
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        std::fs::write(dir.join("memory.events"), "oom_kill 5\n").unwrap();
        assert!(
            !oom_killed(&handle.tree),
            "a later valid counter is not an OOM when no baseline was observed"
        );
        close_slot(&handle.tree.tree_id);
        scratch.close().unwrap();
    }

    #[test]
    fn oom_killed_requires_valid_baseline_and_increase() {
        let scratch = scratch_dir("wefton-oom-brokenbase-");
        let dir = scratch.path().to_path_buf();
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill broken\n").unwrap();
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        std::fs::write(dir.join("memory.events"), "oom_kill 5\n").unwrap();
        assert!(
            !oom_killed(&handle.tree),
            "malformed baseline plus valid later count claims no OOM"
        );
        close_slot(&handle.tree.tree_id);
        scratch.close().unwrap();
        let scratch = scratch_dir("wefton-oom-validup-");
        let dir = scratch.path().to_path_buf();
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill 2\n").unwrap();
        let handle = match spawn_owned(&placed_request(Some(dir.clone()))) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("placed spawn did not start"),
        };
        std::fs::write(dir.join("memory.events"), "oom_kill 3\n").unwrap();
        assert!(
            oom_killed(&handle.tree),
            "higher valid count over a valid baseline is platform OOM evidence"
        );
        close_slot(&handle.tree.tree_id);
        scratch.close().unwrap();
    }

    #[test]
    fn scope_parse_accepts_only_foreign_scopes() {
        let mine = "0::/user.slice/user-1000.slice/session-9.scope";
        assert_eq!(
            parse_scope_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/run-x.scope\n",
                mine
            ),
            Some(std::path::PathBuf::from(
                "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-x.scope"
            ))
        );
        assert_eq!(parse_scope_cgroup(mine, mine), None);
        assert_eq!(
            parse_scope_cgroup("0::/user.slice/user-1000.slice/user@1000.service\n", mine),
            None
        );
        assert_eq!(parse_scope_cgroup("1:memory:/docker/abc\n", mine), None);
        assert_eq!(parse_scope_cgroup("", mine), None);
        assert_eq!(
            parse_scope_cgroup("0::/user.slice/../../run-x.scope\n", mine),
            None
        );
    }

    #[test]
    fn oom_killed_false_without_placement_or_slot() {
        let handle = match spawn_owned(&placed_request(None)) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("plain spawn did not start"),
        };
        assert!(
            !oom_killed(&handle.tree),
            "unplaced trees carry no OOM evidence"
        );
        let mut missing = handle.tree.clone();
        missing.tree_id = "no-such-tree".into();
        assert!(!oom_killed(&missing), "unknown trees claim no OOM");
        close_slot(&handle.tree.tree_id);
    }

    #[test]
    fn expired_post_launch_cleanup_retains_child() {
        struct OwnedGuard(BTreeMap<u64, Owned>);
        impl Drop for OwnedGuard {
            fn drop(&mut self) {
                for entry in self.0.values_mut() {
                    crate::kill_tree::kill_tree(Some(&mut entry.child), true);
                    let _ = entry.child.wait();
                }
            }
        }
        let child = match std::process::Command::new("/bin/true")
            .spawn()
            .map(crate::reap::Waited::of_new)
        {
            Ok(child) => child,
            Err(error) => panic!("spawn failed: {error}"),
        };
        let pid = child.id_for_words();
        let mut children = OwnedGuard(BTreeMap::from([(
            7,
            Owned {
                tree: None,
                child,
                closed: Arc::default(),
            },
        )]));
        let request_deadline = PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 0,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        };
        let deadline = match crate::process_group::spawn_deadline(&request_deadline) {
            Ok(deadline) => deadline,
            Err(error) => panic!("deadline failed: {error:?}"),
        };
        let result = fail_owned_with(
            &mut children.0,
            7,
            error("original", "original"),
            deadline,
            || deadline,
        );
        assert_eq!(result, cleanup_unconfirmed(pid));
        assert_eq!(
            children.0.get(&7).map(|entry| entry.child.id_for_words()),
            Some(pid)
        );
    }

    #[test]
    fn registry_contention_obeys_injected_deadline() {
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let thread = std::thread::spawn(move || {
            let _guard = owned();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let mut reads = 0;
        let result = crate::process_group::lock_before(registry(), || {
            reads += 1;
            reads == 2
        });
        match result {
            None => {}
            Some(_) => panic!("contended registry was acquired"),
        }
        barrier.wait();
        match thread.join() {
            Ok(()) => {}
            Err(_) => panic!("registry holder panicked"),
        }
        assert_eq!(reads, 2);
    }

    #[test]
    fn launch_caller_obeys_injected_deadline() {
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let thread = std::thread::spawn(move || {
            let _guard = owned();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let deadline = Instant::now() + Duration::from_secs(1);
        let reads = std::cell::Cell::new(0);
        let request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "/bin/true".into(),
            argv: vec![],
            cwd: std::env::temp_dir(),
            environment: Default::default(),
            deadline: PlatformDeadline {
                operation_id: "test".into(),
                phase: "test".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let result = launch_before_owned(
            &request,
            false,
            deadline,
            || {
                reads.set(reads.get() + 1);
                if reads.get() >= 3 {
                    deadline
                } else {
                    deadline - Duration::from_secs(1)
                }
            },
            None,
            false,
        )
        .map_err(legacy);
        assert!(
            matches!(result, Err(ref error) if *error == crate::process_group::spawn_timeout())
        );
        barrier.wait();
        assert!(thread.join().is_ok());
        assert_eq!(reads.get(), 3);
        let expired =
            crate::process_group::spawn_group_leader_with_stdio(&request, false, Instant::now());
        assert!(
            matches!(expired, Err(ref error) if *error == crate::process_group::spawn_timeout())
        );
    }

    #[test]
    fn expired_wait_reports_unavailable_when_registry_is_held() {
        let mut child = ChildGuard(
            match std::process::Command::new("/bin/true")
                .spawn()
                .map(crate::reap::Waited::of_new)
            {
                Ok(child) => child,
                Err(error) => panic!("spawn failed: {error}"),
            },
        );
        let pid = child.0.id_for_words();
        let raw_pid = match i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            Some(pid) => pid,
            None => panic!("invalid pid"),
        };
        let flags = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT;
        match rustix::process::waitid(rustix::process::WaitId::Pid(raw_pid), flags) {
            Ok(Some(status)) => assert_eq!(status.exit_status(), Some(0)),
            _ => panic!("root exit was not observed"),
        }
        let tree = super::super::identity::identity("boot", pid, "1", 0, 1, std::time::UNIX_EPOCH);
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let thread = std::thread::spawn(move || {
            let _guard = owned();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let deadline = PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 0,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        };
        let result = wait_exit(&tree, &deadline);
        barrier.wait();
        match thread.join() {
            Ok(()) => {}
            Err(_) => panic!("registry holder panicked"),
        }
        match result {
            Err(actual) => assert_eq!(actual, error("root wait failed", "root_wait_unavailable")),
            Ok(_) => panic!("expected unavailable observation"),
        }
        match child.0.wait() {
            Ok(status) => assert_eq!(status.code(), Some(0)),
            Err(error) => panic!("reap failed: {error}"),
        }
    }
}

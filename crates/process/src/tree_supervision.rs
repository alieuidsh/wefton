#[cfg(target_os = "linux")]
mod cross_process;
#[cfg(target_os = "linux")]
mod identity;
#[cfg(target_os = "linux")]
pub(crate) mod native;
#[cfg(target_os = "linux")]
mod reconcile;
#[cfg(all(feature = "test-runtime", target_os = "linux"))]
pub mod test_owner;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(windows)]
pub use windows::{RetainedExitObservation, observe_retained_exit};

#[derive(Debug, Clone)]
pub struct NativeTreeSupervisor {
    _sampled_fallback_permitted: bool,
    cancellation: Option<CancellationSignal>,
}

pub fn native_tree_supervisor(
    _sampled_fallback_permitted: bool,
) -> crate::tree_supervision::NativeTreeSupervisor {
    NativeTreeSupervisor {
        _sampled_fallback_permitted,
        cancellation: None,
    }
}

/// Only an installed holder can add one hop before Bubblewrap. Its
/// retained tree, executable and one direct child must all agree.
#[cfg(target_os = "linux")]
pub fn scope_holder_child(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    child: u32,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    if child <= 1 || tree.root_pid <= 1 {
        return false;
    }
    let Some(slot) = lookup(tree).filter(|s| s.identity == *tree && s.receipt.get().is_some())
    else {
        return false;
    };
    let Ok(guard) = slot.try_lock() else {
        return false;
    };
    if !still_ours(&guard) || native::child_pids(tree.root_pid) != [child] {
        return false;
    }
    let Ok(holder) = std::fs::metadata(format!("/proc/{}/exe", tree.root_pid)) else {
        return false;
    };
    std::fs::metadata("/proc/self/exe")
        .is_ok_and(|me| me.dev() == holder.dev() && me.ino() == holder.ino())
}

/// Attach a notice only to the retained, verified tree of this launch.
#[cfg(target_os = "linux")]
pub fn watch_memory_for_tree(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    notify: impl Fn() -> bool + Send + Sync + 'static,
) {
    if let Some(slot) = lookup(tree).filter(|s| s.identity == *tree) {
        let _ = slot.memory_notice.set(Box::new(notify));
        report_memory_for_tree(tree);
    }
}

/// A final observation before a stream drain or close retires the tree.
#[cfg(target_os = "linux")]
pub fn report_memory_for_tree(tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) {
    if native::oom_killed(tree)
        && let Some(slot) = lookup(tree).filter(|s| s.identity == *tree)
    {
        slot.notify_memory();
    }
}

/// Read the observed limit and amount before the launch's scope is retired.
#[cfg(target_os = "linux")]
pub fn recorded_limit_stop(tree_id: &str) -> Option<wefton_execution_ports::process::LimitStop> {
    native::recorded_limit_stop(tree_id)
}

/// Use the verified launch's private Cargo target as its build-budget root.
#[cfg(target_os = "linux")]
pub fn watch_build_scratch_for_tree(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    path: std::path::PathBuf,
) {
    native::build_scratch(tree, path);
}

/// Attach mid-turn disk enforcement to a launched tree: while the tree
/// lives, the supervisor stops it once the watched roots exceed the
/// budget. A no-op off Linux and for unknown trees.
pub fn watch_disk_for_tree(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    watch: &crate::space_disk::DiskWatch,
) {
    #[cfg(target_os = "linux")]
    {
        native::watch_disk(tree, watch);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (tree, watch);
    }
}

#[cfg(windows)]
pub struct ExternalTreeTrack {
    creation: u64,
    _registration: windows::ExternalTrack,
}

#[cfg(windows)]
impl ExternalTreeTrack {
    pub fn creation_time(&self) -> u64 {
        self.creation
    }
}

/// The proof a signal needs: a recorded target by the exact comparison.
#[cfg(target_os = "linux")]
fn pin(target: &wefton_execution_ports::process::SignalTarget) -> crate::proc_ref::AdoptResult {
    use wefton_execution_ports::process::SignalTarget;
    match *target {
        SignalTarget::Recorded { pid, started } => {
            crate::proc_ref::ProcRef::from_record(pid, started)
        }
        SignalTarget::UnrecordedByForce { pid } => crate::proc_ref::ProcRef::adopt_current(pid),
    }
}

/// Why nothing was pinned: a number never signalled, or a record that does not
/// prove the process now holding it.
#[cfg(target_os = "linux")]
fn unproven(
    target: &wefton_execution_ports::process::SignalTarget,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_execution_ports::process::SignalTarget;
    let mut error = crate::pid_signal::invalid_pid(target.pid());
    if matches!(target, SignalTarget::Recorded { .. })
        && matches!(
            crate::proc_ref::ProcRef::adopt_current(target.pid()),
            crate::proc_ref::AdoptResult::Live(_)
        )
    {
        error.code = wefton_foundation::core_error::ErrorCode::Conflict;
        error.message = "the record does not prove this process; nothing was signalled / 紀錄無法證明是這個處理程序；未送出任何訊號".into();
        error.details.insert(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("pid_identity_unconfirmed".into()),
        );
    }
    error
}

#[cfg(windows)]
pub fn track_external_tree(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    process: std::sync::Arc<crate::win_process::OwnedProcessHandle>,
    job: &crate::win_process::JobObject,
    launch_deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<ExternalTreeTrack, wefton_foundation::core_error::WeftonError> {
    let (creation, registration) =
        windows::track_external(tree.clone(), process, job, deadline(launch_deadline))?;
    Ok(ExternalTreeTrack {
        creation,
        _registration: registration,
    })
}

#[derive(Debug, Clone)]
pub struct CancellationSignal {
    reference: String,
    fired: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl CancellationSignal {
    pub fn reference(&self) -> &str {
        &self.reference
    }

    pub fn cancel(&self) {
        self.fired.store(true, std::sync::atomic::Ordering::Release);
    }
}

impl NativeTreeSupervisor {
    pub fn for_cancellation_run(&self) -> Option<(Self, CancellationSignal)> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let mut id = NEXT.load(std::sync::atomic::Ordering::Relaxed);
        loop {
            let next = id.checked_add(1)?;
            match NEXT.compare_exchange(
                id,
                next,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => id = current,
            }
        }
        let signal = CancellationSignal {
            reference: format!("process-cancellation-{id}"),
            fired: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut scoped = self.clone();
        scoped.cancellation = Some(signal.clone());
        Some((scoped, signal))
    }
}

impl PartialEq for NativeTreeSupervisor {
    fn eq(&self, other: &Self) -> bool {
        self._sampled_fallback_permitted == other._sampled_fallback_permitted
            && match (&self.cancellation, &other.cancellation) {
                (None, None) => true,
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(&a.fired, &b.fired),
                _ => false,
            }
    }
}

impl Eq for NativeTreeSupervisor {}

#[cfg(target_os = "linux")]
type OwnedTree = (
    wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    crate::reap::Waited,
    Option<native::CgroupOomEvidence>,
    // Whether a close of this slot completed: a second closer then observes
    // confirmed prior closure instead of re-signalling or reporting
    // unconfirmed for what the first close already verified. Set under the
    // slot lock, so no second closer can miss it.
    bool,
);
#[cfg(target_os = "linux")]
type TreeSlot = std::sync::Arc<Slot>;
/// One retained tree. Its identity never changes and is readable while
/// another caller holds the state, so looking for a tree never depends on
/// what is happening to other trees.
#[cfg(target_os = "linux")]
struct Slot {
    identity: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    state: std::sync::Mutex<OwnedTree>,
    receipt: std::sync::OnceLock<std::io::PipeReader>,
    memory_notice: std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    notified: std::sync::atomic::AtomicBool,
    memory_reported: std::sync::atomic::AtomicBool,
    cgroup: std::sync::OnceLock<crate::kill_tree::OwnedCgroup>,
    pidfd: std::sync::OnceLock<std::sync::Arc<std::os::fd::OwnedFd>>,
}
#[cfg(target_os = "linux")]
impl Slot {
    fn notify_memory(&self) {
        use std::sync::atomic::Ordering;
        if let Some(notify) = self.memory_notice.get()
            && !self.notified.swap(true, Ordering::AcqRel)
            && !notify()
        {
            self.notified.store(false, Ordering::Release);
        }
    }
}
#[cfg(target_os = "linux")]
impl std::ops::Deref for Slot {
    type Target = std::sync::Mutex<OwnedTree>;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
#[cfg(target_os = "linux")]
static OWNED: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeMap<String, TreeSlot>>> =
    std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
fn owned() -> &'static std::sync::Mutex<std::collections::BTreeMap<String, TreeSlot>> {
    OWNED.get_or_init(Default::default)
}
#[cfg(target_os = "linux")]
fn retain_tree(
    tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    child: crate::reap::Waited,
    cgroup: Option<native::CgroupOomEvidence>,
    deadline: std::time::Instant,
    now: impl Fn() -> std::time::Instant,
) -> Result<(), crate::reap::Waited> {
    let Some(mut map) = crate::process_group::lock_before(owned(), || now() >= deadline) else {
        return Err(child);
    };
    if child.id_for_words() != tree.root_pid || map.contains_key(&tree.tree_id) {
        return Err(child);
    }
    map.insert(
        tree.tree_id.clone(),
        std::sync::Arc::new(Slot {
            identity: tree.clone(),
            state: std::sync::Mutex::new((tree, child, cgroup, false)),
            receipt: Default::default(),
            memory_notice: Default::default(),
            notified: Default::default(),
            memory_reported: Default::default(),
            cgroup: std::sync::OnceLock::new(),
            pidfd: std::sync::OnceLock::new(),
        }),
    );
    Ok(())
}
/// How long one look at the registry of trees may wait for it.
#[cfg(target_os = "linux")]
const REGISTRY_BOUND: std::time::Duration = std::time::Duration::from_millis(100);
/// How long the owner of unconfirmed closes gives one tree at a time.
#[cfg(target_os = "linux")]
const LEFT_CLOSE_BOUND: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether the root of this tree is still a child nobody waited for. Until
/// it is reaped its number, and so its group's, belongs to nobody else.
#[cfg(target_os = "linux")]
fn still_ours(held: &OwnedTree) -> bool {
    held.1
        .unreaped()
        .and_then(|alive| crate::proc_ref::platform::stat_start_of(alive.pid()))
        .is_some_and(|start| start.to_string() == held.0.root_start_identity)
}

#[cfg(target_os = "linux")]
fn forget_tree(slot: &TreeSlot) {
    let mut map = owned()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if map
        .get(&slot.identity.tree_id)
        .is_some_and(|entry| std::sync::Arc::ptr_eq(entry, slot))
    {
        map.remove(&slot.identity.tree_id);
    }
}

/// The caller of a close goes on without a proof. The tree is closed by the
/// owner of such children: ended when the caller asked for that, otherwise
/// only reaped once it has ended.
#[cfg(target_os = "linux")]
fn leave_tree(slot: &TreeSlot, mode: &wefton_contracts::platform_tree_records::TreeCloseMode) {
    use wefton_contracts::platform_tree_records::TreeCloseMode;
    let slot = slot.clone();
    let ends = !matches!(mode, TreeCloseMode::Drain);
    let key = format!("tree:{}", slot.identity.tree_id);
    crate::left_over::keep(key, slot.identity.root_pid, ends, move || {
        let Ok(mut held) = slot.try_lock() else {
            return false;
        };
        // Closed by the caller meanwhile, or its root already reaped:
        // nothing left to do.
        if held.3 || !still_ours(&held) {
            drop(held);
            forget_tree(&slot);
            return true;
        }
        let now = std::time::Instant::now();
        // A drain hands over for reaping only: it signals nothing, so its
        // budget is already spent. A cancel gets one bound per attempt.
        let end = if ends { now + LEFT_CLOSE_BOUND } else { now };
        let gone = if let Some(cgroup) = slot.cgroup.get() {
            // The same road as close_tree: end through the owned cgroup,
            // then reap. The group road cannot reap a scoped root.
            use crate::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict};
            let verdict = cgroup.end(
                &mut held.1,
                &TreeEndOptions {
                    prior: &Default::default(),
                    cgroup: None,
                    mode: if ends {
                        TreeEndMode::Kill
                    } else {
                        TreeEndMode::Drain
                    },
                    reap_root: false,
                    deadline: end,
                    proc_root: None,
                },
            );
            if verdict != TreeEndVerdict::ProvenEmpty {
                return false;
            }
            cgroup.reap(&mut held.1, end).is_ok()
        } else {
            let mode = if ends {
                TreeCloseMode::Cancel
            } else {
                TreeCloseMode::Drain
            };
            crate::process_group::close_group(&mut held.1, mode, end).is_ok()
        };
        drop(held);
        if gone {
            forget_tree(&slot);
        }
        gone
    });
}
#[cfg(not(any(target_os = "linux", windows)))]
fn unavailable() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "process group unavailable".into(),
        details: Default::default(),
    }
}
#[cfg(any(target_os = "linux", windows))]
fn deadline(d: &wefton_contracts::platform_records::PlatformDeadline) -> std::time::Instant {
    let now = std::time::Instant::now();
    let mut duration = std::time::Duration::from_millis(d.remaining_ms);
    if matches!(
        d.clock_evidence,
        wefton_contracts::platform_records::ClockEvidence::Verified
            | wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline { .. }
    ) && let Some(absolute) = d.absolute_not_after_utc
    {
        duration = duration.min(
            absolute
                .duration_since(std::time::SystemTime::now())
                .unwrap_or_default(),
        );
    }
    now.checked_add(duration).unwrap_or(now)
}
#[cfg(target_os = "linux")]
fn lookup(tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> Option<TreeSlot> {
    // The registry is only held for short updates: wait for one to finish
    // instead of reading "busy" as "not retained".
    let end = std::time::Instant::now() + std::time::Duration::from_millis(100);
    crate::process_group::lock_before(owned(), || std::time::Instant::now() >= end)?
        .get(&tree.tree_id)
        .cloned()
}
/// Returns `Some(true)` if a retained slot aliases the same OS-verifiable
/// group under a different tree ID, `Some(false)` if none do, or `None` if a
/// slot is busy/poisoned (in which case callers must not fall back externally).
#[cfg(target_os = "linux")]
fn retained_alias(
    map: &std::collections::BTreeMap<String, TreeSlot>,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Option<bool> {
    let mut busy = false;
    for slot in map.values() {
        // Only a slot of this very process can be an alias: what happens to
        // any other tree does not matter here.
        let held = &slot.identity;
        if held.root_pid != tree.root_pid
            || held.root_start_identity != tree.root_start_identity
            || held.boot_identity != tree.boot_identity
        {
            continue;
        }
        let Ok(guard) = slot.try_lock() else {
            busy = true;
            continue;
        };
        if guard.0.supervision_ref == tree.supervision_ref && guard.0.tree_id != tree.tree_id {
            return Some(true);
        }
    }
    (!busy).then_some(false)
}
#[cfg(target_os = "linux")]
pub(crate) fn owns_tree(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> bool {
    lookup(tree).is_some_and(|slot| slot.try_lock().is_ok_and(|guard| guard.0 == *tree))
}

#[cfg(target_os = "linux")]
pub(crate) fn scope_path(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Option<std::path::PathBuf> {
    native::scope_path(tree)
}

#[cfg(all(test, target_os = "linux"))]
static DRAIN_WAITED: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);
#[cfg(all(test, target_os = "linux"))]
type SlotLockHook = Box<dyn Fn() + Send + Sync>;
#[cfg(all(test, target_os = "linux"))]
static BEFORE_SLOT_LOCK: std::sync::Mutex<Option<std::sync::Arc<SlotLockHook>>> =
    std::sync::Mutex::new(None);

impl wefton_execution_ports::process::ProcessPort for NativeTreeSupervisor {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::worktree_git::GitRunAdapter
    }

    #[cfg(target_os = "linux")]
    fn folder_in_use(&self, folder: &std::path::Path) -> bool {
        let Ok(folder) = std::fs::canonicalize(folder) else {
            return false;
        };
        let holds = |link: std::path::PathBuf| {
            std::fs::read_link(link).is_ok_and(|target| target.starts_with(&folder))
        };
        std::fs::read_dir("/proc").is_ok_and(|processes| {
            processes.flatten().any(|process| {
                let process = process.path();
                holds(process.join("cwd"))
                    || std::fs::read_dir(process.join("fd"))
                        .is_ok_and(|files| files.flatten().any(|file| holds(file.path())))
            })
        })
    }

    fn probe_owner_process(
        &self,
        pid: u32,
        start_identity: &str,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        wefton_execution_ports::owner_process::OwnerProcessStatus,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(crate::owner_process::probe(pid, start_identity, deadline))
    }

    fn with_launch_cancellation(
        &self,
        reference: &str,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>> {
        if reference.is_empty() || self.cancellation.is_some() {
            return None;
        }
        let mut scoped = self.clone();
        scoped.cancellation = Some(CancellationSignal {
            reference: reference.into(),
            fired: cancelled,
        });
        Some(std::sync::Arc::new(scoped))
    }

    fn cancellation_requested(
        &self,
        cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        match &self.cancellation {
            Some(signal) if signal.reference == cancel_ref => {
                Ok(signal.fired.load(std::sync::atomic::Ordering::Acquire))
            }
            _ => Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                message: "invalid cancellation reference".to_string(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(
                        "cancellation_reference_invalid".to_string(),
                    ),
                )]),
            }),
        }
    }
    fn signal_process(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        force: bool,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        let pid = target.pid();
        // The port speaks bare numbers: refused ones fail here, on every
        // platform alike. Past the boundary Linux pins and re-verifies;
        // elsewhere the platform call runs unchanged.
        if crate::pid_signal::boundary_refused(pid) {
            return Err(crate::pid_signal::invalid_pid(pid));
        }
        #[cfg(target_os = "linux")]
        {
            match pin(target) {
                crate::proc_ref::AdoptResult::Live(pinned) => {
                    crate::pid_signal::signal_process(&pinned, force)
                }
                crate::proc_ref::AdoptResult::Gone => Ok(false),
                crate::proc_ref::AdoptResult::Refused => Err(unproven(target)),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            crate::pid_signal::signal_process(pid, force)
        }
    }

    #[cfg(target_os = "linux")]
    fn ask_turn_stop(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
    ) -> Result<
        Option<Box<dyn wefton_execution_ports::process::TurnRemainder>>,
        wefton_foundation::core_error::WeftonError,
    > {
        use crate::proc_ref::AdoptResult;
        if crate::pid_signal::boundary_refused(target.pid()) {
            return Err(crate::pid_signal::invalid_pid(target.pid()));
        }
        match pin(target) {
            AdoptResult::Live(root) => {
                let members = crate::pid_signal::tree_members(&root)?;
                Ok(
                    crate::pid_signal::ask_turn_stop(&members)?
                        .map(|held| Box::new(held) as Box<_>),
                )
            }
            AdoptResult::Gone => Ok(None),
            AdoptResult::Refused => Err(unproven(target)),
        }
    }

    fn signal_tree(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        force: bool,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        let pid = target.pid();
        // Boundary adapter, as above: a gone root reports
        // not-delivered.
        if crate::pid_signal::boundary_refused(pid) {
            return Err(crate::pid_signal::invalid_pid(pid));
        }
        #[cfg(target_os = "linux")]
        {
            match pin(target) {
                crate::proc_ref::AdoptResult::Live(pinned) => {
                    crate::pid_signal::signal_tree(&pinned, force)
                }
                crate::proc_ref::AdoptResult::Gone => Ok(false),
                crate::proc_ref::AdoptResult::Refused => Err(unproven(target)),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            crate::pid_signal::signal_tree(pid, force)
        }
    }

    fn tree_cpu_ms(
        &self,
        pid: u32,
    ) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
        crate::pid_signal::tree_cpu_ms(pid)
    }

    fn tool_cpu_ms(
        &self,
        pid: u32,
    ) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
        crate::pid_signal::tool_cpu_ms(pid)
    }

    #[cfg(target_os = "linux")]
    fn tree_and_tool_cpu_ms(
        &self,
        pid: u32,
    ) -> Result<(Option<u64>, Option<u64>), wefton_foundation::core_error::WeftonError> {
        crate::pid_signal::tree_and_tool_cpu_ms(pid)
    }

    fn tree_members(
        &self,
        pid: u32,
    ) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
        // Boundary adapter, as above: a refused root fails, a gone one
        // scans empty, never from the bare number.
        if crate::pid_signal::boundary_refused(pid) {
            return Err(crate::pid_signal::invalid_pid(pid));
        }
        #[cfg(target_os = "linux")]
        {
            match crate::proc_ref::ProcRef::adopt_current(pid) {
                crate::proc_ref::AdoptResult::Live(target) => {
                    crate::pid_signal::tree_members(&target)
                        .map(|members| members.into_iter().map(|member| member.pid()).collect())
                }
                crate::proc_ref::AdoptResult::Gone => Ok(Vec::new()),
                crate::proc_ref::AdoptResult::Refused => Err(crate::pid_signal::invalid_pid(pid)),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            crate::pid_signal::tree_members(pid)
        }
    }

    fn process_zombie(&self, pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        crate::pid_signal::process_zombie(pid)
    }
    fn wait_exit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(target_os = "linux")]
        {
            native::wait_exit(tree, deadline)
        }
        #[cfg(windows)]
        {
            windows::wait_exit(tree, deadline)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (tree, deadline);
            Err(platform_refusal())
        }
    }
    fn end_reason_unreadable(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> bool {
        #[cfg(target_os = "linux")]
        {
            native::end_reason_unreadable(tree)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = tree;
            false
        }
    }
    fn oom_killed(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> bool {
        #[cfg(target_os = "linux")]
        {
            native::oom_killed(tree)
        }
        #[cfg(windows)]
        {
            windows::oom_killed(tree)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = tree;
            false
        }
    }
    fn process_limit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
        #[cfg(target_os = "linux")]
        {
            native::process_limit(tree)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = tree;
            None
        }
    }
    fn limit_stop_reason(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<wefton_execution_ports::process::LimitStop> {
        #[cfg(target_os = "linux")]
        {
            native::limit_stop_reason(tree)
        }
        #[cfg(windows)]
        {
            windows::limit_stop_reason(tree)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = tree;
            None
        }
    }
    fn spawn_detached(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(target_os = "linux")]
        {
            #[cfg(feature = "test-runtime")]
            let request = &{
                let mut request = request.clone();
                test_owner::hand_on(&mut request.environment);
                request
            };
            native::spawn_detached(request)
        }
        #[cfg(windows)]
        {
            windows::spawn_detached(request)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = request;
            Err(platform_refusal())
        }
    }
    fn spawn(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(target_os = "linux")]
        {
            native::spawn(request)
        }
        #[cfg(windows)]
        {
            windows::spawn(request)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = request;
            Err(platform_refusal())
        }
    }
    #[cfg(target_os = "linux")]
    fn spawn_runner_turn(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        native::spawn_runner_turn(request)
    }
    fn spawn_owned(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        #[cfg(target_os = "linux")]
        {
            native::spawn_owned(request)
        }
        #[cfg(windows)]
        {
            windows::spawn_owned(request)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = request;
            wefton_execution_ports::process::SpawnOutcome::Refused(platform_refusal())
        }
    }
    fn reconcile_uncertain(
        &self,
        token: &wefton_execution_ports::process::SpawnReconcileToken,
    ) -> Result<
        wefton_execution_ports::process::Reconciled,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(target_os = "linux")]
        {
            Ok(native::reconcile_uncertain(token))
        }
        #[cfg(windows)]
        {
            windows::reconcile_uncertain(token)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = token;
            Ok(wefton_execution_ports::process::Reconciled::StillPending)
        }
    }
    fn spawn_owned_scoped(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
        work_ref: &str,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        #[cfg(target_os = "linux")]
        {
            native::spawn_owned_scoped(request, work, work_ref)
        }
        #[cfg(windows)]
        {
            windows::spawn_owned_scoped(request, work, work_ref)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (request, work, work_ref);
            wefton_execution_ports::process::SpawnOutcome::Refused(platform_refusal())
        }
    }
    fn check_fresh_identity(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_contracts::platform_tree_records::TreeLivenessResult;
        #[cfg(not(windows))]
        use wefton_contracts::platform_tree_records::TreeLivenessStatus;
        #[cfg(not(windows))]
        #[allow(unused_mut)]
        let mut status = TreeLivenessStatus::Unconfirmed;
        #[cfg(not(windows))]
        #[allow(unused_mut)]
        let mut evidence = Vec::new();
        #[cfg(target_os = "linux")]
        {
            let end = deadline(&request.deadline);
            if std::time::Instant::now() < end {
                let (slot, alias) = match crate::process_group::lock_before(owned(), || {
                    std::time::Instant::now() >= end
                }) {
                    Some(map) => match map.get(&request.tree.tree_id).cloned() {
                        Some(slot) => (Some(slot), Some(false)),
                        None => (None, retained_alias(&map, &request.tree)),
                    },
                    None => (None, None),
                };
                if let Some(slot) = slot {
                    if let Ok(guard) = slot.try_lock() {
                        if guard.0 != request.tree || request.scope != request.tree.scope {
                            status = TreeLivenessStatus::IdentityMismatch;
                        } else {
                            let alive = if crate::process_group::retained_root_running(
                                request.tree.root_pid,
                            ) {
                                Some(true)
                            } else if let Some(cgroup) = slot.cgroup.get() {
                                cgroup.populated().ok()
                            } else {
                                crate::process_group::live_descendants(&request.tree)
                                    .ok()
                                    .map(|members| !members.is_empty())
                            };
                            if let Some(alive) = alive {
                                status = if alive {
                                    TreeLivenessStatus::AliveMatch
                                } else {
                                    TreeLivenessStatus::Dead
                                };
                                evidence.push(
                                    wefton_contracts::platform_tree_records::OwnedScopeEvidence {
                                        owned_scope: request.tree.supervision_ref.clone(),
                                        evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                                        observed_at: std::time::SystemTime::now(),
                                    },
                                );
                            }
                        }
                    }
                } else if alias == Some(true) {
                    status = TreeLivenessStatus::IdentityMismatch;
                } else if alias.is_some() {
                    let (cross_status, cross_evidence) = cross_process::liveness(request, end);
                    status = cross_status;
                    evidence = cross_evidence;
                }
            }
        }
        #[cfg(windows)]
        let (status, evidence) = windows::liveness(request);
        Ok(TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            evidence,
            cause: None,
        })
    }
    fn sample_activity(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::process_activity::sample_process_tree_activity(tree)
    }
    fn sample_process_members(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<Vec<(u32, String)>> {
        crate::process_activity::sample_process_members(tree)
    }
    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(windows)]
        {
            windows::close_tree(request)
        }
        #[cfg(all(not(windows), not(target_os = "linux")))]
        {
            let _ = request;
            Err(unavailable())
        }
        #[cfg(target_os = "linux")]
        {
            use wefton_contracts::platform_tree_records::{TreeCloseResult, TreeCloseStatus};
            let end = deadline(&request.deadline);
            let mut result = TreeCloseResult {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                status: TreeCloseStatus::CleanupUnconfirmed,
                tree_id: request.tree.tree_id.clone(),
                verified_scopes: vec![],
                unconfirmed_scopes: vec![request.tree.supervision_ref.clone()],
                exit_code: None,
                signal: None,
                pending_operation_id: None,
            };
            let mut mode = request.mode.clone();
            // One look at the registry is always due, even after the deadline:
            // the owner below needs the slot.
            let looked = end.max(std::time::Instant::now() + REGISTRY_BOUND);
            let Some(map) = crate::process_group::lock_before(owned(), || {
                // A cancellation is looked at in every wait, at least every
                // 50 ms: the mode below (and the handover on a missed lock)
                // already carries it.
                if !request.cancel_ref.is_empty()
                    && self
                        .cancellation_requested(&request.cancel_ref)
                        .is_ok_and(|fired| fired)
                {
                    mode = wefton_contracts::platform_tree_records::TreeCloseMode::Cancel;
                }
                std::time::Instant::now() >= looked
            }) else {
                return Ok(result);
            };
            let Some(slot) = map.get(&request.tree.tree_id).cloned() else {
                let alias = retained_alias(&map, &request.tree);
                drop(map);
                if alias == Some(true) {
                    result.status = TreeCloseStatus::Refused;
                    result.pending_operation_id = None;
                    return Ok(result);
                }
                if alias.is_none() {
                    return Ok(result);
                }
                return Ok(cross_process::close_tree(request, end));
            };
            drop(map);
            // Bind the hook first: the lock guard must drop before `hook()` runs,
            // otherwise a hook that blocks (e.g. a test barrier) deadlocks any
            // second caller waiting on this mutex.
            #[cfg(test)]
            let hook = BEFORE_SLOT_LOCK.lock().unwrap().clone();
            #[cfg(test)]
            if let Some(hook) = hook {
                hook();
            }
            let mut backoff = wefton_foundation::bounded_backoff::BoundedBackoff::new(1, 50);
            let mut acquired = None;
            wefton_foundation::bounded_backoff::bounded_wait(
                &mut backoff,
                end,
                || false,
                std::time::Instant::now,
                std::thread::sleep,
                || {
                    if !request.cancel_ref.is_empty()
                        && self
                            .cancellation_requested(&request.cancel_ref)
                            .is_ok_and(|fired| fired)
                    {
                        mode = wefton_contracts::platform_tree_records::TreeCloseMode::Cancel;
                    }
                    match slot.try_lock() {
                        Ok(guard) => {
                            acquired = Some(guard);
                            true
                        }
                        Err(std::sync::TryLockError::Poisoned(_)) => true,
                        Err(std::sync::TryLockError::WouldBlock) => false,
                    }
                },
            );
            let Some(mut guard) = acquired else {
                leave_tree(&slot, &mode);
                return Ok(result);
            };
            if guard.0 != request.tree || request.scope != request.tree.scope {
                result.status = TreeCloseStatus::Refused;
                result.pending_operation_id = None;
                return Ok(result);
            }
            // Only a completed close of this slot remembers it. A second
            // closer must observe confirmed prior closure — not re-signal or
            // report unconfirmed for what the first close already verified.
            if guard.3 {
                result.status = TreeCloseStatus::AlreadyGone;
                result.verified_scopes = vec![request.tree.supervision_ref.clone()];
                result.unconfirmed_scopes.clear();
                result.pending_operation_id = None;
                return Ok(result);
            }
            // The group record is removed only by a completed close of this
            // exact incarnation (the slot still pins its identity). A second
            // closer must observe confirmed prior closure — not re-signal or
            // report unconfirmed for what the first close already verified.
            if crate::process_group::group_record_present(request.tree.root_pid) == Some(false) {
                result.status = TreeCloseStatus::AlreadyGone;
                result.verified_scopes = vec![request.tree.supervision_ref.clone()];
                result.unconfirmed_scopes.clear();
                result.pending_operation_id = None;
                return Ok(result);
            }
            if !still_ours(&guard) {
                return Ok(result);
            }
            let grace = std::time::Instant::now()
                .checked_add(crate::process_group::drain_grace())
                .unwrap_or(end);
            loop {
                if !request.cancel_ref.is_empty()
                    && self.cancellation_requested(&request.cancel_ref)?
                {
                    mode = wefton_contracts::platform_tree_records::TreeCloseMode::Cancel;
                }
                let now = std::time::Instant::now();
                // Also when nothing ran between the grace and the deadline: the
                // tree is then left to its owner to be ended, not to be waited for.
                if now >= grace && grace < end {
                    mode = wefton_contracts::platform_tree_records::TreeCloseMode::Cancel;
                }
                // Past the deadline there is still one look: a tree that has
                // ended by then is closed, a live one is left alone (the look
                // signals nothing past the deadline by construction).
                // Only a cancellable drain needs to come back up for another
                // cancellation check. Otherwise reaping an already exited root
                // must have the whole remaining budget to scan and retire it.
                let slice = if !request.cancel_ref.is_empty()
                    && matches!(
                        mode,
                        wefton_contracts::platform_tree_records::TreeCloseMode::Drain
                    ) {
                    now.checked_add(std::time::Duration::from_millis(50))
                        .unwrap_or(end)
                        .min(end)
                } else {
                    end
                };
                let close = if let Some(cgroup) = slot.cgroup.get() {
                    use crate::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict};
                    let drain = matches!(
                        mode,
                        wefton_contracts::platform_tree_records::TreeCloseMode::Drain
                    );
                    // Signals stay inside the slice: a direct end past its
                    // deadline signals nothing.
                    let verdict = cgroup.end(
                        &mut guard.1,
                        &TreeEndOptions {
                            prior: &Default::default(),
                            cgroup: None,
                            mode: if drain {
                                TreeEndMode::Drain
                            } else {
                                TreeEndMode::Kill
                            },
                            reap_root: false,
                            deadline: slice,
                            proc_root: None,
                        },
                    );
                    // Only a close that signals gets the floor, and only for
                    // the last wait: the tree was already asked to end above,
                    // so this waits for its end and the reap without sending
                    // anything more. A drain never waits past its slice here;
                    // what is still live is handed to its owner below.
                    let floor = slice.max(std::time::Instant::now() + LEFT_CLOSE_BOUND);
                    let verdict = if !drain && verdict != TreeEndVerdict::ProvenEmpty {
                        cgroup.end(
                            &mut guard.1,
                            &TreeEndOptions {
                                prior: &Default::default(),
                                cgroup: None,
                                mode: TreeEndMode::Drain,
                                reap_root: false,
                                deadline: floor,
                                proc_root: None,
                            },
                        )
                    } else {
                        verdict
                    };
                    if verdict != TreeEndVerdict::ProvenEmpty {
                        if drain && slice < end && std::time::Instant::now() >= slice {
                            continue;
                        }
                        // One way out for "not proven", on every road: the
                        // tree is handed to its owner exactly once, which
                        // ends it (or, for a drain, only reaps it).
                        leave_tree(&slot, &mode);
                        return Ok(result);
                    }
                    cgroup.reap(&mut guard.1, if drain { slice } else { floor })
                } else {
                    if !crate::group_look::recorded_tree_readable(&request.tree) {
                        leave_tree(&slot, &mode);
                        return Ok(result);
                    }
                    crate::process_group::close_group(&mut guard.1, mode.clone(), slice)
                };
                match close {
                    Ok(report) => {
                        result.status = TreeCloseStatus::VerifiedDead;
                        result.verified_scopes = vec![request.tree.supervision_ref.clone()];
                        result.unconfirmed_scopes.clear();
                        result.pending_operation_id = None;
                        result.exit_code = report.exit_code;
                        result.signal = report.signal;
                        guard.3 = true;
                        let slot = slot.clone();
                        std::thread::spawn(move || forget_tree(&slot));
                        return Ok(result);
                    }
                    Err(_)
                        if matches!(
                            mode,
                            wefton_contracts::platform_tree_records::TreeCloseMode::Drain
                        ) && std::time::Instant::now() >= slice
                            && slice < end =>
                    {
                        #[cfg(test)]
                        if let Some(sender) = DRAIN_WAITED.lock().unwrap().take() {
                            let _ = sender.send(());
                        }
                        continue;
                    }
                    Err(_) => {
                        leave_tree(&slot, &mode);
                        return Ok(result);
                    }
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn platform_refusal() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "process group unavailable".into(),
        details: Default::default(),
    }
}

pub fn supervision_mechanism_for(
    _os: &str,
) -> wefton_contracts::platform_tree_records::SupervisionMechanism {
    mechanism_for_platform(std::env::consts::OS)
}

fn mechanism_for_platform(
    os: &str,
) -> wefton_contracts::platform_tree_records::SupervisionMechanism {
    use wefton_contracts::platform_tree_records::SupervisionMechanism;
    match os {
        "windows" => SupervisionMechanism::JobAndWatchdog,
        "linux" => SupervisionMechanism::ProcessGroup,
        _ => SupervisionMechanism::PlatformNative,
    }
}

pub fn standalone_liveness_bound() -> std::time::Duration {
    std::time::Duration::from_millis(20_000)
}

pub fn cancel_cleanup_response_bound() -> std::time::Duration {
    std::time::Duration::from_millis(5_000)
}

#[cfg(all(test, target_os = "linux"))]
#[macro_use]
#[path = "../tests/it/ea_tree_close.rs"]
mod close_test_defs;
#[cfg(all(test, target_os = "linux"))]
mod close_tests {
    close_tests!();
}

#[cfg(all(test, target_os = "linux"))]
#[macro_use]
#[path = "../tests/it/ea_opt_m3_tree_backoff.rs"]
mod opt_m3_backoff_test_defs;
#[cfg(all(test, target_os = "linux"))]
mod opt_m3_backoff_tests {
    opt_m3_tree_backoff_tests!();
}

#[cfg(all(test, target_os = "linux"))]
#[macro_use]
#[path = "../tests/it/ea_tree_spawn_close.rs"]
mod spawn_close_test_defs;
#[cfg(all(test, target_os = "linux"))]
mod spawn_close_tests {
    spawn_close_tests!();
}

#[cfg(test)]
mod tests {
    use super::{mechanism_for_platform, supervision_mechanism_for};
    use wefton_contracts::platform_tree_records::SupervisionMechanism;

    #[test]
    fn published_platform_mechanisms() {
        assert_eq!(
            mechanism_for_platform("windows"),
            SupervisionMechanism::JobAndWatchdog
        );
        assert_eq!(
            mechanism_for_platform("linux"),
            SupervisionMechanism::ProcessGroup
        );
        assert_eq!(
            supervision_mechanism_for("ignored"),
            mechanism_for_platform(std::env::consts::OS)
        );
    }
}

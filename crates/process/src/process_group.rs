#[cfg(target_os = "linux")]
mod cleanup;
#[cfg(target_os = "linux")]
pub mod controls;
#[cfg(target_os = "linux")]
mod deadline;
#[cfg(target_os = "linux")]
pub(crate) use cleanup::{group_exit, group_identity, reconcile_registration};
#[cfg(target_os = "linux")]
pub(crate) use deadline::{is_spawn_deadline_io, spawn_deadline_io};
#[cfg(target_os = "linux")]
pub(crate) use deadline::{lock_before, spawn_deadline, spawn_timeout};
#[cfg(target_os = "linux")]
mod linux {
    use super::GroupCloseReport;
    use crate::kill_tree::KillScope;
    use crate::reap::Waited;
    #[cfg(test)]
    use rustix::process::Signal;
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    use std::collections::BTreeMap;
    use std::process::ExitStatus;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    #[derive(Clone)]
    pub(super) struct Record {
        pub(super) boot: String,
        pub(super) start: u64,
        closed: bool,
    }
    static GROUPS: OnceLock<Mutex<BTreeMap<u32, Record>>> = OnceLock::new();
    static PRUNE_CURSOR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    fn groups() -> &'static Mutex<BTreeMap<u32, Record>> {
        GROUPS.get_or_init(|| Mutex::new(BTreeMap::new()))
    }
    fn error(pid: u32, message: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: message.into(),
            details: BTreeMap::from([
                (
                    "group_id".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
                ),
                (
                    "reason".into(),
                    JsonValue::String("cleanup_unconfirmed".into()),
                ),
            ]),
        }
    }
    pub(super) fn reaped_before_close(id: u32) -> WeftonError {
        error(
            id,
            "cleanup could not be confirmed because the root was reaped before close",
        )
    }
    fn boot() -> std::io::Result<String> {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map(|s| s.trim().to_owned())
    }
    struct Stat {
        state: String,
        pgid: u32,
        start: u64,
    }
    fn stat(pid: u32) -> std::io::Result<Stat> {
        // Read raw bytes: a task name may hold non-UTF-8 bytes (including ')'),
        // which must not invalidate the ASCII fields that follow the name.
        let raw = std::fs::read(format!("/proc/{pid}/stat"))?;
        parse_stat_bytes(&raw)
    }
    fn parse_stat_bytes(raw: &[u8]) -> std::io::Result<Stat> {
        use std::io::{Error, ErrorKind};
        let end = raw
            .iter()
            .rposition(|&b| b == b')')
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "stat"))?;
        let rest = std::str::from_utf8(&raw[end + 1..])
            .map_err(|_| Error::new(ErrorKind::InvalidData, "stat"))?;
        let f: Vec<_> = rest.split_whitespace().collect();
        let invalid = || Error::new(ErrorKind::InvalidData, "stat");
        Ok(Stat {
            state: f.first().ok_or_else(invalid)?.to_string(),
            pgid: f
                .get(2)
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?,
            start: f
                .get(19)
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?,
        })
    }
    #[cfg(test)]
    fn parse_stat(text: &str) -> std::io::Result<Stat> {
        parse_stat_bytes(text.as_bytes())
    }
    pub(super) fn unregistered_record(child: &Waited) -> Result<Record, WeftonError> {
        let id = child
            .unreaped()
            .ok_or_else(|| error(child.id_for_words(), "group identity unavailable"))?
            .pid();
        let root = stat(id).map_err(|_| error(id, "group identity unavailable"))?;
        if root.pgid != id {
            return Err(error(id, "group identity unavailable"));
        }
        Ok(Record {
            boot: boot().map_err(|_| error(id, "group identity unavailable"))?,
            start: root.start,
            closed: false,
        })
    }
    fn lock_groups(
        id: u32,
        deadline: Instant,
    ) -> Result<std::sync::MutexGuard<'static, BTreeMap<u32, Record>>, WeftonError> {
        loop {
            match groups().try_lock() {
                Ok(records) => return Ok(records),
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err(error(id, "group identity unavailable"));
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(super::spawn_timeout());
                    }
                    std::thread::yield_now();
                }
            }
        }
    }
    pub(super) fn record_before(
        alive: &crate::reap::Alive,
        deadline: Instant,
    ) -> Result<Record, WeftonError> {
        let id = alive.pid();
        let record = lock_groups(id, deadline)?.get(&id).cloned();
        record.ok_or_else(|| error(id, "group identity unavailable"))
    }
    pub(super) fn record(id: u32) -> Result<Record, WeftonError> {
        groups()
            .lock()
            .map_err(|_| error(id, "group identity unavailable"))?
            .get(&id)
            .cloned()
            .ok_or_else(|| error(id, "group identity unavailable"))
    }
    /// Whether the group registry still holds `id`. `None` means the registry
    /// itself is unusable (poisoned or contended); the caller must fall through
    /// to the ordinary non-conclusive path rather than infer closure.
    pub(super) fn record_present(id: u32) -> Option<bool> {
        match groups().try_lock() {
            Ok(map) => Some(map.contains_key(&id)),
            Err(_) => None,
        }
    }
    pub(super) fn poll_root(pid: Pid) -> rustix::io::Result<bool> {
        crate::reap::pid_has_exit_status(pid)
    }
    pub(super) fn pinned_by_id(id: u32, rec: &Record) -> Result<bool, WeftonError> {
        if boot().map_err(|_| error(id, "group identity unavailable"))? != rec.boot {
            return Err(error(id, "group identity unavailable"));
        }
        let pid =
            Pid::from_raw(i32::try_from(id).map_err(|_| error(id, "group identity unavailable"))?)
                .ok_or_else(|| error(id, "group identity unavailable"))?;
        match poll_root(pid) {
            Ok(status) => {
                let actual = stat(id).map_err(|_| error(id, "group identity unavailable"))?;
                if actual.start != rec.start || actual.pgid != id {
                    return Err(error(id, "group identity unavailable"));
                }
                Ok(status)
            }
            Err(rustix::io::Errno::CHILD) => Err(error(
                id,
                "cleanup could not be confirmed because the root was reaped before close",
            )),
            Err(_) => Err(error(id, "group identity unavailable")),
        }
    }
    pub(super) fn register(child: &Waited, deadline: Instant) -> Result<(), WeftonError> {
        let id = child.id_for_words();
        let rec = unregistered_record(child)?;
        let mut records = lock_groups(id, deadline)?;
        let cursor = PRUNE_CURSOR.load(std::sync::atomic::Ordering::Relaxed);
        let keys: Vec<u32> = records
            .range((
                std::ops::Bound::Excluded(cursor),
                std::ops::Bound::Unbounded,
            ))
            .chain(records.range(..=cursor))
            .map(|(&key, _)| key)
            .take(64)
            .collect();
        if let Some(last) = keys.last() {
            PRUNE_CURSOR.store(*last, std::sync::atomic::Ordering::Relaxed);
        }
        for key in keys {
            if Instant::now() >= deadline {
                return Err(super::spawn_timeout());
            }
            if let Some(old) = records.get(&key) {
                // A live leader keeps its entry by itself: it is in its own
                // group, so no scan is needed. Only a gone or recycled
                // leader is worth the look.
                let suspicious = match stat(key) {
                    Ok(current) => current.start != old.start,
                    Err(e) => e.kind() == std::io::ErrorKind::NotFound,
                };
                // An entry whose group answers nothing at all goes away,
                // whoever holds the number now: emptiness is ownership-blind,
                // so pruning cannot confuse ours with a stranger's.
                if suspicious && matches!(crate::group_look::group_empty(key), Ok(true)) {
                    records.remove(&key);
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(super::spawn_timeout());
        }
        records.insert(id, rec);
        Ok(())
    }
    /// A record that says the group was closed, or that was made for another
    /// incarnation of the number. No record says nothing.
    pub(super) fn record_rules_out_signal(alive: &crate::reap::Alive) -> bool {
        let id = alive.pid();
        match record_for(alive) {
            Ok(rec) => rec.closed || stat(id).is_ok_and(|now| now.start != rec.start),
            Err(_) => false,
        }
    }
    /// The root was reaped while holding its proof: an empty group goes away
    /// at once (nothing can join it afterwards), otherwise the record is
    /// closed and the prune takes it once the group answers nothing. Only
    /// the matching incarnation is touched. Never waits for the registry:
    /// a reap runs under its lock when a close reaps, and then the close
    /// removes the record itself; anywhere else the prune heals a skipped
    /// update once the group answers nothing. A short bounded spin first
    /// rides out another thread's microsecond hold.
    pub(super) fn record_reaped(alive: &crate::reap::Alive, start: u64, group_empty: bool) {
        let id = alive.pid();
        for _ in 0..100 {
            if let Ok(mut map) = groups().try_lock() {
                if let Some(rec) = map.get_mut(&id)
                    && rec.start == start
                {
                    if group_empty {
                        map.remove(&id);
                    } else {
                        rec.closed = true;
                    }
                }
                return;
            }
        }
    }
    pub(super) fn can_signal(child: &Waited) -> bool {
        let Some(alive) = child.unreaped() else {
            return false;
        };
        let Ok(rec) = record_for(&alive) else {
            return false;
        };
        !rec.closed && pinned(child, &rec).is_ok()
    }
    pub(super) fn terminate_failed_spawn(child: &mut Waited) {
        child.kill_group();
        let _ = child.kill();
        let _ = crate::reap::wait_group(child, crate::reap::GROUP_END_LIMIT);
    }
    /// The record for our own unreaped child: the only owned way to read
    /// the registry by number. Without the proof the call does not compile.
    pub(super) fn record_for(alive: &crate::reap::Alive) -> Result<Record, WeftonError> {
        record_inner(alive.pid())
    }
    /// The record under a group key proven to be held right now, for
    /// recorded trees without a wait handle.
    pub(super) fn record_for_key(key: &crate::group_look::GroupKey) -> Result<Record, WeftonError> {
        record_inner(key.pgid())
    }
    fn record_inner(id: u32) -> Result<Record, WeftonError> {
        groups()
            .lock()
            .map_err(|_| error(id, "group identity unavailable"))?
            .get(&id)
            .cloned()
            .ok_or_else(|| error(id, "group identity unavailable"))
    }
    /// Whether the root has ended; an error unless it is unreaped and still
    /// the recorded leader of its group.
    pub(super) fn pinned(child: &Waited, rec: &Record) -> Result<bool, WeftonError> {
        let id = child.id_for_words();
        let unavailable = || error(id, "group identity unavailable");
        if boot().map_err(|_| unavailable())? != rec.boot {
            return Err(unavailable());
        }
        let ended = match child.ended() {
            Ok(status) => status.is_some(),
            Err(gone) if gone.raw_os_error() == Some(libc::ECHILD) => {
                return Err(error(
                    id,
                    "cleanup could not be confirmed because the root was reaped before close",
                ));
            }
            Err(_) => return Err(unavailable()),
        };
        same_leader(id, rec)?;
        Ok(ended)
    }
    fn same_leader(id: u32, rec: &Record) -> Result<(), WeftonError> {
        let unavailable = || error(id, "group identity unavailable");
        let actual = stat(id).map_err(|_| unavailable())?;
        if actual.start != rec.start || actual.pgid != id {
            return Err(unavailable());
        }
        Ok(())
    }
    /// For a caller that has only the record: an error unless a child of this
    /// program under the number is the recorded leader. It signals nothing.
    fn recorded_child(id: u32, rec: &Record) -> Result<(), WeftonError> {
        let unavailable = || error(id, "group identity unavailable");
        if boot().map_err(|_| unavailable())? != rec.boot {
            return Err(unavailable());
        }
        let pid = i32::try_from(id).ok().and_then(Pid::from_raw);
        let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        loop {
            match waitid(WaitId::Pid(pid.ok_or_else(unavailable)?), flags) {
                Ok(_) => return same_leader(id, rec),
                Err(rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::CHILD) => {
                    return Err(error(
                        id,
                        "cleanup could not be confirmed because the root was reaped before close",
                    ));
                }
                Err(_) => return Err(unavailable()),
            }
        }
    }
    /// The proven look at the reap: what is left of the group while the
    /// ended but unreaped root still holds its number. There, and only
    /// there, the members are taken down, each as pid plus start time plus
    /// the pidfd opened then. A root that leads no group has no look: a
    /// group number that is not its own is never scanned.
    pub(super) fn left_behind(
        alive: &crate::reap::Alive,
    ) -> Result<Vec<crate::reap::Leftover>, WeftonError> {
        let id = alive.pid();
        // The root's own row, unreaped and stable: it proves leadership
        // and gives the session and start every member must prove. A root
        // that leads no group has no look: a group number that is not its
        // own is never scanned. Our own group is never the look's target.
        let root = match crate::proc_ref::platform::read_stat_at(std::path::Path::new("/proc"), id)
        {
            crate::proc_ref::platform::ReadOutcome::Present(entry) => entry,
            _ => return Err(error(id, "group scan failed")),
        };
        if root.pgid != id || !crate::bounded::descendants::own_pgid().is_some_and(|own| own != id)
        {
            return Ok(Vec::new());
        }
        let key = crate::group_look::GroupKey::from_alive(alive);
        let listed = crate::group_look::candidates(std::path::Path::new("/proc"), &key)
            .map_err(|_| error(id, "group scan failed"))?;
        let expect = crate::proc_ref::Membership {
            pgid: id,
            session: root.session,
            start: crate::proc_ref::StartProof::SinceRoot(root.start),
        };
        // Portions in pid order, so the kept pins are deterministic:
        // each take releases past the bound at once, and the loop never
        // fills the table it still reads from.
        let mut listed = listed;
        listed.sort_unstable();
        let mut taker = crate::proc_ref::PinTaker::new();
        let mut left = Vec::new();
        for pid in listed {
            if pid == id {
                continue;
            }
            // A row that cannot be read fails the whole look: a member
            // whose stat cannot be read is never silently skipped (under
            // descriptor pressure the adoption below would see the same
            // failure and drop it without a word, and the reap would
            // then report an empty group with it alive).
            if matches!(
                crate::proc_ref::platform::read_stat_at(std::path::Path::new("/proc"), pid),
                crate::proc_ref::platform::ReadOutcome::Unreadable
            ) {
                return Err(error(id, "group scan failed"));
            }
            // Proven means taken down, through the pidfd opened first: a
            // number recycled to a stranger or a member that left is no
            // member and is skipped, never an error of the look.
            if let Some(mut member) = crate::proc_ref::Signallable::adopt(pid, &expect, None) {
                taker.take(&mut member);
                left.push(crate::reap::Leftover { member });
            }
        }
        left.sort_by_key(|one| one.pid());
        crate::proc_ref::trim_pins_to_bound(left.iter_mut().map(|one| &mut one.member));
        Ok(left)
    }
    fn stat_if_present(
        pid: u32,
        read: &dyn Fn(u32) -> std::io::Result<Stat>,
    ) -> std::io::Result<Option<Stat>> {
        match read(pid) {
            Ok(value) => Ok(Some(value)),
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(libc::ESRCH) =>
            {
                Ok(None)
            }
            Err(e)
                if e.raw_os_error() == Some(libc::EIO)
                    || e.kind() == std::io::ErrorKind::InvalidData =>
            {
                match std::fs::metadata(format!("/proc/{pid}")) {
                    Err(missing)
                        if missing.kind() == std::io::ErrorKind::NotFound
                            || missing.raw_os_error() == Some(libc::ESRCH) =>
                    {
                        Ok(None)
                    }
                    _ => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }
    fn gone(error: &std::io::Error) -> bool {
        error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
    }
    fn task_list(pid: u32) -> std::io::Result<Vec<u32>> {
        let mut tasks = Vec::new();
        for entry in std::fs::read_dir(format!("/proc/{pid}/task"))? {
            let entry = entry?;
            let name = entry.file_name();
            let tid = name
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
            tasks.push(tid);
        }
        Ok(tasks)
    }
    fn task_state(pid: u32, tid: u32) -> std::io::Result<String> {
        let path = format!("/proc/{pid}/task/{tid}/stat");
        let result = std::fs::read(&path).and_then(|raw| parse_stat_bytes(&raw));
        match result {
            Ok(stat) => Ok(stat.state),
            Err(e)
                if e.raw_os_error() == Some(libc::EIO)
                    || e.kind() == std::io::ErrorKind::InvalidData =>
            {
                match std::fs::metadata(&path) {
                    Err(missing) if gone(&missing) => Err(std::io::ErrorKind::NotFound.into()),
                    _ => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }
    fn tasks_are_live(
        pid: u32,
        list: &dyn Fn(u32) -> std::io::Result<Vec<u32>>,
        read: &dyn Fn(u32, u32) -> std::io::Result<String>,
    ) -> std::io::Result<bool> {
        let tasks = match list(pid) {
            Ok(tasks) => tasks,
            Err(e) if gone(&e) => return Ok(false),
            Err(e) => return Err(e),
        };
        for tid in tasks {
            if tid == pid {
                continue;
            }
            match read(pid, tid) {
                Ok(state) if state != "Z" && state != "X" => return Ok(true),
                Ok(_) => {}
                Err(e) if gone(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    }
    fn is_live_member(
        pid: u32,
        stat: &Stat,
        id: u32,
        root_start: u64,
        tasks: &dyn Fn(u32) -> std::io::Result<bool>,
    ) -> Result<bool, WeftonError> {
        if stat.pgid != id || stat.start < root_start {
            return Ok(false);
        }
        if stat.state != "Z" && stat.state != "X" {
            return Ok(true);
        }
        tasks(pid).map_err(|_| error(id, "group scan failed"))
    }
    /// The live members of our own unreaped child's group. The proof is
    /// asked again at every call: a child reaped since refuses the look.
    pub(super) fn live_members(
        child: &Waited,
        rec: &Record,
    ) -> Result<Vec<crate::proc_ref::Signallable>, WeftonError> {
        let id = child.id_for_words();
        let Some(alive) = child.unreaped() else {
            return Err(error(
                id,
                "cleanup could not be confirmed because the root was reaped before close",
            ));
        };
        members(&crate::group_look::GroupKey::from_alive(&alive), rec)
    }
    pub(super) fn members(
        key: &crate::group_look::GroupKey,
        rec: &Record,
    ) -> Result<Vec<crate::proc_ref::Signallable>, WeftonError> {
        let id = key.pgid();
        if boot().map_err(|_| error(id, "group scan failed"))? != rec.boot {
            return Err(error(id, "group scan failed"));
        }
        // The root's own row gives the session every member must prove.
        // A root that leads no group lists nothing.
        let root = match crate::proc_ref::platform::read_stat_at(std::path::Path::new("/proc"), id)
        {
            crate::proc_ref::platform::ReadOutcome::Present(entry) => entry,
            _ => return Err(error(id, "group scan failed")),
        };
        if root.pgid != id {
            return Ok(Vec::new());
        }
        let listed = crate::group_look::candidates(std::path::Path::new("/proc"), key)
            .map_err(|_| error(id, "group scan failed"))?;
        let expect = crate::proc_ref::Membership {
            pgid: id,
            session: root.session,
            start: crate::proc_ref::StartProof::SinceRoot(rec.start),
        };
        let mut live = Vec::new();
        // Portions: each take releases past the bound at once, so the
        // loop never fills the table the adoption reads still need.
        let mut taker = crate::proc_ref::PinTaker::new();
        for pid in listed {
            match stat_if_present(pid, &stat) {
                Ok(Some(s)) => {
                    if is_live_member(pid, &s, id, rec.start, &|pid| {
                        tasks_are_live(pid, &task_list, &task_state)
                    })? && let Some(mut adopted) =
                        crate::proc_ref::Signallable::adopt(pid, &expect, None)
                    {
                        // A live member that proves no membership is no
                        // member: skipped, never an error of the scan.
                        taker.take(&mut adopted);
                        live.push(adopted);
                    }
                }
                Ok(None) => {}
                Err(_) => return Err(error(id, "group scan failed")),
            }
        }
        live.sort_unstable();
        crate::proc_ref::trim_pins_to_bound(live.iter_mut());
        Ok(live)
    }
    pub(super) fn scan(
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<Vec<u32>, WeftonError> {
        let id = tree.root_pid;
        let start = tree
            .root_start_identity
            .parse::<u64>()
            .map_err(|_| error(id, "group identity unavailable"))?;
        if id < 2 || tree.boot_identity.is_empty() {
            return Err(error(id, "group identity unavailable"));
        }
        if boot().map_err(|_| error(id, "group identity unavailable"))? != tree.boot_identity {
            return Err(error(id, "group identity unavailable"));
        }
        // The leader under the number must be the recorded one right now; a
        // zombie counts, it holds its number too. Only then the number is
        // held and the group is its own.
        let key = crate::group_look::GroupKey::from_pinned(id, start);
        let current = match key.as_ref() {
            Some(key) => record_for_key(key).ok(),
            None => None,
        };
        if let (Some(key), Some(current)) = (key.as_ref(), current) {
            if tree.boot_identity != current.boot || start != current.start {
                return Err(error(id, "group identity unavailable"));
            }
            recorded_child(id, &current)?;
            let live = members(key, &current)?;
            // The leader may have died and its number recycled during the
            // scan: unless it still proves, the list is thrown away.
            if crate::group_look::GroupKey::from_pinned(id, start).is_none() {
                return Err(error(id, "group identity unavailable"));
            }
            return Ok(live.into_iter().map(|member| member.pid()).collect());
        }
        // No record, or no proven leader: members without proof fail closed,
        // and only a group that answers nothing live at all is empty. Gone
        // rows, unreaped zombies and recycled numbers are not alive.
        match crate::group_look::group_live_empty(id, start) {
            Ok(true) => Ok(Vec::new()),
            Ok(false) => Err(error(id, "group identity unavailable")),
            Err(_) => Err(error(id, "group scan failed")),
        }
    }

    pub(super) fn scoped_group_names(
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        candidates: Vec<u32>,
    ) -> Option<Vec<(u32, String)>> {
        use std::io::Read as _;

        let root = tree.root_pid;
        let rec = record(root).ok()?;
        if tree.root_start_identity.parse::<u64>().ok()? != rec.start
            || tree.boot_identity != rec.boot
        {
            return None;
        }
        pinned_by_id(root, &rec).ok()?;
        let mut names = Vec::new();
        let mut bytes = Vec::with_capacity(4096);
        for pid in candidates.into_iter().filter(|&pid| pid != root) {
            let file = match std::fs::File::open(format!("/proc/{pid}/stat")) {
                Ok(file) => file,
                Err(error) if gone(&error) => continue,
                Err(_) => return None,
            };
            bytes.clear();
            match file.take(4096).read_to_end(&mut bytes) {
                Ok(_) => {}
                Err(error) if gone(&error) => continue,
                Err(_) => return None,
            }
            let member = parse_stat_bytes(&bytes).ok()?;
            if is_live_member(pid, &member, root, rec.start, &|pid| {
                tasks_are_live(pid, &task_list, &task_state)
            })
            .ok()?
            {
                let start = bytes.iter().position(|&byte| byte == b'(')? + 1;
                let end = bytes.iter().rposition(|&byte| byte == b')')?;
                let name = std::str::from_utf8(bytes.get(start..end)?).ok()?;
                names.push((pid, name.trim_end().to_owned()));
            }
        }
        Some(names)
    }
    fn close_error(id: u32, failure: WeftonError) -> WeftonError {
        if failure == super::spawn_timeout() {
            error(id, "group cleanup deadline exceeded")
        } else {
            failure
        }
    }
    /// How long a finished close may wait for the group records.
    const FINISH_BOUND: Duration = Duration::from_secs(1);
    fn finish_owned<T>(
        id: u32,
        rec: &Record,
        deadline: Instant,
        finish: impl FnOnce() -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        // The deadline says how long to wait for processes to end. They have
        // ended here, so a deadline that passed during the look takes nothing
        // back: only the wait for the record is bounded.
        let deadline = deadline.max(Instant::now() + FINISH_BOUND);
        finish_owned_in(groups(), id, rec, Some(deadline), finish)
    }
    fn finish_owned_in<T>(
        registry: &Mutex<BTreeMap<u32, Record>>,
        id: u32,
        rec: &Record,
        deadline: Option<Instant>,
        finish: impl FnOnce() -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let mut records = match deadline {
            Some(deadline) => super::lock_before(registry, || Instant::now() >= deadline)
                .ok_or_else(|| error(id, "group cleanup deadline exceeded"))?,
            None => registry
                .lock()
                .map_err(|_| error(id, "group identity unavailable"))?,
        };
        match records.get(&id) {
            Some(current) if current.boot == rec.boot && current.start == rec.start => {}
            _ => return Err(error(id, "group identity unavailable")),
        }
        let result = finish()?;
        records.remove(&id);
        Ok(result)
    }
    fn pause(deadline: Instant) {
        std::thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10)),
        );
    }
    /// Name a real-time signal distinctly (`SIGRTMIN`, `SIGRTMIN+k`, `SIGRTMAX`).
    /// Returns `None` for non-real-time numbers so the fixed table below applies.
    fn rt_signal_name(n: i32) -> Option<String> {
        let min = libc::SIGRTMIN();
        let max = libc::SIGRTMAX();
        if !(min..=max).contains(&n) {
            return None;
        }
        if n == min {
            Some("SIGRTMIN".to_string())
        } else if n == max {
            Some("SIGRTMAX".to_string())
        } else {
            Some(format!("SIGRTMIN+{}", n - min))
        }
    }
    pub(super) fn report(
        id: u32,
        status: ExitStatus,
        scope: Option<KillScope>,
    ) -> Result<GroupCloseReport, WeftonError> {
        use std::os::unix::process::ExitStatusExt;
        let signal = match status.signal() {
            None => None,
            Some(n) => {
                if let Some(name) = rt_signal_name(n) {
                    Some(name)
                } else {
                    let name = match n {
                        libc::SIGHUP => "SIGHUP",
                        libc::SIGINT => "SIGINT",
                        libc::SIGQUIT => "SIGQUIT",
                        libc::SIGILL => "SIGILL",
                        libc::SIGTRAP => "SIGTRAP",
                        libc::SIGABRT => "SIGABRT",
                        libc::SIGBUS => "SIGBUS",
                        libc::SIGFPE => "SIGFPE",
                        libc::SIGKILL => "SIGKILL",
                        libc::SIGUSR1 => "SIGUSR1",
                        libc::SIGSEGV => "SIGSEGV",
                        libc::SIGUSR2 => "SIGUSR2",
                        libc::SIGPIPE => "SIGPIPE",
                        libc::SIGALRM => "SIGALRM",
                        libc::SIGTERM => "SIGTERM",
                        libc::SIGSTKFLT => "SIGSTKFLT",
                        libc::SIGCHLD => "SIGCHLD",
                        libc::SIGCONT => "SIGCONT",
                        libc::SIGSTOP => "SIGSTOP",
                        libc::SIGTSTP => "SIGTSTP",
                        libc::SIGTTIN => "SIGTTIN",
                        libc::SIGTTOU => "SIGTTOU",
                        libc::SIGURG => "SIGURG",
                        libc::SIGXCPU => "SIGXCPU",
                        libc::SIGXFSZ => "SIGXFSZ",
                        libc::SIGVTALRM => "SIGVTALRM",
                        libc::SIGPROF => "SIGPROF",
                        libc::SIGWINCH => "SIGWINCH",
                        libc::SIGIO => "SIGIO",
                        libc::SIGPWR => "SIGPWR",
                        libc::SIGSYS => "SIGSYS",
                        _ => return Err(error(id, "root signal unavailable")),
                    };
                    Some(name.to_string())
                }
            }
        };
        Ok(GroupCloseReport {
            scope,
            exit_code: status.code(),
            signal,
        })
    }
    fn verify_after_signal(
        id: u32,
        deadline: Instant,
        signal: &dyn Fn() -> Result<(), WeftonError>,
        pin: &dyn Fn() -> Result<bool, WeftonError>,
        scan: &dyn Fn() -> Result<Vec<u32>, WeftonError>,
        now: &dyn Fn() -> Instant,
        wait: &dyn Fn(),
    ) -> Result<(), WeftonError> {
        signal()?;
        loop {
            let exited = pin()?;
            let active = scan()?;
            if exited && active.is_empty() {
                return Ok(());
            }
            if now() >= deadline {
                let mut failure = error(id, "group cleanup deadline exceeded");
                failure.details.insert(
                    "remaining_members".into(),
                    JsonValue::Number(JsonNumber::Unsigned(active.len() as u64)),
                );
                return Err(failure);
            }
            wait();
        }
    }
    pub(super) fn close(
        child: &mut Waited,
        drain: bool,
        deadline: Instant,
        term_grace: Option<Duration>,
    ) -> Result<GroupCloseReport, WeftonError> {
        let id = child.id_for_words();
        // Every number below is the child's own only until somebody reaps it.
        let Some(proof) = child.unreaped() else {
            return Err(error(
                id,
                "cleanup could not be confirmed because the root was reaped before close",
            ));
        };
        let rec = record_before(&proof, deadline).map_err(|failure| close_error(id, failure))?;
        let grace = match Instant::now().checked_add(super::drain_grace()) {
            Some(end) => end.min(deadline),
            None => deadline,
        };
        loop {
            let exited = pinned(child, &rec)?;
            if exited {
                let active = live_members(child, &rec)?;
                if active.is_empty() {
                    // Proven empty above: the reap records that instead of
                    // taking a second look under the registry lock.
                    return finish_owned(id, &rec, deadline, || {
                        let status = child
                            .try_wait_proven_empty()
                            .map_err(|_| error(id, "root wait failed"))?
                            .ok_or_else(|| error(id, "root wait failed"))?;
                        report(id, status, None)
                    });
                }
                break;
            }
            if !drain || Instant::now() >= grace {
                break;
            }
            pause(grace);
        }
        if Instant::now() >= deadline {
            return Err(error(id, "group cleanup deadline exceeded"));
        }
        pinned(child, &rec)?;
        // The order rule: the child is our own unreaped spawn, so its
        // number and group cannot be given out again; the pin above
        // (boot, start, group, read immediately before) is the look.
        // Hard cleanup uses that pin alone. A failed graceful scan
        // cannot abort a kill it already authorised. Then the group is
        // proven empty, and the root is reaped last inside
        // `finish_owned`. Nothing signals this id or group after that
        // reap.
        if let Some(term_grace) = term_grace {
            // Group TERM would end the outer bubblewrap monitor while
            // its guest is still saving. Use the same targets as session stop.
            if let Ok(members) = live_members(child, &rec) {
                let _ = crate::pid_signal::ask_held_turn_stop(&members);
            }
            let term_end = match Instant::now().checked_add(term_grace) {
                Some(end) => end.min(deadline),
                None => deadline,
            };
            loop {
                if pinned(child, &rec)? && live_members(child, &rec)?.is_empty() {
                    return finish_owned(id, &rec, deadline, || {
                        let status = child
                            .try_wait()
                            .map_err(|_| error(id, "root wait failed"))?
                            .ok_or_else(|| error(id, "root wait failed"))?;
                        report(id, status, Some(KillScope::Group))
                    });
                }
                if Instant::now() >= term_end {
                    break;
                }
                pause(term_end);
            }
            if Instant::now() >= deadline {
                return Err(error(id, "group cleanup deadline exceeded"));
            }
        }
        verify_after_signal(
            id,
            deadline,
            &|| {
                // The pin above authorised this signal; no member
                // pre-check: a scan at signal time can only fail on
                // churn and abort a signal already authorised.
                child
                    .kill_group()
                    .then_some(())
                    .ok_or_else(|| error(id, "group kill failed"))
            },
            &|| pinned(child, &rec),
            &|| {
                live_members(child, &rec)
                    .map(|live| live.into_iter().map(|member| member.pid()).collect())
            },
            &Instant::now,
            &|| pause(deadline),
        )?;
        finish_owned(id, &rec, deadline, || {
            let status = child
                .try_wait()
                .map_err(|_| error(id, "root wait failed"))?
                .ok_or_else(|| error(id, "root wait failed"))?;
            report(id, status, Some(KillScope::Group))
        })
    }

    pub(super) fn finish_empty_scope(
        child: &mut Waited,
        start: u64,
        deadline: Instant,
    ) -> Result<GroupCloseReport, WeftonError> {
        let id = child.id_for_words();
        let rec = record(id).map_err(|failure| close_error(id, failure))?;
        if rec.start != start || !pinned_by_id(id, &rec)? {
            return Err(error(id, "root wait failed"));
        }
        finish_owned(id, &rec, deadline, || {
            let status = child
                .try_wait()
                .map_err(|_| error(id, "root wait failed"))?
                .ok_or_else(|| error(id, "root wait failed"))?;
            report(id, status, None)
        })
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::Cell;
        fn stat_line(state: &str) -> String {
            format!(
                "123 (worker ) with spaces) {state} 1 7 {} 12345",
                "0 ".repeat(16)
            )
        }
        #[test]
        fn stat_parser_uses_last_parenthesis() {
            match parse_stat(&stat_line("S")) {
                Ok(stat) => {
                    assert_eq!(stat.state, "S");
                    assert_eq!(stat.pgid, 7);
                    assert_eq!(stat.start, 12345);
                    assert_eq!(
                        is_live_member(123, &stat, 7, 12345, &|_| Ok(false)),
                        Ok(true)
                    );
                }
                Err(e) => panic!("stat parse failed: {e}"),
            }
        }
        #[test]
        fn stat_parser_keeps_zombie_identity() {
            match parse_stat(&stat_line("Z")) {
                Ok(stat) => {
                    assert_eq!(stat.state, "Z");
                    assert_eq!(stat.pgid, 7);
                    assert_eq!(stat.start, 12345);
                    assert_eq!(
                        is_live_member(123, &stat, 7, 12345, &|_| Ok(false)),
                        Ok(false)
                    );
                }
                Err(e) => panic!("zombie stat parse failed: {e}"),
            }
        }
        fn zombie() -> Stat {
            Stat {
                state: "Z".into(),
                pgid: 7,
                start: 12345,
            }
        }
        #[test]
        fn zombie_leader_with_live_thread_is_member() {
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(pid, &|_| Ok(vec![123, 124]), &|_, _| Ok("S".into()))
            });
            assert_eq!(result, Ok(true));
        }
        #[test]
        fn zombie_leader_with_only_dead_tasks_is_not_member() {
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(pid, &|_| Ok(vec![123, 124, 125]), &|_, tid| {
                    Ok(if tid == 124 { "Z" } else { "X" }.into())
                })
            });
            assert_eq!(result, Ok(false));
        }
        #[test]
        fn vanished_task_directory_is_not_member() {
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(
                    pid,
                    &|_| Err(std::io::ErrorKind::NotFound.into()),
                    &|_, _| panic!("no task stat should be read"),
                )
            });
            assert_eq!(result, Ok(false));
        }
        #[test]
        fn unreadable_task_directory_is_typed_uncertainty() {
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(
                    pid,
                    &|_| Err(std::io::ErrorKind::PermissionDenied.into()),
                    &|_, _| panic!("no task stat should be read"),
                )
            });
            assert_eq!(result, Err(error(7, "group scan failed")));
        }
        #[test]
        fn single_zombie_task_is_not_member() {
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(pid, &|_| Ok(vec![123]), &|_, _| {
                    panic!("leader stat must not be reread")
                })
            });
            assert_eq!(result, Ok(false));
        }
        #[test]
        fn vanished_and_unreadable_task_stats_are_distinct() {
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(pid, &|_| Ok(vec![123, 124]), &|_, _| {
                    Err(std::io::ErrorKind::NotFound.into())
                })
            });
            assert_eq!(result, Ok(false));
            let result = is_live_member(123, &zombie(), 7, 12345, &|pid| {
                tasks_are_live(pid, &|_| Ok(vec![123, 124]), &|_, _| {
                    Err(std::io::ErrorKind::PermissionDenied.into())
                })
            });
            assert_eq!(result, Err(error(7, "group scan failed")));
        }
        #[test]
        fn disappeared_entry_is_skipped_but_denial_is_not() {
            let missing = stat_if_present(17, &|_| Err(std::io::ErrorKind::NotFound.into()));
            assert!(matches!(missing, Ok(None)));
            let gone =
                stat_if_present(17, &|_| Err(std::io::Error::from_raw_os_error(libc::ESRCH)));
            assert!(matches!(gone, Ok(None)));
            let denied = stat_if_present(17, &|_| Err(std::io::ErrorKind::PermissionDenied.into()));
            assert!(matches!(denied, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied));
            let vanished = stat_if_present(u32::MAX, &|_| {
                Err(std::io::Error::from_raw_os_error(libc::EIO))
            });
            assert!(matches!(vanished, Ok(None)));
            let truncated =
                stat_if_present(u32::MAX, &|_| Err(std::io::ErrorKind::InvalidData.into()));
            assert!(matches!(truncated, Ok(None)));
            let present = stat_if_present(std::process::id(), &|_| {
                Err(std::io::Error::from_raw_os_error(libc::EIO))
            });
            assert!(matches!(present, Err(e) if e.raw_os_error() == Some(libc::EIO)));
        }
        #[test]
        fn registry_is_locked_across_reap_and_removal() {
            let id = u32::MAX - 1;
            let rec = Record {
                boot: "test".into(),
                start: 1,
                closed: false,
            };
            let registry = Mutex::new(BTreeMap::from([(id, rec.clone())]));
            let result = finish_owned_in(&registry, id, &rec, None, || {
                assert!(matches!(
                    registry.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                Ok(())
            });
            assert!(result.is_ok());
            match registry.lock() {
                Ok(map) => assert!(!map.contains_key(&id)),
                Err(_) => panic!("registry lock unavailable"),
            };
        }
        #[test]
        fn inherited_stdio_is_not_replaced_by_pipes() {
            let mut child = test_child_with_stdio(false);
            assert!(child.0.stdin_mut().is_none());
            assert!(child.0.stdout_mut().is_none());
            assert!(child.0.stderr_mut().is_none());
            for fd in 0..=2 {
                let parent = match std::fs::read_link(format!("/proc/self/fd/{fd}")) {
                    Ok(target) => target,
                    Err(error) => panic!("parent fd {fd} unavailable: {error}"),
                };
                let target =
                    match std::fs::read_link(format!("/proc/{}/fd/{fd}", child.0.id_for_words())) {
                        Ok(target) => target,
                        Err(error) => panic!("child fd {fd} unavailable: {error}"),
                    };
                assert_eq!(target, parent);
            }
        }
        struct Guard(Waited);
        impl Drop for Guard {
            fn drop(&mut self) {
                if let Some(pid) = i32::try_from(self.0.id_for_words())
                    .ok()
                    .and_then(Pid::from_raw)
                    && waitid(
                        WaitId::Pid(pid),
                        WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
                    )
                    .is_ok()
                {
                    let _ = rustix::process::kill_process_group(pid, Signal::KILL);
                }
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn test_child() -> Guard {
            test_child_with_stdio(true)
        }
        // The core limit in bytes: `ulimit` prints 512-byte blocks and
        // reads 1 byte back as 0, so only the kernel's own file says 1.
        const READ_CORE_LIMIT: &str = "while read -r a b c d e f rest; do if [ \"$a $b $c $d\" = \"Max core file size\" ]; then echo \"$e $f\"; fi; done </proc/self/limits";
        #[test]
        fn scope_marked_spawn_arms_the_core_limit_and_plain_spawn_does_not() {
            use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
            use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
            fn limits_of(marked: bool) -> String {
                let controls = if marked {
                    SpawnControls {
                        systemd_scope_oom: true,
                        ..SpawnControls::none()
                    }
                } else {
                    SpawnControls::none()
                };
                let request = ProcessSpawnRequest {
                    controls,
                    command: "/bin/sh".into(),
                    argv: vec!["-c".into(), READ_CORE_LIMIT.into()],
                    cwd: std::env::temp_dir(),
                    environment: Default::default(),
                    deadline: PlatformDeadline {
                        operation_id: "test".into(),
                        phase: "spawn".into(),
                        remaining_ms: 3000,
                        absolute_not_after_utc: None,
                        clock_evidence: ClockEvidence::Unconfirmed,
                    },
                };
                let deadline = super::super::spawn_deadline(&request.deadline).unwrap();
                let mut child =
                    match super::super::spawn_group_leader_with_stdio(&request, true, deadline) {
                        Ok(child) => child,
                        Err(e) => panic!("spawn failed: {e:?}"),
                    };
                let mut text = String::new();
                use std::io::Read as _;
                child
                    .take_stdout()
                    .expect("piped stdout")
                    .read_to_string(&mut text)
                    .expect("read");
                let status = child.wait().expect("wait");
                assert!(status.success());
                text
            }
            let mut current = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: getrlimit only reads the calling process.
            #[allow(unsafe_code)]
            let read = unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut current) };
            assert_eq!(read, 0);
            // The mark means "this child starts a box": its crash must not
            // reach the person's crash window (0 only when the host itself
            // forbids cores, which is then left alone).
            let expected = if current.rlim_max == 0 {
                "0 0\n"
            } else {
                "1 1\n"
            };
            assert_eq!(limits_of(true), expected);
            // Without the mark the child keeps the host's own limit.
            let plain = std::process::Command::new("/bin/sh")
                .args(["-c", READ_CORE_LIMIT])
                .output()
                .expect("plain spawn");
            assert!(plain.status.success());
            assert_eq!(limits_of(false), String::from_utf8_lossy(&plain.stdout));
        }
        fn test_child_with_stdio(piped: bool) -> Guard {
            use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
            let request = wefton_execution_ports::process::ProcessSpawnRequest {
                controls: wefton_execution_ports::process::SpawnControls::none(),
                command: "/bin/sleep".into(),
                argv: vec!["30".into()],
                cwd: std::env::temp_dir(),
                environment: Default::default(),
                deadline: PlatformDeadline {
                    operation_id: "test".into(),
                    phase: "spawn".into(),
                    remaining_ms: 3000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Unconfirmed,
                },
            };
            let deadline = super::super::spawn_deadline(&request.deadline).unwrap();
            match super::super::spawn_group_leader_with_stdio(&request, piped, deadline) {
                Ok(child) => Guard(child),
                Err(e) => panic!("spawn failed: {e:?}"),
            }
        }
        #[test]
        fn replacement_allows_next_spawn_to_close() {
            let mut first = test_child();
            let first_id = first.0.id_for_words();
            assert!(
                close(
                    &mut first.0,
                    false,
                    Instant::now() + Duration::from_secs(3),
                    None
                )
                .is_ok()
            );
            assert!(record_inner(first_id).is_err());
            let mut second = test_child();
            let id = second.0.id_for_words();
            if id != first_id {
                let current = match record_inner(id) {
                    Ok(record) => record,
                    Err(e) => panic!("missing record: {e:?}"),
                };
                if let Ok(mut map) = groups().lock() {
                    map.insert(
                        id,
                        Record {
                            boot: current.boot,
                            start: current.start.wrapping_add(1),
                            closed: true,
                        },
                    );
                } else {
                    panic!("registry lock unavailable");
                }
                let registered = register(&second.0, Instant::now() + Duration::from_secs(3));
                assert_eq!(registered, Ok(()));
            }
            assert!(
                close(
                    &mut second.0,
                    false,
                    Instant::now() + Duration::from_secs(3),
                    None
                )
                .is_ok()
            );
            assert!(record_inner(id).is_err());
        }
        #[test]
        fn stalled_group_retains_record_and_times_out() {
            let id = std::process::id();
            let start = match stat(id) {
                Ok(value) => value.start,
                Err(e) => panic!("current process stat failed: {e}"),
            };
            let boot = match boot() {
                Ok(value) => value,
                Err(e) => panic!("boot identity failed: {e}"),
            };
            if let Ok(mut map) = groups().lock() {
                map.insert(
                    id,
                    Record {
                        boot,
                        start,
                        closed: false,
                    },
                );
            } else {
                panic!("registry lock unavailable");
            }
            let start = Instant::now();
            let clock = Cell::new(start);
            let signaled = Cell::new(false);
            let result = verify_after_signal(
                id,
                start + Duration::from_millis(5),
                &|| {
                    signaled.set(true);
                    Ok(())
                },
                &|| Ok(true),
                &|| Ok(vec![17, 18]),
                &|| clock.get(),
                &|| clock.set(clock.get() + Duration::from_millis(1)),
            );
            assert!(signaled.get());
            assert_eq!(clock.get(), start + Duration::from_millis(5));
            match result {
                Err(failure) => {
                    assert_eq!(failure.code, ErrorCode::IoError);
                    assert_eq!(failure.message, "group cleanup deadline exceeded");
                    assert_eq!(
                        failure.details.get("group_id"),
                        Some(&JsonValue::Number(JsonNumber::Unsigned(u64::from(id))))
                    );
                    assert_eq!(
                        failure.details.get("remaining_members"),
                        Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
                    );
                }
                Ok(()) => panic!("stalled group reported complete"),
            }
            assert!(record_inner(id).is_ok());
            if let Ok(mut map) = groups().lock() {
                map.remove(&id);
            }
        }
        #[test]
        fn a_reap_of_an_empty_group_removes_its_record() {
            let mut command = std::process::Command::new("/bin/true");
            let mut child = crate::process_group::spawn_grouped(&mut command).unwrap();
            let id = child.id_for_words();
            let (_, start) = crate::process_group::register_gated_group(
                &child,
                Instant::now() + Duration::from_secs(3),
            )
            .unwrap();
            assert!(record_inner(id).is_ok());
            child.wait().unwrap();
            // Gone, or a stranger's under a recycled number: either way our
            // empty group's record must not survive the reap.
            match record_inner(id) {
                Err(_) => {}
                Ok(rec) => assert_ne!(
                    rec.start, start,
                    "our empty group's record must go away at the reap"
                ),
            }
        }
        #[test]
        fn taking_the_leftovers_costs_less_than_a_millisecond() {
            // A grouped root, ended but unreaped, with one member: the look
            // the reap takes, timed. The bound below is generous against
            // loaded hosts; the measured mean is what the report checks
            // against the millisecond budget.
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", "sleep 30 >/dev/null 2>&1 & exit 0"]);
            let mut root = crate::process_group::spawn_grouped(&mut command).unwrap();
            for _ in 0..200 {
                if root.ended().unwrap().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(root.ended().unwrap().is_some(), "root must end");
            let alive = root.unreaped().expect("root unreaped while timed");
            let first = left_behind(&alive).unwrap();
            assert_eq!(first.len(), 1, "one member must be taken down");
            let member = first[0].pid();
            let member_start = first[0].member.start();
            let procs = std::fs::read_dir("/proc")
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| {
                            entry
                                .file_name()
                                .to_str()
                                .is_some_and(|name| name.bytes().all(|byte| byte.is_ascii_digit()))
                        })
                        .count()
                })
                .unwrap_or(0);
            let rounds = 50;
            let mut total_us: u128 = 0;
            let mut enum_us: u128 = 0;
            for _ in 0..rounds {
                let key = crate::group_look::GroupKey::from_alive(&alive);
                let begin = Instant::now();
                let _ = crate::group_look::candidates(std::path::Path::new("/proc"), &key).unwrap();
                enum_us += begin.elapsed().as_micros();
                let begin = Instant::now();
                let _ = left_behind(&alive).unwrap();
                total_us += begin.elapsed().as_micros();
            }
            let mean_us = total_us / u128::from(rounds as u32);
            let mean_enum_us = enum_us / u128::from(rounds as u32);
            wefton_foundation::eprintln_clean!(
                "leftovers look: {procs} processes, mean {mean_us}us per look ({mean_enum_us}us enumeration, {rounds} rounds)"
            );
            assert!(
                mean_us < 1_000_000,
                "take-down hangs: {mean_us}us per look with {procs} processes"
            );
            root.wait().unwrap();
            if let Some(target) = crate::proc_ref::Signallable::adopt_recorded(member, member_start)
            {
                target.signal(rustix::process::Signal::KILL);
            }
        }
    }
}
pub fn spawn_group_leader(
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
) -> Result<crate::reap::Waited, wefton_foundation::core_error::WeftonError> {
    #[cfg(target_os = "linux")]
    let deadline = spawn_deadline(&request.deadline)?;
    #[cfg(not(target_os = "linux"))]
    let deadline = std::time::Instant::now();
    spawn_group_leader_with_stdio(request, true, deadline)
}
pub fn spawn_grouped(command: &mut std::process::Command) -> std::io::Result<crate::reap::Waited> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = wefton_foundation::spawn_gate::exclusive(|| crate::reap::Waited::spawn(command))?;
    #[cfg(target_os = "linux")]
    {
        let mut child = child;
        if let Err(error) = linux::register(
            &child,
            std::time::Instant::now() + std::time::Duration::from_secs(1),
        ) {
            linux::terminate_failed_spawn(&mut child);
            return Err(std::io::Error::other(error.message));
        }
        Ok(child)
    }
    #[cfg(not(target_os = "linux"))]
    Ok(child)
}
#[cfg(target_os = "linux")]
pub(crate) fn spawn_grouped_bounded(
    command: &mut std::process::Command,
    work_end: std::time::Instant,
    cleanup_end: std::time::Instant,
) -> Result<crate::reap::Waited, (std::io::Error, bool)> {
    use std::os::unix::process::CommandExt;
    let reservation = cleanup::reserve_before(work_end).map_err(|error| {
        if error == spawn_timeout() {
            (spawn_deadline_io(), false)
        } else {
            (std::io::Error::other(error.message), false)
        }
    })?;
    let child =
        crate::reap::Waited::spawn(command.process_group(0)).map_err(|error| (error, false))?;
    if let Err(error) = linux::register(&child, work_end) {
        let (error, retained) =
            cleanup::registration_failed_owned(child, reservation, error, cleanup_end);
        let expired = retained.is_none() && error == spawn_timeout();
        let io = if expired {
            spawn_deadline_io()
        } else {
            std::io::Error::other(error.message)
        };
        return Err((io, retained.is_some()));
    }
    Ok(child)
}

pub fn grouped_root_exited(child: &mut crate::reap::Waited) -> std::io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        child.ended().map(|status| status.is_some())
    }
    #[cfg(not(target_os = "linux"))]
    Ok(child.try_wait()?.is_some())
}
pub(crate) fn spawn_group_leader_with_stdio(
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    piped: bool,
    deadline: std::time::Instant,
) -> Result<crate::reap::Waited, wefton_foundation::core_error::WeftonError> {
    spawn_group_leader_owned(request, piped, deadline, false)
        .map(|(child, _)| child)
        .map_err(|(error, _)| error)
}

pub(crate) type PendingGroup = (u32, std::sync::Arc<std::sync::atomic::AtomicBool>);

pub(crate) fn spawn_group_leader_owned(
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
    piped: bool,
    deadline: std::time::Instant,
    detached: bool,
) -> Result<
    (crate::reap::Waited, Option<std::io::PipeReader>),
    (
        wefton_foundation::core_error::WeftonError,
        Option<PendingGroup>,
    ),
> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        if std::time::Instant::now() >= deadline {
            return Err((spawn_timeout(), None));
        }
        let controls =
            controls::Prepared::new(&request.controls, &request.argv).map_err(|e| (e, None))?;
        let reservation = cleanup::reserve_before(deadline).map_err(|e| (e, None))?;
        let mut command = Command::new(&request.command);
        let receipt = crate::scope_holder::configure(request, &mut command)
            .map_err(|_| (unsupported_or_io(false), None))?;
        command
            .current_dir(&request.cwd)
            .env_clear()
            .envs(&request.environment)
            .process_group(0);
        if piped {
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        } else if request.controls.stdio_null {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        }
        if std::time::Instant::now() >= deadline {
            return Err((spawn_timeout(), None));
        }
        // The death signal is set before exec and the parent checked
        // afterwards. `attach` composes the same into its own hook when it
        // runs, replacing this one; without controls this one stands. A
        // detached child must outlive its starter: never armed.
        if !detached {
            crate::die_with_parent::arm(&mut command);
        }
        if request.controls.cgroup.is_some() || !request.controls.inherited_fds.is_empty() {
            controls.attach(&mut command, detached);
        }
        // The scope mark means "this child starts a box".
        if request.controls.systemd_scope_oom {
            crate::core_limit::arm(&mut command);
        }
        let child = crate::reap::Waited::spawn(&mut command)
            .map_err(|_| (unsupported_or_io(false), None))?;
        if let Err(e) = linux::register(&child, deadline) {
            return Err(cleanup::registration_failed_owned(
                child,
                reservation,
                e,
                deadline,
            ));
        }
        drop(reservation);
        Ok((child, receipt))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (request, piped, deadline, detached);
        Err((unsupported_or_io(true), None))
    }
}
fn unsupported_or_io(unsupported: bool) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    WeftonError {
        code: if unsupported {
            ErrorCode::Unsupported
        } else {
            ErrorCode::IoError
        },
        message: if unsupported {
            "process group unavailable"
        } else {
            "process spawn failed"
        }
        .into(),
        details: Default::default(),
    }
}
#[cfg(target_os = "linux")]
pub fn register_gated_group(
    child: &crate::reap::Waited,
    deadline: std::time::Instant,
) -> Result<(String, u64), wefton_foundation::core_error::WeftonError> {
    linux::register(child, deadline)?;
    let Some(alive) = child.unreaped() else {
        return Err(linux::reaped_before_close(child.id_for_words()));
    };
    let record = linux::record_before(&alive, deadline)?;
    Ok((record.boot, record.start))
}

pub fn kill_group(
    child: &mut crate::reap::Waited,
    deadline: std::time::Instant,
) -> Result<crate::kill_tree::KillScope, wefton_foundation::core_error::WeftonError> {
    #[cfg(target_os = "linux")]
    {
        linux::close(child, false, deadline, None)?
            .scope
            .ok_or_else(|| unsupported_or_io(false))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (child, deadline);
        Err(unsupported_or_io(true))
    }
}
pub fn live_descendants(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
    #[cfg(target_os = "linux")]
    {
        linux::scan(tree)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tree;
        Err(unsupported_or_io(true))
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn scoped_group_names(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    candidates: Vec<u32>,
) -> Option<Vec<(u32, String)>> {
    linux::scoped_group_names(tree, candidates)
}
/// Whether the Linux group registry still holds `id`. `None` when the
/// registry is unusable; the caller must then take the ordinary path.
#[cfg(target_os = "linux")]
pub(crate) fn group_record_present(id: u32) -> Option<bool> {
    linux::record_present(id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupCloseReport {
    pub scope: Option<crate::kill_tree::KillScope>,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}
#[cfg(target_os = "linux")]
pub(crate) fn finish_empty_scope(
    child: &mut crate::reap::Waited,
    start: u64,
    deadline: std::time::Instant,
) -> Result<GroupCloseReport, wefton_foundation::core_error::WeftonError> {
    linux::finish_empty_scope(child, start, deadline)
}

#[cfg(target_os = "linux")]
pub(crate) fn retained_root_running(id: u32) -> bool {
    linux::record(id).is_ok_and(|record| matches!(linux::pinned_by_id(id, &record), Ok(false)))
}

pub fn close_group(
    child: &mut crate::reap::Waited,
    mode: wefton_contracts::platform_tree_records::TreeCloseMode,
    deadline: std::time::Instant,
) -> Result<GroupCloseReport, wefton_foundation::core_error::WeftonError> {
    #[cfg(target_os = "linux")]
    {
        linux::close(
            child,
            matches!(
                mode,
                wefton_contracts::platform_tree_records::TreeCloseMode::Drain
            ),
            deadline,
            None,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (child, mode, deadline);
        Err(unsupported_or_io(true))
    }
}
pub fn close_group_graceful(
    child: &mut crate::reap::Waited,
    deadline: std::time::Instant,
    term_grace: std::time::Duration,
) -> Result<GroupCloseReport, wefton_foundation::core_error::WeftonError> {
    #[cfg(target_os = "linux")]
    {
        linux::close(child, false, deadline, Some(term_grace))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (child, deadline, term_grace);
        Err(unsupported_or_io(true))
    }
}
pub fn drain_grace() -> std::time::Duration {
    std::time::Duration::from_millis(5000)
}
#[cfg(target_os = "linux")]
pub(crate) fn record_rules_out_signal(alive: &crate::reap::Alive) -> bool {
    linux::record_rules_out_signal(alive)
}
#[cfg(target_os = "linux")]
pub(crate) fn record_reaped(alive: &crate::reap::Alive, start: u64, group_empty: bool) {
    linux::record_reaped(alive, start, group_empty)
}
#[cfg(target_os = "linux")]
pub(crate) fn can_signal(child: &crate::reap::Waited) -> bool {
    linux::can_signal(child)
}
/// The proven look at the reap: what is left of the group while the ended
/// but unreaped root still holds its number, each as pid plus start time
/// plus the pidfd opened then.
#[cfg(target_os = "linux")]
pub(crate) fn left_behind(
    alive: &crate::reap::Alive,
) -> Result<Vec<crate::reap::Leftover>, wefton_foundation::core_error::WeftonError> {
    linux::left_behind(alive)
}

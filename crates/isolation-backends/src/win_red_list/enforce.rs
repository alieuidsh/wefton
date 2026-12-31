//! Enforce the red list for one launch and hold it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use wefton_contracts::usage_records::UsageTurn;
use wefton_foundation::core_error::{JsonValue, WeftonError};

use crate::red_list_rules::CompiledRedList;

use super::{
    Held, RECORD_SUFFIX, Reading, RedListLaunch, RedListPlan, Settled, TURN_READING_LIFE, Target,
    at, check_sid, check_walk, flags_of, header_line, held, ledger_dir, lock, lock_until, native,
    object_line, parse_record, plan_with, read_records, reason_of, reconcile_locked, refused,
    settle, strip_record,
};

/// The red list held for one launch. `release` (or drop) removes the entries again.
#[derive(Debug)]
pub struct RedListHold {
    dir: PathBuf,
    name: String,
    hidden: Vec<PathBuf>,
    written: usize,
    released: bool,
    shared_roots: usize,
}

/// Plans and applies the red list of one launch. The ledger lock is held from before the plan
/// until every entry is written, so no other launch's release can run in between.
/// For doctor: the objects a launch would have to hide whose access list the owner cannot change
/// (`redlist_needs_admin`; a launch refuses them with `red_list_unenforceable`). Reads only: no
/// ledger, no lock, no access entry; each object is opened for an access-list change that is
/// never made.
pub fn needs_admin(
    launch: &RedListLaunch,
    red: &CompiledRedList,
) -> Result<Vec<PathBuf>, WeftonError> {
    check_sid(launch)?;
    let probe = native::AgentProbe::new(&launch.restricting_sids).map_err(at(&launch.data_root))?;
    let (_, targets, _) = plan_with(launch, red, &probe, None, None)?;
    Ok(targets
        .into_iter()
        .filter(|target| {
            matches!(
                native::open(&target.path, native::WRITE_ACCESS),
                native::Opened::Denied
            )
        })
        .map(|target| target.path)
        .collect())
}

pub(crate) fn owner_alive(pid: u32, creation: u64) -> Option<bool> {
    native::owner_alive(pid, creation)
}

pub fn enforce(launch: &RedListLaunch, red: &CompiledRedList) -> Result<RedListHold, WeftonError> {
    enforce_at(launch, red, None, None)
}

#[derive(Debug, Clone, Copy)]
pub enum TurnStart<'a> {
    Opens(&'a UsageTurn),
    Launches(Option<&'a UsageTurn>),
}

struct TurnReading {
    data_root: native::Identity,
    turn: UsageTurn,
    read_at: std::time::Instant,
    reading: Reading,
}

static TURN_READING: Mutex<Option<TurnReading>> = Mutex::new(None);

fn data_identity(path: &Path) -> Option<native::Identity> {
    let native::Opened::Found(handle) = native::open(path, native::READ_ACCESS) else {
        return None;
    };
    let id = native::identity(&handle).ok()?;
    (id.directory && !id.link).then_some(id)
}

fn turn_reading(data_root: &Path, turn: Option<&UsageTurn>) -> Option<Reading> {
    let kept = held(&TURN_READING).take()?;
    (Some(&kept.turn) == turn
        && kept.read_at.elapsed() <= TURN_READING_LIFE
        && kept.data_root == data_identity(data_root)?)
    .then_some(kept.reading)
}

pub fn enforce_turn(
    launch: &RedListLaunch,
    red: &CompiledRedList,
    turn: TurnStart<'_>,
) -> Result<RedListHold, WeftonError> {
    enforce_at(launch, red, Some(turn), None)
}

pub(crate) fn enforce_at(
    launch: &RedListLaunch,
    red: &CompiledRedList,
    turn: Option<TurnStart<'_>>,
    end: Option<std::time::Instant>,
) -> Result<RedListHold, WeftonError> {
    check_walk(end)?;
    check_sid(launch)?;
    let dir = ledger_dir(&launch.data_root)?;
    let _lock = lock_until(&dir, end)?;
    reconcile_locked(&dir)?;
    let probe = native::AgentProbe::new(&launch.restricting_sids).map_err(at(&launch.data_root))?;
    let shared = match turn {
        Some(TurnStart::Launches(id)) => turn_reading(&launch.data_root, id),
        Some(TurnStart::Opens(_)) => {
            held(&TURN_READING).take();
            None
        }
        _ => None,
    };
    let read_at = std::time::Instant::now();
    let (plan, targets, reading) = plan_with(launch, red, &probe, shared, end)?;
    check_walk(end)?;
    let sid = native::Sid::parse(&launch.agent_sid).map_err(at(&launch.data_root))?;
    let mut hold = apply_locked(&dir, launch, &plan, &targets, &sid, &probe, end)?;
    hold.shared_roots = reading.shared_roots;
    if let Some(TurnStart::Opens(id)) = turn
        && let Some(data_root) = data_identity(&launch.data_root)
    {
        *held(&TURN_READING) = Some(TurnReading {
            data_root,
            turn: id.clone(),
            read_at,
            reading,
        });
    }
    Ok(hold)
}

fn apply_locked(
    dir: &Path,
    launch: &RedListLaunch,
    plan: &RedListPlan,
    targets: &[Target],
    sid: &native::Sid,
    probe: &native::AgentProbe,
    end: Option<std::time::Instant>,
) -> Result<RedListHold, WeftonError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (pid, creation) = native::current_owner()
        .ok_or_else(|| refused("red_list_owner_unknown", Some(&launch.data_root)))?;
    let name = format!(
        "{pid}-{creation}-{}{RECORD_SUFFIX}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let path = dir.join(&name);
    let since = native::now();
    let held: Vec<Held> = targets
        .iter()
        .map(|target| Held {
            path: target.path.clone(),
            identity: target.identity,
            flags: flags_of(&target.identity),
            present: target.present,
            since,
        })
        .collect();
    // Write-ahead: the record and every object line are durable before the first entry.
    {
        let fail = || refused("red_list_ledger_unavailable", Some(&path));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| fail())?;
        let mut text = header_line(pid, creation, &launch.agent_sid);
        text.push('\n');
        for object in &held {
            text.push_str(&object_line(object));
            text.push('\n');
        }
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| fail())?;
    }
    native::flush_dir(dir)?;
    let mut hold = RedListHold {
        dir: dir.to_owned(),
        name: name.clone(),
        hidden: plan
            .objects
            .iter()
            .map(|object| object.path.clone())
            .collect(),
        written: 0,
        released: false,
        shared_roots: 0,
    };
    for object in &held {
        if let Err(error) =
            check_walk(end).and_then(|()| apply_one(object, sid, probe, &mut hold.written))
        {
            hold.released = true;
            return Err(roll_back(dir, &name, error));
        }
    }
    Ok(hold)
}

fn apply_one(
    object: &Held,
    sid: &native::Sid,
    probe: &native::AgentProbe,
    written: &mut usize,
) -> Result<(), WeftonError> {
    let handle = match native::open(&object.path, native::WRITE_ACCESS) {
        // Gone since it was planned: nothing left to read, and release finds nothing to remove.
        native::Opened::Missing => return Ok(()),
        native::Opened::Found(handle) => handle,
        native::Opened::Denied => {
            return Err(refused("red_list_unenforceable", Some(&object.path)));
        }
    };
    let found = native::identity(&handle).map_err(at(&object.path))?;
    if found.volume != object.identity.volume || found.file_id != object.identity.file_id {
        return Err(refused("red_list_object_changed", Some(&object.path)));
    }
    if let Err(cause) = native::add_deny(&handle, sid, object.flags) {
        let mut error = refused("red_list_unenforceable", Some(&object.path));
        error
            .details
            .insert("cause".into(), JsonValue::String(reason_of(&cause)));
        return Err(error);
    }
    *written += 1;
    // Read or write reach left over after the deny means the entry did not
    // hold: a write-without-read object must lose its write reach too.
    if probe.readable(&handle).map_err(at(&object.path))? {
        return Err(refused("red_list_unenforced", Some(&object.path)));
    }
    if probe.writable(&handle).map_err(at(&object.path))? {
        return Err(refused("red_list_unenforced", Some(&object.path)));
    }
    Ok(())
}

/// After a failed apply: removes what this hold wrote. The record stays when that removal is
/// incomplete, so `reconcile` finishes it once this process has ended.
fn roll_back(dir: &Path, name: &str, error: WeftonError) -> WeftonError {
    let path = dir.join(name);
    let cleaned = std::fs::read(&path)
        .ok()
        .and_then(|bytes| parse_record(name, &bytes))
        .ok_or(())
        .and_then(|record| strip_record(dir, &record).map_err(|_| ()))
        .and_then(|_| std::fs::remove_file(&path).map_err(|_| ()));
    let mut error = error;
    if cleaned.is_err() {
        error.details.insert(
            "cleanup".into(),
            JsonValue::String(format!("pending in {}", path.display())),
        );
    }
    error
}

impl RedListHold {
    pub fn shared_roots(&self) -> usize {
        self.shared_roots
    }

    /// The red objects this launch hides (folders cover everything below them).
    pub fn hidden(&self) -> &[PathBuf] {
        &self.hidden
    }

    /// How many objects got a deny entry.
    pub fn objects_written(&self) -> usize {
        self.written
    }

    /// The ledger record of this hold.
    pub fn record_path(&self) -> PathBuf {
        self.dir.join(&self.name)
    }

    /// Ends the hold: removes its entries, or passes them to a running launch of the same
    /// agent. On failure the record stays, so `reconcile` retries once this process has ended.
    pub fn release(mut self) -> Result<usize, WeftonError> {
        self.release_inner()
    }

    /// Like `release`, but a failure keeps the hold, so the caller can release it again (after
    /// the cause is fixed) instead of leaving the entries until this process ends.
    pub fn try_release(&mut self) -> Result<usize, WeftonError> {
        self.release_inner()
    }

    fn release_inner(&mut self) -> Result<usize, WeftonError> {
        if self.released {
            return Ok(0);
        }
        let released = self.settle_now();
        self.released = released.is_ok();
        released
    }

    fn settle_now(&self) -> Result<usize, WeftonError> {
        native::verify_owner_only_dir(&self.dir)
            .map_err(|reason| refused(reason, Some(&self.dir)))?;
        let _lock = lock(&self.dir)?;
        let records = read_records(&self.dir)?;
        let path = self.dir.join(&self.name);
        let record = records
            .iter()
            .find(|record| record.name == self.name)
            .ok_or_else(|| refused("red_list_ledger_damaged", Some(&path)))?;
        match settle(&self.dir, record, &records)? {
            Settled::Removed(count) => Ok(count),
            Settled::Transferred => Ok(0),
        }
    }
}

impl Drop for RedListHold {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

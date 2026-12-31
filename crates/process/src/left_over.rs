//! The one owner of children whose close was not confirmed.
//!
//! A close has a time limit. When it runs out, the caller goes on, but the
//! child is still ours: until somebody waits for it, it stays in the process
//! table. Whoever gives up on a child leaves it here. One thread tries again
//! with growing pauses until the child is reaped, and ends when none is left.
//!
//! While [`CAPACITY`] children wait here, no new tree is launched: a host
//! that cannot end that many must not be given more. Every child holds one
//! place, the thread goes on trying, and the first one reaped frees a place.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Children that may wait here before launches are refused.
pub const CAPACITY: usize = 64;
/// The first pause leaves a caller time to try once more by itself.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// One more try; `true` once the child is reaped, by whomever.
type Attempt = Box<dyn FnMut() -> bool + Send>;

struct Left {
    /// The child's own record; the same child is never listed twice.
    key: String,
    /// What it is, for the refusal: the program's name, number and time.
    pid: u32,
    name: String,
    since: Instant,
    /// Whether the attempt ends the tree, or only waits for its end.
    ends: bool,
    pause: Duration,
    next: Instant,
    attempt: Attempt,
}

struct Trying {
    key: String,
    ends: bool,
    pid: u32,
    name: String,
    since: Instant,
    /// What a holder left for the same child meanwhile, to end what this
    /// try only waits for.
    stronger: Option<Attempt>,
}

#[derive(Default)]
struct State {
    left: VecDeque<Left>,
    /// The one being tried right now. It keeps its place.
    trying: Option<Trying>,
    running: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    left: VecDeque::new(),
    trying: None,
    running: false,
});
static CHANGED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why no new tree may be launched now: the place is full. Names the oldest.
pub(crate) fn refusal() -> Option<String> {
    refusal_of(&state())
}

fn refusal_of(state: &State) -> Option<String> {
    let waiting = state.left.len() + usize::from(state.trying.is_some());
    if waiting < CAPACITY {
        return None;
    }
    let listed = state
        .left
        .iter()
        .map(|left| (left.since, &left.name, left.pid));
    let trying = state
        .trying
        .iter()
        .map(|one| (one.since, &one.name, one.pid));
    let (since, name, pid) = listed.chain(trying).min_by_key(|one| one.0)?;
    let age = since.elapsed().as_secs();
    Some(format!(
        "{waiting} ended programs are not cleared yet, the oldest is {name} (pid {pid}) for {age} s; wefton keeps trying, and starts again as soon as one is cleared / 有 {waiting} 個已結束的程式尚未清除，最久的是 {name}（pid {pid}），已 {age} 秒；wefton 會繼續嘗試，清除一個後就能再啟動"
    ))
}

/// Leave a child here. `key` names it; a second call for the same child
/// replaces the first only when it ends what the first merely waited for.
pub(crate) fn keep(
    key: String,
    pid: u32,
    ends: bool,
    attempt: impl FnMut() -> bool + Send + 'static,
) {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map_or_else(|_| "?".into(), |name| name.trim().to_owned());
    let mut state = state();
    let left = Left {
        key,
        pid,
        name,
        since: Instant::now(),
        ends,
        pause: FIRST_PAUSE,
        next: Instant::now() + FIRST_PAUSE,
        attempt: Box::new(attempt),
    };
    // What is not needed is dropped after the lock: it may hold a child.
    let mut unneeded = None;
    if let Some(held) = state.left.iter_mut().find(|held| held.key == left.key) {
        if left.ends && !held.ends {
            let since = held.since;
            unneeded = Some(std::mem::replace(held, Left { since, ..left }));
        } else {
            unneeded = Some(left);
        }
    } else if let Some(trying) = state.trying.as_mut().filter(|one| one.key == left.key) {
        if left.ends && !trying.ends && trying.stronger.is_none() {
            trying.stronger = Some(left.attempt);
        } else {
            unneeded = Some(left);
        }
    } else {
        state.left.push_back(left);
    }
    if !state.running {
        // Without a thread the next child left here starts one.
        state.running = std::thread::Builder::new()
            .name("wefton-left-over".into())
            .spawn(run)
            .is_ok();
    }
    drop(state);
    drop(unneeded);
    CHANGED.notify_all();
}

/// Take over a child whose holder drops it unreaped. The child comes with its
/// kernel handle, so the tries reach this child or nobody.
pub(crate) fn adopt(mut child: crate::reap::Waited) {
    let id = child.id_for_words();
    // The key only has to be unlike every other: the handle names the child.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let key = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    keep(format!("child:{key}"), id, true, move || {
        crate::reap::finish(&mut child)
    });
}

/// Ended children that a running program has not reaped, as the kernel shows
/// them: how many, and for how many seconds the oldest exists. One that has
/// just ended is about to be reaped and does not count.
pub fn seen_from_outside(program: u32, minimum_age_s: u64) -> Option<(usize, u64)> {
    let first = ended_children(program, minimum_age_s)?;
    if first.is_empty() {
        return None;
    }
    // A long turn that has ended this moment is old and about to be reaped.
    std::thread::sleep(Duration::from_millis(500));
    let still = ended_children(program, minimum_age_s)?;
    let ages: Vec<u64> = first
        .keys()
        .filter_map(|child| still.get(child).copied())
        .collect();
    let oldest = *ages.iter().max()?;
    Some((ages.len(), oldest))
}

/// By number and start, with the seconds since the start.
fn ended_children(
    program: u32,
    minimum_age_s: u64,
) -> Option<std::collections::BTreeMap<(String, u64), u64>> {
    let ticks = rustix::param::clock_ticks_per_second().max(1);
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let mut ended = std::collections::BTreeMap::new();
    for task in std::fs::read_dir(format!("/proc/{program}/task")).ok()? {
        let list = std::fs::read_to_string(task.ok()?.path().join("children")).unwrap_or_default();
        for child in list.split_whitespace() {
            let Ok(raw) = std::fs::read_to_string(format!("/proc/{child}/stat")) else {
                continue;
            };
            let Some((_, rest)) = raw.rsplit_once(')') else {
                continue;
            };
            let words: Vec<&str> = rest.split_whitespace().collect();
            if words.first() == Some(&"Z")
                && let Some(start) = words.get(19).and_then(|word| word.parse::<u64>().ok())
            {
                let age = (uptime as u64).saturating_sub(start / ticks);
                if age >= minimum_age_s {
                    ended.insert((child.to_owned(), start), age);
                }
            }
        }
    }
    Some(ended)
}

fn run() {
    let mut state = state();
    loop {
        let now = Instant::now();
        let Some(next) = state.left.iter().map(|left| left.next).min() else {
            state.running = false;
            return;
        };
        if next > now {
            state = CHANGED
                .wait_timeout(state, next - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let Some(mut left) = state
            .left
            .iter()
            .position(|left| left.next <= now)
            .and_then(|at| state.left.remove(at))
        else {
            continue;
        };
        state.trying = Some(Trying {
            key: left.key.clone(),
            ends: left.ends,
            pid: left.pid,
            name: left.name.clone(),
            since: left.since,
            stronger: None,
        });
        drop(state);
        // A panic in one attempt must not leave the others without an owner.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (left.attempt)()))
            .unwrap_or(false);
        state = self::state();
        let stronger = state.trying.take().and_then(|one| one.stronger);
        if done {
            // Dropped without the lock, as above.
            drop(state);
            drop((left, stronger));
            state = self::state();
            continue;
        }
        left.pause = (left.pause * 2).min(LONGEST_PAUSE);
        let mut weaker = None;
        if let Some(attempt) = stronger {
            weaker = Some(std::mem::replace(&mut left.attempt, attempt));
            left.ends = true;
            left.pause = FIRST_PAUSE;
        }
        left.next = Instant::now() + left.pause;
        state.left.push_back(left);
        if weaker.is_some() {
            drop(state);
            drop(weaker);
            state = self::state();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    fn waits(id: u32) -> bool {
        std::path::Path::new(&format!("/proc/{id}")).exists()
    }

    /// A live child, a dead one and one whose group goes on: all are ended
    /// and reaped after their handles are gone.
    #[test]
    #[allow(clippy::zombie_processes)] // that is what is tested
    fn dropped_children_are_reaped() {
        let children: Vec<u32> = ["exec sleep 60", "exit 3", "sleep 60 & exit 0"]
            .into_iter()
            .map(|script| {
                let child = std::process::Command::new("/bin/sh")
                    .args(["-c", script])
                    .process_group(0)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .map(crate::reap::Waited::of_new)
                    .unwrap();
                child.id_for_words()
            })
            .collect();
        assert!(children.iter().all(|&id| waits(id)));
        let end = Instant::now() + Duration::from_secs(60);
        while children.iter().any(|&id| waits(id)) {
            assert!(Instant::now() < end, "left: {children:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Two holders leave the same child while it is being tried: it keeps its
    /// one place, a try that ends it is never weakened to one that waits, and
    /// one that waits is replaced by one that ends.
    #[test]
    fn a_child_left_again_during_its_try() {
        use std::sync::mpsc::channel;
        for (first_ends, second_ends) in [(true, false), (false, true)] {
            let key = format!("again:{first_ends}");
            let (begun, wait_begun) = channel();
            let (go_on, wait_go_on) = channel::<()>();
            let (ran, wait_ran) = channel();
            let mut tries = 0;
            let first = ran.clone();
            keep(key.clone(), 0, first_ends, move || {
                tries += 1;
                if tries == 1 {
                    begun.send(()).unwrap();
                    let _ = wait_go_on.recv();
                    return false;
                }
                let _ = first.send(first_ends);
                true
            });
            let limit = Duration::from_secs(60);
            wait_begun.recv_timeout(limit).unwrap();
            keep(key.clone(), 0, second_ends, move || {
                let _ = ran.send(second_ends);
                true
            });
            let places = {
                let state = state();
                state.left.iter().filter(|left| left.key == key).count()
                    + state.trying.iter().filter(|one| one.key == key).count()
            };
            go_on.send(()).unwrap();
            assert!(wait_ran.recv_timeout(limit).unwrap(), "weakened to a wait");
            assert_eq!(places, 1);
        }
    }

    /// Full: launches are refused and the oldest is named. One place free:
    /// they go on. One child that never ends holds one place only.
    #[test]
    fn a_full_place_names_the_oldest_and_opens_by_itself() {
        let left = |pid: u32, age: u64| Left {
            key: pid.to_string(),
            pid,
            name: format!("program{pid}"),
            since: Instant::now() - Duration::from_secs(age),
            ends: true,
            pause: FIRST_PAUSE,
            next: Instant::now(),
            attempt: Box::new(|| false),
        };
        let mut state = State::default();
        for pid in 0..CAPACITY as u32 {
            state.left.push_back(left(pid, u64::from(pid)));
        }
        let why = refusal_of(&state).unwrap();
        let oldest = CAPACITY - 1;
        assert!(
            why.contains(&format!("program{oldest} (pid {oldest}) for {oldest} s")),
            "{why}"
        );
        state.left.pop_front();
        assert_eq!(refusal_of(&state), None);
    }

    /// An end replaces a wait for the same child, never the other way, and
    /// an attempt that panics is tried again.
    #[test]
    fn one_entry_for_one_child() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static TRIES: AtomicUsize = AtomicUsize::new(0);
        keep("same".into(), 0, false, || unreachable!("replaced"));
        keep("same".into(), 0, true, || {
            assert!(
                TRIES.fetch_add(1, Ordering::SeqCst) > 0,
                "the first try fails"
            );
            true
        });
        keep("same".into(), 0, false, || unreachable!("weaker"));
        assert_eq!(
            state()
                .left
                .iter()
                .filter(|left| left.key == "same")
                .count(),
            1
        );
        let end = Instant::now() + Duration::from_secs(60);
        while TRIES.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

//! What one content look saw, remembered by what the kernel says about the
//! file: device, inode, size and time of change. One cache for both scans —
//! the host red list and the project walk judge the same files at a start,
//! so the second look never opens again. A file that changed is looked at
//! again; a verdict never outlives the bytes it was read from.
//! Process-wide so the looks of one start share it; a new start looks again.

use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;

/// What one content look saw, keyed by what the kernel says.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ContentSeen {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_nanos: u128,
}

impl ContentSeen {
    pub(crate) fn of(meta: &Metadata) -> Self {
        Self::of_raw(
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
        )
    }

    /// The same, from the raw numbers: one computation however the stat
    /// was taken, so both scans key the same file the same way.
    pub(crate) fn of_raw(dev: u64, ino: u64, len: u64, secs: i64, nsec: i64) -> Self {
        Self {
            dev,
            ino,
            len,
            // Every instant counts apart, before 1970 too: the signed
            // nanosecond count, kept bit for bit. A verdict never stands
            // for another instant's bytes.
            mtime_nanos: ((secs as i128) * 1_000_000_000 + (nsec as i128)) as u128,
        }
    }
}

static CONTENT_SEEN: std::sync::OnceLock<
    std::sync::Mutex<rustc_hash::FxHashMap<ContentSeen, bool>>,
> = std::sync::OnceLock::new();
/// The most remembered looks: past this the map is cleared and rebuilt.
/// Correctness never depends on it, only speed.
const CONTENT_SEEN_CAP: usize = 100_000;

fn content_seen() -> &'static std::sync::Mutex<rustc_hash::FxHashMap<ContentSeen, bool>> {
    CONTENT_SEEN.get_or_init(|| std::sync::Mutex::new(rustc_hash::FxHashMap::default()))
}

pub(crate) fn remembered(seen: &ContentSeen) -> Option<bool> {
    content_seen().lock().ok()?.get(seen).copied()
}

pub(crate) fn remember(seen: ContentSeen, found: bool) {
    let Ok(mut remembered) = content_seen().lock() else {
        return;
    };
    if remembered.len() >= CONTENT_SEEN_CAP {
        remembered.clear();
    } else if remembered.len() == remembered.capacity() {
        // One growth to the cap instead of fifteen doublings: a cold scan
        // over tens of thousands of files must not rehash its way there.
        let room = CONTENT_SEEN_CAP - remembered.len();
        remembered.reserve(room);
    }
    remembered.insert(seen, found);
}

/// Forget every remembered look: a cost test starts cold even when other
/// tests in this process looked first.
#[cfg(test)]
pub(crate) fn forget_for_test() {
    if let Ok(mut remembered) = content_seen().lock() {
        remembered.clear();
    }
}

/// Serializes the tens-of-thousands-file scan tests with each other. Plain
/// `cargo test` runs the whole crate in one process, where two such scans
/// at once pass `CONTENT_SEEN_CAP` together (wiping every entry) and one's
/// `forget_for_test` wipes another's warm entries, so the second look opens
/// everything again. A real start scans once and sequentially, so only
/// tests take this lock; small scanners beside one big scan stay far below
/// the cap and are not serialized.
#[cfg(test)]
static BIG_SCAN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold for the whole body of a scan test over tens of thousands of files.
/// A poisoned lock still opens: a failed scan must not fail the next one.
#[cfg(test)]
pub(crate) fn big_scan_lock_for_test() -> std::sync::MutexGuard<'static, ()> {
    BIG_SCAN_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two instants before 1970 key apart, and apart from the
    // epoch itself, so no verdict stands for another instant's bytes.
    #[test]
    fn pre_epoch_instants_key_apart() {
        let epoch = ContentSeen::of_raw(1, 2, 3, 0, 0);
        let before = ContentSeen::of_raw(1, 2, 3, -1, 0);
        let before_half = ContentSeen::of_raw(1, 2, 3, -1, 500_000_000);
        assert_ne!(epoch, before);
        assert_ne!(before, before_half);
        assert_ne!(epoch, before_half);
        assert_eq!(before, ContentSeen::of_raw(1, 2, 3, -1, 0));
    }
}

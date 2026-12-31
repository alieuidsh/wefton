use std::collections::HashMap;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use wefton_execution_ports::process::{Reconciled, SpawnReconcileToken};

/// Retained reconciliation proof: launch sequence, shared completion flag and
/// insertion order for oldest-first eviction.
type Proofs = HashMap<String, (u64, Arc<AtomicBool>, u64)>;

const COMPLETED_RETENTION: usize = 1024;

// Tests shrink the completed-proof bound to prove eviction; release builds
// always use COMPLETED_RETENTION.
#[cfg(test)]
static TEST_COMPLETED_BOUND: AtomicUsize = AtomicUsize::new(COMPLETED_RETENTION);

#[cfg(test)]
fn completed_bound() -> usize {
    TEST_COMPLETED_BOUND.load(Ordering::Relaxed)
}

#[cfg(not(test))]
fn completed_bound() -> usize {
    COMPLETED_RETENTION
}

static NEXT_ORDER: AtomicU64 = AtomicU64::new(0);

fn proofs() -> &'static Mutex<Proofs> {
    static PROOFS: OnceLock<Mutex<Proofs>> = OnceLock::new();
    PROOFS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn issue(sequence: u64, pid: u32, proof: Arc<AtomicBool>) -> SpawnReconcileToken {
    use std::io::Read;
    let mut nonce = [0; 16];
    let token = if std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut nonce))
        .is_ok()
    {
        let token = format!(
            "native-pending:{sequence};group-cleanup:{pid};{:032x}",
            u128::from_ne_bytes(nonce)
        );
        if let Ok(mut records) = proofs().lock() {
            let order = NEXT_ORDER.fetch_add(1, Ordering::Relaxed);
            records.insert(token.clone(), (sequence, proof, order));
            // Completed proofs have a bounded lifecycle; pending ownership is
            // never evicted.
            evict_completed_locked(&mut records);
        }
        token
    } else {
        format!("native-pending:{sequence};group-cleanup:{pid};unavailable")
    };
    SpawnReconcileToken(token)
}

fn evict_completed_locked(records: &mut Proofs) {
    let mut completed: Vec<(u64, String)> = records
        .iter()
        .filter(|(_, (_, proof, _))| proof.load(Ordering::Acquire))
        .map(|(token, (_, _, order))| (*order, token.clone()))
        .collect();
    if completed.len() > completed_bound() {
        completed.sort_unstable();
        let drop_count = completed.len() - completed_bound();
        for (_, token) in completed.into_iter().take(drop_count) {
            records.remove(&token);
        }
    }
}

pub(super) fn resolve(token: &SpawnReconcileToken, retry: impl FnOnce(u64)) -> Reconciled {
    let Some((sequence, proof, _)) = proofs()
        .lock()
        .ok()
        .and_then(|map| map.get(&token.0).cloned())
    else {
        return Reconciled::StillPending;
    };
    if !proof.load(Ordering::Acquire) {
        retry(sequence);
    }
    if proof.load(Ordering::Acquire) {
        Reconciled::ClosedAbsent(token.0.clone())
    } else {
        Reconciled::StillPending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completed_token(sequence: u64) -> SpawnReconcileToken {
        issue(sequence, 4242, Arc::new(AtomicBool::new(true)))
    }

    fn pending_token(sequence: u64) -> SpawnReconcileToken {
        issue(sequence, 4242, Arc::new(AtomicBool::new(false)))
    }

    fn stored_completed() -> usize {
        proofs()
            .lock()
            .map(|map| {
                map.values()
                    .filter(|(_, proof, _)| proof.load(Ordering::Acquire))
                    .count()
            })
            .unwrap_or(usize::MAX)
    }

    #[test]
    fn crprocess_06_proof_retention() {
        struct BoundReset;
        impl Drop for BoundReset {
            fn drop(&mut self) {
                TEST_COMPLETED_BOUND.store(COMPLETED_RETENTION, Ordering::Relaxed);
                if let Ok(mut map) = proofs().lock() {
                    map.clear();
                }
            }
        }
        let _reset = BoundReset;
        TEST_COMPLETED_BOUND.store(8, Ordering::Relaxed);
        if let Ok(mut map) = proofs().lock() {
            map.clear();
        }
        // Thousands of distinct completed tokens stay bounded: only the
        // newest bound entries replay, evicted receipts stay pending.
        let mut tokens = Vec::new();
        for sequence in 0..3000u64 {
            tokens.push(completed_token(sequence));
        }
        assert!(
            stored_completed() <= 8,
            "completed storage must stay bounded"
        );
        let newest = tokens.last().unwrap();
        for _ in 0..2 {
            match resolve(newest, |_| panic!("completed proof must not retry")) {
                Reconciled::ClosedAbsent(_) => {}
                Reconciled::StillPending => {
                    panic!("newest completed proof must replay immediately")
                }
                Reconciled::Adopted(_) => panic!("resolve never adopts"),
            }
        }
        match resolve(&tokens[0], |_| panic!("evicted receipt must not retry")) {
            Reconciled::StillPending => {}
            Reconciled::ClosedAbsent(_) => {
                panic!("evicted receipt must not claim closure (simulated restart)")
            }
            Reconciled::Adopted(_) => panic!("resolve never adopts"),
        }
        // Pending ownership is never evicted by completed churn.
        let pending = pending_token(1_000_000);
        let mut retried = Vec::new();
        for _ in 0..3 {
            match resolve(&pending, |sequence| retried.push(sequence)) {
                Reconciled::StillPending => {}
                Reconciled::ClosedAbsent(_) => panic!("pending proof must not close"),
                Reconciled::Adopted(_) => panic!("resolve never adopts"),
            }
        }
        assert_eq!(
            retried,
            vec![1_000_000; 3],
            "pending proof must retry every time"
        );
        for sequence in 3000..6000u64 {
            completed_token(sequence);
        }
        assert!(
            stored_completed() <= 8,
            "completed storage must stay bounded under churn"
        );
        let mut retried_after = Vec::new();
        match resolve(&pending, |sequence| retried_after.push(sequence)) {
            Reconciled::StillPending => {}
            Reconciled::ClosedAbsent(_) => panic!("pending ownership must survive eviction"),
            Reconciled::Adopted(_) => panic!("resolve never adopts"),
        }
        assert_eq!(retried_after, vec![1_000_000]);
        // Unknown and foreign tokens never claim closure.
        for foreign in [
            SpawnReconcileToken("native-pending:1;group-cleanup:2;unavailable".into()),
            SpawnReconcileToken(
                "native-pending:999999;group-cleanup:4242;ffffffffffffffffffffffffffffffff".into(),
            ),
        ] {
            match resolve(&foreign, |_| panic!("unknown token must not retry")) {
                Reconciled::StillPending => {}
                Reconciled::ClosedAbsent(_) => panic!("unknown token must stay pending"),
                Reconciled::Adopted(_) => panic!("resolve never adopts"),
            }
        }
    }
}

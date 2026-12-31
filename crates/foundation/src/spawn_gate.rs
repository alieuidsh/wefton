//! One process-wide gate for creating child processes.
//!
//! Windows copies every inheritable handle of this process into a child that is created with
//! handle inheritance on and no explicit handle list, which is how the standard library command
//! creates every child. A pipe end meant for one child that is inheritable at that moment ends
//! up in the other child too, and the first child's output then stays open until the other
//! child exits.
//!
//! Spawns that pass an explicit handle list make their pipe ends inheritable only inside
//! [`listed_section`] and close them before leaving it; any number of them may be inside at once,
//! because each child copies only its own list. Every spawn that copies all inheritable handles
//! goes through [`exclusive`], which holds the exclusive side, so the two never overlap. Lock
//! order is always this gate first, then the standard library's own spawn lock (taken inside
//! `Command::spawn`); nothing takes them the other way round, and nothing spawns while holding a
//! listed section.
//!
//! On other platforms descriptors are created close-on-exec and the gate is not taken.

#[cfg(windows)]
static GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Proof that no spawn copying all inheritable handles runs while it is held.
pub struct ListedSection {
    #[cfg(windows)]
    _guard: std::sync::RwLockReadGuard<'static, ()>,
}

/// Proof that no handle meant for one child is inheritable while it is held.
pub struct InheritAllSection {
    #[cfg(windows)]
    _guard: std::sync::RwLockWriteGuard<'static, ()>,
}

/// Hold while pipe ends meant for one child are inheritable and that child is created with an
/// explicit handle list. Close or un-inherit those ends before dropping the section.
pub fn listed_section() -> ListedSection {
    ListedSection {
        #[cfg(windows)]
        _guard: GATE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

/// Hold while a child that copies every inheritable handle is created.
pub fn inherit_all_section() -> InheritAllSection {
    InheritAllSection {
        #[cfg(windows)]
        _guard: GATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

/// Run a child creation operation with exclusive access to the gate.
/// The section is released when the closure returns, including during unwinding.
pub fn exclusive<R>(f: impl FnOnce() -> R) -> R {
    let _section = inherit_all_section();
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two tests take the gate's sides in a fixed order; run them one at a time.
    static ORDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn listed_sections_share_and_exclusive_waits_for_them() {
        let _order = ORDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (rel1_tx, rel1_rx) = std::sync::mpsc::channel::<()>();
        let (rel2_tx, rel2_rx) = std::sync::mpsc::channel::<()>();
        let spawn_listed = |rel_rx: std::sync::mpsc::Receiver<()>| {
            let entered_tx = entered_tx.clone();
            std::thread::spawn(move || {
                let _section = listed_section();
                let _ = entered_tx.send(());
                let _ = rel_rx.recv();
            })
        };
        let (exclusive_tx, exclusive_rx) = std::sync::mpsc::channel();
        let (first, second, waiter) = {
            let _release = (rel1_tx, rel2_tx);
            let first = spawn_listed(rel1_rx);
            let second = spawn_listed(rel2_rx);
            for _ in 0..2 {
                entered_rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("two threads must hold listed sections at the same time");
            }
            let waiter = std::thread::spawn(move || {
                let _section = inherit_all_section();
                let _ = exclusive_tx.send(());
            });
            if cfg!(windows) {
                assert!(
                    exclusive_rx
                        .recv_timeout(std::time::Duration::from_millis(200))
                        .is_err(),
                    "an inherit-all spawn must wait while listed creates are in their window"
                );
            }
            (first, second, waiter)
        };
        first.join().expect("first listed thread must finish");
        second.join().expect("second listed thread must finish");
        exclusive_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the exclusive section must be granted once the listed sections end");
        waiter.join().expect("waiter must finish");
    }

    #[test]
    fn poisoned_gate_still_grants_both_sides() {
        let _order = ORDER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = std::thread::spawn(|| {
            let _section = inherit_all_section();
            panic!("poison the gate on purpose");
        })
        .join();
        {
            let _listed = listed_section();
        }
        {
            let _exclusive = inherit_all_section();
        }
    }
}

use std::mem::ManuallyDrop;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{DisposableCopy, release_disposable_copy};

#[allow(dead_code)]
pub(crate) struct CopyHold {
    held: Vec<Option<(ManuallyDrop<DisposableCopy>, &'static str)>>,
}

#[allow(dead_code)]
impl CopyHold {
    pub(crate) fn new() -> Self {
        Self { held: Vec::new() }
    }

    pub(crate) fn finish(
        &mut self,
        mut copy: DisposableCopy,
        closure_verified: bool,
    ) -> Result<Option<usize>, WeftonError> {
        if !closure_verified {
            self.held
                .push(Some((ManuallyDrop::new(copy), "cleanup-unconfirmed")));
            return Ok(Some(self.held.len() - 1));
        }
        if let Err(error) = release_disposable_copy(&mut copy) {
            self.held
                .push(Some((ManuallyDrop::new(copy), "release-failed")));
            return Err(error);
        }
        Ok(None)
    }

    pub(crate) fn complete(
        &mut self,
        index: usize,
        closure_verified: bool,
    ) -> Result<(), WeftonError> {
        if !closure_verified {
            return Ok(());
        }
        if let Some(Some((copy, _))) = self.held.get_mut(index) {
            release_disposable_copy(copy)?;
            if let Some((copy, _)) = self.held[index].take() {
                drop(ManuallyDrop::into_inner(copy));
            }
        }
        Ok(())
    }

    pub(crate) fn reason(&self, index: usize) -> Option<&'static str> {
        self.held
            .get(index)
            .and_then(|entry| entry.as_ref().map(|(_, reason)| *reason))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wefton_state_ports::filesystem::{DisposableCopyCleanup, disposable_copy};

    struct Cleanup(Arc<AtomicUsize>);
    impl DisposableCopyCleanup for Cleanup {
        fn release(&mut self) -> Result<(), WeftonError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn confirmed_releases_once_and_unconfirmed_survives_holder_drop() {
        let calls = Arc::new(AtomicUsize::new(0));
        let make = || disposable_copy("/copy".into(), Box::new(Cleanup(calls.clone())));
        let mut hold = CopyHold::new();
        hold.finish(make(), true).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        hold.finish(make(), false).unwrap();
        assert_eq!(hold.reason(0), Some("cleanup-unconfirmed"));
        hold.complete(0, false).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        hold.complete(0, true).unwrap();
        hold.complete(0, true).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        hold.finish(make(), false).unwrap();
        drop(hold);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let mut copy = make();
        release_disposable_copy(&mut copy).unwrap();
        release_disposable_copy(&mut copy).unwrap();
        drop(copy);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}

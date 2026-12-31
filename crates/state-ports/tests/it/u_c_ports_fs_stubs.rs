use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::{
    DisposableCopyCleanup, disposable_copy, disposable_copy_path, release_disposable_copy,
};

struct Cleanup {
    calls: Arc<Mutex<usize>>,
    fail_first: bool,
}

impl DisposableCopyCleanup for Cleanup {
    fn release(&mut self) -> Result<(), WeftonError> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        if self.fail_first && *calls == 1 {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "cleanup failed".to_string(),
                details: Default::default(),
            });
        }
        Ok(())
    }
}

#[test]
fn successful_release_is_idempotent_and_path_is_borrowed() {
    let calls = Arc::new(Mutex::new(0));
    let mut copy = disposable_copy(
        PathBuf::from("/tmp/copy"),
        Box::new(Cleanup {
            calls: calls.clone(),
            fail_first: false,
        }),
    );
    assert_eq!(disposable_copy_path(&copy), Path::new("/tmp/copy"));
    release_disposable_copy(&mut copy).unwrap();
    release_disposable_copy(&mut copy).unwrap();
    drop(copy);
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn failed_release_retains_ownership_for_drop_retry() {
    let calls = Arc::new(Mutex::new(0));
    let mut copy = disposable_copy(
        PathBuf::from("/tmp/copy"),
        Box::new(Cleanup {
            calls: calls.clone(),
            fail_first: true,
        }),
    );
    assert!(release_disposable_copy(&mut copy).is_err());
    assert_eq!(disposable_copy_path(&copy), Path::new("/tmp/copy"));
    drop(copy);
    assert_eq!(*calls.lock().unwrap(), 2);
}

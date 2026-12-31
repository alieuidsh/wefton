use std::cell::Cell;
use std::time::{Duration, Instant};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::tree_removal::retry_removal_while_held;

fn error(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "tree removal failed at worker: checked path could not be opened".into(),
        details: Default::default(),
    }
}

#[test]
fn a_held_folder_is_removed_once_it_is_let_go() {
    let calls = Cell::new(0u32);
    let result = retry_removal_while_held(Duration::from_secs(10), &mut || {
        calls.set(calls.get() + 1);
        if calls.get() < 4 {
            Err(error(ErrorCode::IoError))
        } else {
            Ok(true)
        }
    });
    assert_eq!(result.map_err(|e| e.message), Ok(true));
    assert_eq!(calls.get(), 4);
}

#[test]
fn refusals_that_are_not_io_errors_are_never_retried() {
    for code in [
        ErrorCode::Forbidden,
        ErrorCode::IntegrityFailure,
        ErrorCode::NotFound,
        ErrorCode::Conflict,
    ] {
        let calls = Cell::new(0u32);
        let result = retry_removal_while_held(Duration::from_secs(10), &mut || {
            calls.set(calls.get() + 1);
            Err(error(code))
        });
        assert_eq!(result.map_err(|e| e.code), Err(code));
        assert_eq!(calls.get(), 1, "{code:?}");
    }
}

#[test]
fn absent_and_removed_entries_return_at_once() {
    for outcome in [true, false] {
        let calls = Cell::new(0u32);
        let result = retry_removal_while_held(Duration::from_secs(10), &mut || {
            calls.set(calls.get() + 1);
            Ok(outcome)
        });
        assert_eq!(result.map_err(|e| e.message), Ok(outcome));
        assert_eq!(calls.get(), 1);
    }
}

#[test]
fn a_folder_held_past_the_wait_reports_the_last_error() {
    let start = Instant::now();
    let calls = Cell::new(0u32);
    let result = retry_removal_while_held(Duration::from_millis(400), &mut || {
        calls.set(calls.get() + 1);
        Err(error(ErrorCode::IoError))
    });
    let elapsed = start.elapsed();
    assert_eq!(result.map_err(|e| e.code), Err(ErrorCode::IoError));
    assert!(calls.get() >= 2, "retried {} times", calls.get());
    assert!(elapsed >= Duration::from_millis(400), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(60), "{elapsed:?}");
}

//! Direct capture-failure tests: a short prefix followed by a read error, or
//! a panicked capture worker, must surface as an incomplete capture rather
//! than an empty or complete-looking one.

use super::{BoundedChild, BoundedCleanup, join_stream, read_capped_cancelled};
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

struct PrefixThenError {
    prefix: Vec<u8>,
    sent: bool,
}

impl Read for PrefixThenError {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.sent {
            self.sent = true;
            let take = self.prefix.len().min(buf.len());
            buf[..take].copy_from_slice(&self.prefix[..take]);
            Ok(take)
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "injected capture failure",
            ))
        }
    }
}

struct PrefixThenEof {
    prefix: Vec<u8>,
    sent: bool,
}

impl Read for PrefixThenEof {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.sent {
            self.sent = true;
            let take = self.prefix.len().min(buf.len());
            buf[..take].copy_from_slice(&self.prefix[..take]);
            Ok(take)
        } else {
            Ok(0)
        }
    }
}

/// A readable fd for the capture poll: `/dev/null` is always ready on Unix;
/// Windows skips the poll and takes `-1`.
#[cfg(unix)]
fn ready_fd(file: &mut Option<std::fs::File>) -> i32 {
    use std::os::fd::AsRawFd;
    *file = Some(std::fs::File::open("/dev/null").unwrap());
    file.as_ref().unwrap().as_raw_fd()
}

#[cfg(not(unix))]
fn ready_fd(_file: &mut Option<std::fs::File>) -> i32 {
    -1
}

#[test]
fn crprocess_05_reader_error_is_failure() {
    let reader = PrefixThenError {
        prefix: b"prefix".to_vec(),
        sent: false,
    };
    let mut held = None;
    let fd = ready_fd(&mut held);
    let (bytes, over, failed) = read_capped_cancelled(reader, fd, 1 << 20, &AtomicBool::new(false));
    assert_eq!(bytes, b"prefix", "the short prefix must be kept");
    assert!(!over, "a short prefix is not an overflow");
    assert!(failed, "a read error after a prefix is a failed capture");
}

#[test]
fn crprocess_05_clean_eof_stays_clean() {
    let reader = PrefixThenEof {
        prefix: b"prefix".to_vec(),
        sent: false,
    };
    let mut held = None;
    let fd = ready_fd(&mut held);
    let (bytes, over, failed) = read_capped_cancelled(reader, fd, 1 << 20, &AtomicBool::new(false));
    assert_eq!(bytes, b"prefix", "genuine EOF returns exact bytes");
    assert!(!over && !failed, "genuine EOF is clean");
}

#[test]
fn crprocess_05_panicked_worker_is_failure() {
    let handle =
        std::thread::spawn(|| -> (Vec<u8>, bool, bool) { panic!("injected worker panic") });
    let (bytes, over, failed) = join_stream(handle);
    assert!(
        bytes.is_empty() && !over && failed,
        "a panicked worker is a failed capture, not an empty one"
    );
}

#[test]
fn crprocess_05_finish_downgrades_failed_capture() {
    let now = std::time::Instant::now();
    let mut child = BoundedChild {
        #[cfg(not(windows))]
        child: None,
        #[cfg(windows)]
        win: None,
        readers: vec![
            std::thread::spawn(|| (b"hi".to_vec(), false, false)),
            std::thread::spawn(|| -> (Vec<u8>, bool, bool) { panic!("injected worker panic") }),
        ],
        cancelled: Arc::new(AtomicBool::new(false)),
        overflow: Arc::new(AtomicBool::new(false)),
        done: false,
        work_end: now,
        cleanup_end: now,
        #[cfg(not(windows))]
        root_pin: None,
    };
    // `finish` drops any reader that has not yet finished as empty bytes, so
    // wait for both workers before draining the outcome.
    let start = std::time::Instant::now();
    while !child.readers.iter().all(|reader| reader.is_finished()) {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "capture workers never finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let outcome = child.finish(None, false, BoundedCleanup::VerifiedDead);
    assert_eq!(outcome.stdout, b"hi", "the good prefix must survive");
    assert!(
        !outcome.output_overflow,
        "a failed capture is not an overflow"
    );
    assert_eq!(
        outcome.cleanup,
        BoundedCleanup::Unconfirmed("output_unconfirmed".into()),
        "a failed capture must not look complete even when the group was cleaned up"
    );
}

//! ACCEPTANCE:
use super::support::{self, Fixture, HASH};
use std::io::{self, Cursor, Write};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_execution_ports::http::HttpPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn success(max: u64, ms: u64) -> bool {
    let fixture = Fixture::new(200, 0, false, false);
    match HttpAdapter.transfer(&fixture.request(max, ms)) {
        Ok(result) => fixture.success(&result) && fixture.requests.load(Ordering::SeqCst) == 1,
        Err(_) => false,
    }
}
fn failure(
    scenario: (u16, u64, bool, bool, u64, u64, bool),
    expected: wefton_foundation::core_error::WeftonError,
) -> bool {
    let (status, delay, truncated, closed, max, ms, absolute) = scenario;
    let mut fixture = Fixture::new(status, delay, truncated, closed);
    let mut request = fixture.request(max, ms);
    if absolute {
        request.deadline.absolute_not_after_utc = Some(support::epoch());
    }
    let result = HttpAdapter.transfer(&request);
    let (contacts, redirects) = fixture.finish();
    let count = fixture.requests.load(Ordering::SeqCst);
    let expected_count = if ms == 0 || absolute || closed { 0 } else { 1 };
    result == Err(expected)
        && count == expected_count
        && contacts == expected_count
        && redirects == 0
        && fixture.intact()
        && fixture.no_owned()
}
fn transport() -> wefton_foundation::core_error::WeftonError {
    support::error(
        ErrorCode::IoError,
        "http transport failed",
        "http_transport_failed",
    )
}
fn expired() -> wefton_foundation::core_error::WeftonError {
    support::error(
        ErrorCode::IoError,
        "http deadline expired",
        "http_deadline_expired",
    )
}
fn release() -> wefton_foundation::core_error::WeftonError {
    support::error(
        ErrorCode::IoError,
        "http release unavailable",
        "release_unavailable",
    )
}
fn gone(status: u64) -> wefton_foundation::core_error::WeftonError {
    let mut error = support::error(ErrorCode::IoError, "http release gone", "http_release_gone");
    error.details.insert(
        "http_status".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(status)),
    );
    error
}
pub(crate) fn n01_transfer_abc() -> bool {
    success(3, 2000)
}
#[cfg(unix)]
pub(crate) fn n01_transfer_staged_file_is_owner_only() -> bool {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(200, 0, false, false);
    match HttpAdapter.transfer(&fixture.request(3, 2000)) {
        Ok(result) => {
            fixture.success(&result)
                && std::fs::metadata(&result.staged_path)
                    .ok()
                    .is_some_and(|meta| meta.permissions().mode() & 0o7777 == 0o600)
        }
        Err(_) => false,
    }
}
pub(crate) fn n01_transfer_below_bound() -> bool {
    success(4, 2000)
}

#[cfg(unix)]
pub(crate) const PINNED_PERMS_CHILD: &str = "WEFTON_PINNED_PERMS_CHILD";

#[cfg(unix)]
pub(crate) fn n01_transfer_pinned_staging_is_owner_only() -> bool {
    if std::env::var_os(PINNED_PERMS_CHILD).is_some() {
        pinned_child_scenario();
        return true;
    }
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg("umask 000; exec \"$@\"")
        .arg("pinned")
        .arg(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("u_n01_http_transfer::n01_transfer_pinned_staging_is_owner_only")
        .arg("--nocapture")
        .env(PINNED_PERMS_CHILD, "1")
        .status()
        .unwrap();
    status.success()
}

#[cfg(unix)]
fn pinned_child_scenario() {
    pinned_initial_create();
    pinned_lockdir_is_owner_only();
    pinned_resume();
    pinned_restart();
}

#[cfg(unix)]
fn staged_mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[cfg(unix)]
fn part_file(fixture: &Fixture) -> std::path::PathBuf {
    let parts: Vec<std::path::PathBuf> = std::fs::read_dir(&fixture.stage)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "part"))
        .collect();
    assert_eq!(parts.len(), 1, "one resume .part expected: {parts:?}");
    parts.into_iter().next().unwrap()
}

#[cfg(unix)]
fn pinned_initial_create() {
    let fixture = Fixture::pinned(false, false);
    let result = HttpAdapter
        .transfer(&fixture.request_pinned(3, 2000))
        .expect("pinned initial download succeeds");
    assert!(fixture.success(&result));
    assert_eq!(
        staged_mode(&result.staged_path),
        0o600,
        "pinned staged file must be owner-only (initial create)"
    );
}

#[cfg(unix)]
fn pinned_lockdir_is_owner_only() {
    use std::net::TcpListener;
    let fixture = Fixture::pinned(false, false);
    let hang = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = hang.local_addr().unwrap().port();
    let mut request = fixture.request_pinned(3, 1200);
    request.source_ref = format!("http://127.0.0.1:{port}/artifact");
    let result = std::thread::scope(|scope| {
        let worker = scope.spawn(|| HttpAdapter.transfer(&request));
        let lockdir = (0..2000)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(10));
                std::fs::read_dir(&fixture.stage).ok()?.find_map(|entry| {
                    let path = entry.ok()?.path();
                    if path.extension().is_some_and(|ext| ext == "lockdir") {
                        Some(path)
                    } else {
                        None
                    }
                })
            })
            .expect("pinned transfer must hold a .lockdir while downloading");
        assert_eq!(
            staged_mode(&lockdir),
            0o700,
            "pinned .lockdir must be owner-only"
        );
        worker.join().unwrap()
    });
    assert_eq!(
        result,
        Err(support::error(
            ErrorCode::IoError,
            "http deadline expired",
            "http_deadline_expired",
        ))
    );
}

#[cfg(unix)]
fn pinned_resume() {
    let fixture = Fixture::pinned(true, false);
    assert!(
        HttpAdapter
            .transfer(&fixture.request_pinned(3, 2000))
            .is_err()
    );
    let part = part_file(&fixture);
    assert_eq!(std::fs::read(&part).unwrap(), b"ab");
    assert_eq!(
        staged_mode(&part),
        0o600,
        "pinned resume .part must be owner-only"
    );
    let result = HttpAdapter
        .transfer(&fixture.request_pinned(3, 2000))
        .expect("resume succeeds");
    assert!(fixture.success(&result));
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        staged_mode(&result.staged_path),
        0o600,
        "pinned staged file must be owner-only (resume)"
    );
}

#[cfg(unix)]
fn pinned_restart() {
    let fixture = Fixture::pinned(true, true);
    assert!(
        HttpAdapter
            .transfer(&fixture.request_pinned(3, 2000))
            .is_err()
    );
    assert_eq!(std::fs::read(part_file(&fixture)).unwrap(), b"ab");
    let result = HttpAdapter
        .transfer(&fixture.request_pinned(3, 2000))
        .expect("restart succeeds");
    assert!(fixture.success(&result));
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 3);
    assert_eq!(
        staged_mode(&result.staged_path),
        0o600,
        "pinned staged file must be owner-only (restart)"
    );
}
pub(crate) fn n01_transfer_over_bound() -> bool {
    failure(
        (200, 0, false, false, 2, 2000, false),
        support::error(
            ErrorCode::LimitExceeded,
            "http maximum bytes exceeded",
            "http_max_bytes_exceeded",
        ),
    )
}
pub(crate) fn n01_transfer_redirect() -> bool {
    failure(
        (302, 0, false, false, 3, 2000, false),
        support::error(
            ErrorCode::Forbidden,
            "http redirect refused",
            "http_redirect_refused",
        ),
    )
}
pub(crate) fn n01_transfer_status_404() -> bool {
    failure((404, 0, false, false, 3, 2000, false), gone(404))
}
pub(crate) fn n01_transfer_status_410() -> bool {
    failure((410, 0, false, false, 3, 2000, false), gone(410))
}
pub(crate) fn n01_transfer_status_500() -> bool {
    failure((500, 0, false, false, 3, 2000, false), release())
}
pub(crate) fn n01_transfer_expired() -> bool {
    failure((200, 0, false, false, 3, 0, false), expired())
}
pub(crate) fn n01_transfer_absolute_expired() -> bool {
    failure((200, 0, false, false, 3, 2000, true), expired())
}
pub(crate) fn n01_transfer_stall_control() -> bool {
    success(3, support::stall_control_budget_ms())
}
pub(crate) fn n01_transfer_stall_timeout() -> bool {
    // A body that never arrives before the budget runs out still fails, but
    // with the true deadline reason: the wait is bounded by the one deadline.
    let budget = support::stall_control_budget_ms();
    failure(
        (
            200,
            budget + support::stall_delay_ms(),
            false,
            false,
            3,
            budget,
            false,
        ),
        expired(),
    )
}
pub(crate) fn n01_transfer_read_failure() -> bool {
    failure((200, 0, true, false, 3, 2000, false), transport())
}
pub(crate) fn n01_transfer_connect_failure() -> bool {
    failure((200, 0, false, true, 3, 5000, false), transport())
}
pub(crate) fn n01_transfer_no_progress() -> bool {
    // A body quiet for a full second and then served inside the budget is a
    // success, not a stall: gaps shorter than the deadline are legitimate
    // shaping on a large download.
    let fixture = Fixture::new(200, 1000, false, false);
    match HttpAdapter.transfer(&fixture.request(3, 4000)) {
        Ok(result) => fixture.success(&result) && fixture.requests.load(Ordering::SeqCst) == 1,
        Err(_) => false,
    }
}
pub(crate) fn n01_transfer_stage_not_directory() -> bool {
    let fixture = Fixture::new(200, 0, false, false);
    std::fs::remove_file(fixture.stage.join("sentinel")).unwrap();
    std::fs::remove_dir(&fixture.stage).unwrap();
    std::fs::write(&fixture.stage, b"stage-sentinel").unwrap();
    let result = HttpAdapter.transfer(&fixture.request(3, 2000));
    result == Err(transport())
        && std::fs::read(&fixture.stage).unwrap() == b"stage-sentinel"
        && std::fs::read(fixture.root.join("sentinel")).unwrap() == b"keep"
}
pub(crate) fn n01_copy_stream_success() -> bool {
    let mut reader = Cursor::new(b"abc");
    let mut output = Vec::new();
    let end = Instant::now().checked_add(Duration::from_secs(2));
    let mut state = super::transfer_io::CopyState::fresh();
    let result =
        super::transfer_io::copy_stream(&mut reader, &mut output, 3, end, None, &mut state);
    result == Ok(()) && state.count == 3 && state.sha256_hex() == HASH && output == b"abc"
}
struct FailingWriter(usize);
impl Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.0 += 1;
        Err(io::Error::other("fixture write failure"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
pub(crate) fn n01_copy_stream_write_failure() -> bool {
    let mut reader = Cursor::new(b"abc");
    let mut writer = FailingWriter(0);
    let end = Instant::now().checked_add(Duration::from_secs(2));
    let mut state = super::transfer_io::CopyState::fresh();
    let result =
        super::transfer_io::copy_stream(&mut reader, &mut writer, 3, end, None, &mut state);
    result
        == Err(support::error(
            ErrorCode::IoError,
            "http staging write failed",
            "http_local_io",
        ))
        && writer.0 == 1
}
pub(crate) fn n01_max_exact() -> bool {
    success(3, 2000)
}
pub(crate) fn n01_https_tls_attempt() -> bool {
    let mut fixture = Fixture::new(200, 0, false, false);
    let mut request = fixture.request(3, 2000);
    request.source_ref = fixture.url.replacen("http://", "https://", 1);
    HttpAdapter.transfer(&request) == Err(transport())
        && fixture.finish() == (1, 0)
        && fixture.tls.load(Ordering::SeqCst) == 1
        && fixture.requests.load(Ordering::SeqCst) == 0
        && fixture.intact()
        && fixture.no_owned()
}

#[test]
fn crartifacts_07_local_io_writer() {
    struct NoFlush;
    impl Write for NoFlush {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush"))
        }
    }
    let mut state = super::transfer_io::CopyState::fresh();
    let write = super::transfer_io::copy_stream(
        &mut Cursor::new(b"abc"),
        &mut FailingWriter(0),
        3,
        None,
        None,
        &mut state,
    );
    let flush = super::transfer_io::copy_stream(
        &mut Cursor::new(b"abc"),
        &mut NoFlush,
        3,
        None,
        None,
        &mut state,
    );
    for result in [write, flush] {
        assert_eq!(
            result,
            Err(support::error(
                ErrorCode::IoError,
                "http staging write failed",
                "http_local_io"
            ))
        );
    }
}

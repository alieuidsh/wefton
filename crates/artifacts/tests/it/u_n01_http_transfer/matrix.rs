pub(crate) fn n01_source_https() -> bool {
    super::transfer_policy::admit_source("https://example.test/artifact", None) == Ok(())
}

use super::support;
use wefton_foundation::core_error::ErrorCode;

fn source_error(source: &str, code: ErrorCode, message: &str, reason: &str) -> bool {
    super::transfer_policy::admit_source(source, None) == Err(support::error(code, message, reason))
}
pub(crate) fn n01_source_http_public() -> bool {
    source_error(
        "http://192.0.2.1/artifact",
        ErrorCode::Forbidden,
        "http source scheme not admitted",
        "http_source_scheme_not_admitted",
    )
}
pub(crate) fn n01_source_file() -> bool {
    source_error(
        "file:///tmp/artifact",
        ErrorCode::Forbidden,
        "http source scheme not admitted",
        "http_source_scheme_not_admitted",
    )
}
pub(crate) fn n01_source_data() -> bool {
    source_error(
        "data:text/plain,abc",
        ErrorCode::Forbidden,
        "http source scheme not admitted",
        "http_source_scheme_not_admitted",
    )
}
pub(crate) fn n01_source_empty() -> bool {
    source_error(
        "",
        ErrorCode::InvalidInput,
        "http source invalid",
        "http_source_invalid",
    )
}
pub(crate) fn n01_source_whitespace() -> bool {
    source_error(
        "   ",
        ErrorCode::InvalidInput,
        "http source invalid",
        "http_source_invalid",
    )
}
pub(crate) fn n01_source_unicode() -> bool {
    source_error(
        "https://example.test/資料",
        ErrorCode::InvalidInput,
        "http source invalid",
        "http_source_invalid",
    )
}
pub(crate) fn n01_source_userinfo() -> bool {
    source_error(
        "https://user:pass@example.test/artifact",
        ErrorCode::InvalidInput,
        "http source invalid",
        "http_source_invalid",
    )
}
pub(crate) fn n01_source_relative() -> bool {
    source_error(
        "artifact",
        ErrorCode::InvalidInput,
        "http source invalid",
        "http_source_invalid",
    )
}
pub(crate) fn n01_source_extra_query() -> bool {
    super::transfer_policy::admit_source("https://example.test/artifact?extra=1", None) == Ok(())
}
pub(crate) fn n01_source_duplicate_query() -> bool {
    super::transfer_policy::admit_source("https://example.test/artifact?x=1&x=1", None) == Ok(())
}

use super::support::Fixture;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_contracts::platform_records::ClockEvidence;
use wefton_execution_ports::http::HttpPort;

const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const SHORT: &str = "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603";
fn body(bytes: &[u8], max: u64, digest: &str, text: bool, status: u16, failure: bool) -> bool {
    let fixture = Fixture::body(status, 0, false, false, bytes, text, false);
    let result = HttpAdapter.transfer(&fixture.request(max, 2000));
    if failure {
        return result
            == Err(support::error(
                ErrorCode::LimitExceeded,
                "http maximum bytes exceeded",
                "http_max_bytes_exceeded",
            ))
            && fixture.no_owned()
            && fixture.intact();
    }
    result.as_ref().is_ok_and(|r| {
        r.source_ref == fixture.url
            && r.bytes_written == bytes.len() as u64
            && r.sha256 == digest
            && r.staged_path.is_file()
            && std::fs::read(&r.staged_path).ok().as_deref() == Some(bytes)
            && r.staged_path
                .parent()
                .and_then(|p| std::fs::canonicalize(p).ok())
                == std::fs::canonicalize(&fixture.stage).ok()
    }) && fixture.intact()
}
pub(crate) fn n01_max_zero_empty() -> bool {
    body(b"", 0, EMPTY, false, 200, false)
}
pub(crate) fn n01_max_zero_byte() -> bool {
    body(b"a", 0, "", false, 200, true)
}
pub(crate) fn n01_max_u64() -> bool {
    body(b"abc", u64::MAX, support::HASH, false, 200, false)
}
pub(crate) fn n01_body_empty() -> bool {
    body(b"", 3, EMPTY, false, 200, false)
}
pub(crate) fn n01_body_short() -> bool {
    body(b"ab", 3, SHORT, false, 200, false)
}
pub(crate) fn n01_body_whitespace() -> bool {
    body(
        b"   ",
        3,
        "0aad7da77d2ed59c396c99a74e49f3a4524dcdbcb5163251b1433d640247aeb4",
        false,
        200,
        false,
    )
}
pub(crate) fn n01_body_unicode() -> bool {
    body(
        "é".as_bytes(),
        3,
        "4a99557e4033c3539de2eb65472017cad5f9557f7a0625a09f1c3f6e2ba69c4c",
        false,
        200,
        false,
    )
}
pub(crate) fn n01_body_zero() -> bool {
    body(
        b"\0",
        3,
        "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
        false,
        200,
        false,
    )
}
pub(crate) fn n01_body_duplicates() -> bool {
    body(
        b"abab",
        4,
        "a667282675f4876021d392aa6592f39dabf718748c4b738563cb9d5dc8f21f24",
        false,
        200,
        false,
    )
}
pub(crate) fn n01_body_empty_text() -> bool {
    body(b"", 3, EMPTY, true, 200, false)
}
pub(crate) fn n01_body_absent() -> bool {
    body(b"", 3, EMPTY, false, 204, false)
}
pub(crate) fn n01_body_bound_below() -> bool {
    body(b"ab", 3, SHORT, false, 200, false)
}
pub(crate) fn n01_body_bound_exact() -> bool {
    body(b"abc", 3, support::HASH, false, 200, false)
}
pub(crate) fn n01_body_bound_above() -> bool {
    body(b"abcd", 3, "", false, 200, true)
}
struct FailingReader(usize);
impl Read for FailingReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        self.0 += 1;
        Err(io::Error::other("fixture read failure"))
    }
}
pub(crate) fn n01_body_stream_error() -> bool {
    let mut reader = FailingReader(0);
    let mut output = Vec::new();
    let end = Instant::now().checked_add(Duration::from_secs(2));
    super::transfer_io::copy_stream(
        &mut reader,
        &mut output,
        3,
        end,
        None,
        &mut super::transfer_io::CopyState::fresh(),
    ) == Err(support::error(
        ErrorCode::IoError,
        "http transport failed",
        "http_transport_failed",
    )) && reader.0 == 1
        && output == b""
}
fn normal(
    change: impl FnMut(&Fixture, &mut wefton_execution_ports::http::HttpTransferRequest),
    delay: u64,
    failure: bool,
) -> bool {
    normal_with(change, delay, 2000, failure)
}

fn normal_with(
    mut change: impl FnMut(&Fixture, &mut wefton_execution_ports::http::HttpTransferRequest),
    delay: u64,
    remaining_ms: u64,
    failure: bool,
) -> bool {
    let mut fixture = Fixture::new(200, delay, false, false);
    let mut request = fixture.request(3, remaining_ms);
    change(&fixture, &mut request);
    let result = HttpAdapter.transfer(&request);
    if failure {
        return result
            == Err(support::error(
                ErrorCode::IoError,
                "http deadline expired",
                "http_deadline_expired",
            ))
            && fixture.intact()
            && fixture.no_owned()
            && fixture.finish() == (0, 0)
            && fixture.requests.load(Ordering::SeqCst) == 0;
    }
    result.as_ref().is_ok_and(|r| fixture.success(r))
}
pub(crate) fn n01_stage_existing() -> bool {
    normal(|_, _| {}, 0, false)
}
fn stage(path: &str) -> bool {
    let mut f = Fixture::new(200, 0, false, false);
    let mut request = f.request(3, 2000);
    request.staging_destination = match path {
        "" | "   " => PathBuf::from(path),
        _ => f.root.join(path),
    };
    let result = HttpAdapter.transfer(&request);
    result
        == Err(support::error(
            ErrorCode::IoError,
            "http transport failed",
            "http_transport_failed",
        ))
        && f.finish() == (0, 0)
        && f.requests.load(Ordering::SeqCst) == 0
        && !request.staging_destination.exists()
        && f.intact()
}
pub(crate) fn n01_stage_empty() -> bool {
    stage("")
}
pub(crate) fn n01_stage_whitespace() -> bool {
    stage("   ")
}
pub(crate) fn n01_stage_missing() -> bool {
    stage("missing")
}
pub(crate) fn n01_stage_unknown() -> bool {
    stage("unknown")
}
pub(crate) fn n01_stage_unicode() -> bool {
    let f = Fixture::new(200, 0, false, false);
    let stage = f.root.join("資料");
    std::fs::create_dir(&stage).unwrap();
    let mut request = f.request(3, 2000);
    request.staging_destination = stage.clone();
    let result = HttpAdapter.transfer(&request);
    result.as_ref().is_ok_and(|r| {
        r.source_ref == f.url
            && r.bytes_written == 3
            && r.sha256 == support::HASH
            && r.staged_path.is_file()
            && std::fs::read(&r.staged_path).ok().as_deref() == Some(b"abc")
            && r.staged_path
                .parent()
                .and_then(|p| std::fs::canonicalize(p).ok())
                == std::fs::canonicalize(stage).ok()
    }) && f.intact()
}
pub(crate) fn n01_deadline_absolute_none() -> bool {
    normal(|_, r| r.deadline.absolute_not_after_utc = None, 0, false)
}
pub(crate) fn n01_deadline_unverified_absolute() -> bool {
    normal(
        |_, r| {
            r.deadline.absolute_not_after_utc = Some(SystemTime::UNIX_EPOCH);
            r.deadline.clock_evidence = ClockEvidence::Unconfirmed;
        },
        0,
        false,
    )
}
pub(crate) fn n01_deadline_before_epoch() -> bool {
    normal(
        |_, r| {
            r.deadline.absolute_not_after_utc =
                SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(1))
        },
        0,
        true,
    )
}
pub(crate) fn n01_deadline_earlier_control() -> bool {
    let delay = support::control_delay_ms();
    normal_with(|_, _| {}, delay, support::generous_budget_ms(delay), false)
}
pub(crate) fn n01_deadline_earlier() -> bool {
    normal(
        |_, r| {
            r.deadline.absolute_not_after_utc = Some(support::epoch());
        },
        0,
        true,
    )
}
pub(crate) fn n01_deadline_huge() -> bool {
    normal(|_, r| r.deadline.remaining_ms = u64::MAX, 0, false)
}
pub(crate) fn n01_clock_verified() -> bool {
    normal(
        |_, r| r.deadline.clock_evidence = ClockEvidence::Verified,
        0,
        false,
    )
}
pub(crate) fn n01_clock_unconfirmed() -> bool {
    normal(
        |_, r| r.deadline.clock_evidence = ClockEvidence::Unconfirmed,
        0,
        false,
    )
}
pub(crate) fn n01_deadline_operation_id_ordinary() -> bool {
    normal(|_, r| r.deadline.operation_id = "n01".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_operation_id_empty() -> bool {
    normal(|_, r| r.deadline.operation_id = "".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_operation_id_whitespace() -> bool {
    normal(|_, r| r.deadline.operation_id = "   ".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_operation_id_unknown() -> bool {
    normal(
        |_, r| r.deadline.operation_id = "unknown-label".to_owned(),
        0,
        false,
    )
}
pub(crate) fn n01_deadline_operation_id_unicode() -> bool {
    normal(|_, r| r.deadline.operation_id = "資料".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_phase_ordinary() -> bool {
    normal(|_, r| r.deadline.phase = "download".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_phase_empty() -> bool {
    normal(|_, r| r.deadline.phase = "".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_phase_whitespace() -> bool {
    normal(|_, r| r.deadline.phase = "   ".to_owned(), 0, false)
}
pub(crate) fn n01_deadline_phase_unknown() -> bool {
    normal(
        |_, r| r.deadline.phase = "unknown-label".to_owned(),
        0,
        false,
    )
}
pub(crate) fn n01_deadline_phase_unicode() -> bool {
    normal(|_, r| r.deadline.phase = "資料".to_owned(), 0, false)
}

pub(crate) fn n01_body_extra_trailer() -> bool {
    super::cancellation::n01_body_extra_trailer()
}

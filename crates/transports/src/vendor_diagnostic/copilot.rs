use super::{Diagnostic, structured_error};
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_execution_ports::transport::RuntimeOpenRequest;
use wefton_foundation::retention_dir::RetentionDir;

const VENDOR: &str = "github.copilot";
const READ_MAX: u64 = 64 * 1024;
const LOG_LIST_MAX: usize = 32;

/// The seat's state mount, opened when the product opens the ACP session.
pub(crate) struct CopilotState(Arc<RetentionDir>);

impl CopilotState {
    pub(crate) fn open(launch: &RuntimeOpenRequest) -> Option<Self> {
        if launch.runtime_id != VENDOR {
            return None;
        }
        let binding = launch.retained_backend.as_ref()?.request();
        let root_path = Path::new(&binding.scope.data_dir_identity);
        let relative = Path::new(&binding.policy.state_identity)
            .strip_prefix(root_path)
            .ok()?;
        let root = RetentionDir::open(root_path).ok()?;
        Some(Self(Arc::new(root.dir(relative.to_str()?).ok()?)))
    }

    pub(crate) fn begin(&self, session: &str) -> Option<CopilotTurn> {
        if session.is_empty()
            || session.len() > 128
            || !session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        let relative = format!(".copilot/session-state/{session}");
        let before = match events(&self.0, &relative) {
            Ok(mut file) => {
                let len = file.metadata().ok()?.len();
                let mut boundary = *b"\n";
                if len > 0 {
                    file.seek(SeekFrom::Start(len - 1)).ok()?;
                    file.read_exact(&mut boundary).ok()?;
                }
                Some((file, len, boundary == *b"\n"))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        Some(CopilotTurn {
            seat: self.0.clone(),
            relative,
            before,
        })
    }
}

// For a loaded session keep the actual file open from before the prompt.
// A newly created session may make its first event file during the turn.
pub(crate) struct CopilotTurn {
    seat: Arc<RetentionDir>,
    relative: String,
    before: Option<(File, u64, bool)>,
}

impl CopilotTurn {
    pub(crate) fn finish(self, now: SystemTime) -> Option<(Diagnostic, String)> {
        let (file, start, complete_line) = match self.before {
            Some(before) => before,
            None => (events(&self.seat, &self.relative).ok()?, 0, true),
        };
        let bytes = appended(file, start).ok()?;
        let mut lines = bytes.split_inclusive(|byte| *byte == b'\n');
        if !complete_line {
            lines.next();
        }
        let event = lines.rev().find_map(|line| {
            if !line.ends_with(b"\n") {
                return None;
            }
            let record: Value = serde_json::from_slice(line).ok()?;
            (record["type"] == "session.error" && structured_error(VENDOR, &record, now).is_some())
                .then_some(record)
        })?;
        let (mut diagnostic, words) = structured_error(VENDOR, &event, now)?;
        if diagnostic.reset_at.is_none() {
            diagnostic.reset_at = event["data"]["providerCallId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .and_then(|id| retry_at(&self.seat, id, now));
        }
        Some((diagnostic, words.chars().take(4096).collect()))
    }
}

fn events(dir: &RetentionDir, relative: &str) -> io::Result<File> {
    dir.dir(relative)?.regular("events.jsonl")
}

fn appended(mut file: File, start: u64) -> io::Result<Vec<u8>> {
    let len = file.metadata()?.len();
    if len < start || len - start > READ_MAX {
        return Err(io::ErrorKind::InvalidData.into());
    }
    file.seek(SeekFrom::Start(start))?;
    let mut data = Vec::new();
    file.take(len - start).read_to_end(&mut data)?;
    Ok(data)
}

fn retry_at(seat: &RetentionDir, request: &str, now: SystemTime) -> Option<SystemTime> {
    // ACP sets --log-dir to the seat. Some versions also keep a separate
    // logs subdirectory under COPILOT_HOME.
    let logs = seat.dir(".copilot/logs").ok();
    std::iter::once(seat)
        .chain(logs.as_ref())
        .filter_map(|directory| log_directory_reset(directory, request, now))
        .max()
}

fn log_directory_reset(dir: &RetentionDir, request: &str, now: SystemTime) -> Option<SystemTime> {
    // List and open through the same directory handle.
    let path = PathBuf::from(format!("/proc/self/fd/{}", dir.file().as_raw_fd()));
    std::fs::read_dir(path)
        .ok()?
        .take(LOG_LIST_MAX)
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with("process-") && name.ends_with(".log"))
        .filter_map(|name| log_reset(dir.regular(&name).ok()?, request, now))
        .max()
}

fn log_reset(mut file: File, request: &str, now: SystemTime) -> Option<SystemTime> {
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(READ_MAX)))
        .ok()?;
    let mut data = Vec::new();
    file.take(len.min(READ_MAX)).read_to_end(&mut data).ok()?;
    let text = std::str::from_utf8(&data).ok()?;
    text.lines()
        .rev()
        .filter(|line| line.contains(request))
        .find_map(|line| {
            let (prefix, body) = line.split_once('{')?;
            let utc =
                wefton_foundation::runtime_time::parse_iso_time(prefix.split_whitespace().next()?)?;
            let fields: Value = serde_json::from_str(&format!("{{{body}")).ok()?;
            if fields["request_id"] != request || fields["http_status"] != 402 || utc > now {
                return None;
            }
            utc.checked_add(Duration::from_millis(fields["retry_after_ms"].as_u64()?))
                .filter(|reset| *reset > now)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const EVENT: &str = r#"{"type":"session.error","data":{"errorType":"quota","message":"You have exceeded your monthly quota (Request ID: F3E8:2100F2:761D0E:8705FE:6B31CF74)","statusCode":402,"providerCallId":"F3E8:2100F2:761D0E:8705FE:6B31CF74","serviceRequestId":"id","errorCode":"quota_exceeded","providerErrorCode":"quota_exceeded","originatingMessageId":"id","turnId":"0"}}"#;

    #[test]
    fn quotahold2_copilot_reads_appended_events_and_the_same_request_retry() {
        let dir = wefton_testkit::TempDir::new("qh2-copilot-record");
        std::fs::set_permissions(&*dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let folder = dir.join(".copilot/session-state/the-session");
        std::fs::create_dir_all(&folder).unwrap();
        let events = folder.join("events.jsonl");
        std::fs::write(&events, format!("{EVENT}\n")).unwrap();
        let seat = CopilotState(Arc::new(RetentionDir::open(&dir).unwrap()));
        let iso = wefton_foundation::runtime_time::parse_iso_time;
        let now = iso("2026-12-28T02:55:05Z").unwrap();
        assert!(
            seat.begin("the-session").unwrap().finish(now).is_none(),
            "previous turn"
        );
        let turn = seat.begin("the-session").unwrap();
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&events)
                .unwrap(),
            "{EVENT}"
        )
        .unwrap();
        std::fs::write(
            dir.join("process-123.log"),
            concat!(
                "2026-12-28T02:55:04.489Z [WARNING] [rust:model_events::producer] Model provider request failed ",
                r#"{"stage":"inference","api_endpoint":"/v1/messages","http_status":402,"failure_kind":"http_error","request_id":"F3E8:2100F2:761D0E:8705FE:6B31CF74","retry_after_ms":335095511}"#,
                "\n2026-12-28T02:55:04.489Z [WARNING] Other request ",
                r#"{"http_status":402,"request_id":"other","retry_after_ms":535095511}"#,
                "\n",
            ),
        ).unwrap();
        let (diagnostic, words) = turn.finish(now).expect("same-turn typed quota record");
        assert_eq!(
            diagnostic.class,
            wefton_contracts::turn_contract::FailureClass::QuotaExhausted
        );
        assert_eq!(diagnostic.reset_at, iso("2027-01-01T00:00:00Z"));
        assert!(words.contains("You have exceeded your monthly quota"));

        let other = dir.join("unrelated.jsonl");
        std::fs::write(&other, format!("{EVENT}\n")).unwrap();
        let pinned = seat.begin("the-session").unwrap();
        std::fs::rename(&events, folder.join("events.previous")).unwrap();
        symlink(&other, &events).unwrap();
        assert!(pinned.finish(now).is_none(), "the replacement was not read");
        assert!(seat.begin("the-session").is_none(), "links are refused");
        assert!(seat.begin("../../unrelated").is_none());
    }
}

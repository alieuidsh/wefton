use std::path::{Path, PathBuf};
use wefton_foundation::core_error::ErrorCode;
use wefton_state_ports::filesystem::{FilesystemBoundary, FilesystemPort, ListedKind};

const MAX_YEARS: usize = 16;
const MAX_MONTHS: usize = 12;
const MAX_DAYS: usize = 31;
const MAX_NAME_BYTES: usize = 128;
const VERIFY_HEAD_BYTES: usize = 64 * 1024;
const VERIFY_MAX_LINES: usize = 32;
const USAGE_READ_MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionFileStatus {
    Ok,
    Missing,
    Untrusted,
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && !value.contains("..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
}

fn sessions_relative(agent_id: &str) -> Option<PathBuf> {
    if !valid_id(agent_id) {
        return None;
    }
    Some(
        PathBuf::from("agent-state")
            .join(agent_id)
            .join("muse")
            .join(".local")
            .join("share")
            .join("muse")
            .join("sessions"),
    )
}

fn is_digits(name: &Path, len: usize) -> bool {
    let Some(text) = name.to_str() else {
        return false;
    };
    text.len() == len && text.bytes().all(|b| b.is_ascii_digit())
}

/// Locate and read Muse's `session.jsonl` inside this seat's own home using a
/// single open handle per candidate (`read_bounded` checks `O_NOFOLLOW`,
/// regular file, and owner on the opened fd — never a separate `stat` before read).
fn read_seat_session_bytes(
    root: &dyn FilesystemBoundary,
    agent_id: &str,
    session_id: &str,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, SessionFileStatus> {
    if !wefton_contracts::meta_muse_session::is_valid_session_uuid(session_id) {
        return Err(SessionFileStatus::Untrusted);
    }
    let Some(sessions_rel) = sessions_relative(agent_id) else {
        return Err(SessionFileStatus::Untrusted);
    };
    let Ok(years) = root.list_entries_bounded(&sessions_rel, MAX_YEARS, MAX_NAME_BYTES) else {
        return Ok(None);
    };
    for year in years {
        if year.kind != ListedKind::Directory || !is_digits(&year.name, 4) {
            continue;
        }
        let year_rel = sessions_rel.join(&year.name);
        let Ok(months) = root.list_entries_bounded(&year_rel, MAX_MONTHS, MAX_NAME_BYTES) else {
            continue;
        };
        for month in months {
            if month.kind != ListedKind::Directory || !is_digits(&month.name, 2) {
                continue;
            }
            let month_rel = year_rel.join(&month.name);
            let Ok(days) = root.list_entries_bounded(&month_rel, MAX_DAYS, MAX_NAME_BYTES) else {
                continue;
            };
            for day in days {
                if day.kind != ListedKind::Directory || !is_digits(&day.name, 2) {
                    continue;
                }
                let candidate = month_rel
                    .join(&day.name)
                    .join(session_id)
                    .join("session.jsonl");
                match root.read_bounded(&candidate, max_bytes) {
                    Ok(bytes) => return Ok(Some(bytes)),
                    Err(err) if err.code == ErrorCode::NotFound => {}
                    Err(_) => return Err(SessionFileStatus::Untrusted),
                }
            }
        }
    }
    Ok(None)
}

fn explicit_session_id(map: &serde_json::Map<String, serde_json::Value>) -> Option<&str> {
    for key in ["session_id", "sessionId"] {
        if let Some(id) = map.get(key).and_then(serde_json::Value::as_str) {
            return Some(id);
        }
    }
    if let Some(serde_json::Value::Object(stream)) = map.get("stream")
        && let Some(id) = stream.get("id").and_then(serde_json::Value::as_str)
    {
        return Some(id);
    }
    if let Some(serde_json::Value::Object(payload)) = map.get("payload") {
        if let Some(id) = payload
            .get("session_id")
            .and_then(serde_json::Value::as_str)
        {
            return Some(id);
        }
        if let Some(serde_json::Value::Object(stream)) = payload.get("stream")
            && let Some(id) = stream.get("id").and_then(serde_json::Value::as_str)
        {
            return Some(id);
        }
    }
    None
}

fn head_matches_session(bytes: &[u8], session_id: &str) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut seen_non_empty = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        seen_non_empty += 1;
        if seen_non_empty > VERIFY_MAX_LINES {
            break;
        }
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(trimmed)
        else {
            continue;
        };
        if let Some(id) = explicit_session_id(&map) {
            return id == session_id;
        }
        if let Some(serde_json::Value::Array(children)) = map.get("children") {
            for child in children.iter().take(16) {
                if let Some(raw) = child.get("record_json").and_then(serde_json::Value::as_str)
                    && let Ok(serde_json::Value::Object(inner)) =
                        serde_json::from_str::<serde_json::Value>(raw)
                    && let Some(id) = explicit_session_id(&inner)
                {
                    return id == session_id;
                }
            }
        }
    }
    false
}

/// Verify that the Muse session file for `session_id` exists inside this
/// seat's own home (`<data_dir>/agent-state/<agent_id>/muse/...`), is a
/// regular file (never a symlink), and belongs to `session_id`.
pub(super) fn verify_seat_session_file(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    agent_id: &str,
    session_id: &str,
) -> SessionFileStatus {
    let Ok(root) = super::research_report::boundary(fs, data_dir) else {
        return SessionFileStatus::Untrusted;
    };
    let bytes =
        match read_seat_session_bytes(root.as_ref(), agent_id, session_id, VERIFY_HEAD_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return SessionFileStatus::Missing,
            Err(status) => return status,
        };
    if head_matches_session(&bytes, session_id) {
        SessionFileStatus::Ok
    } else {
        SessionFileStatus::Untrusted
    }
}

/// Bounded fallback reader for Muse token usage when stdout omitted `run_usage`.
/// Reads strictly inside the seat's own home via `FilesystemBoundary`.
pub(super) fn read_session_usage_fallback(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    agent_id: &str,
    session_id: &str,
) -> Option<wefton_contracts::turn_contract::TurnUsage> {
    let root = super::research_report::boundary(fs, data_dir).ok()?;
    let bytes = read_seat_session_bytes(root.as_ref(), agent_id, session_id, USAGE_READ_MAX_BYTES)
        .ok()??;
    wefton_contracts::meta_muse_session::parse_session_jsonl_usage(&bytes, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_testkit::TempDir;

    const SID: &str = "01a2bea5-8ad3-7f72-8595-b6b18492e19a";
    const OTHER: &str = "11111111-2222-4333-8444-555555555555";

    fn ensure_session_dir(root: &dyn FilesystemBoundary, agent: &str, sid: &str) -> PathBuf {
        let mut rel = PathBuf::new();
        for part in [
            "agent-state",
            agent,
            "muse",
            ".local",
            "share",
            "muse",
            "sessions",
            "2026",
            "12",
            "29",
            sid,
        ] {
            rel.push(part);
            if root.stat(&rel).unwrap().is_none() {
                root.create_directory(&rel).unwrap();
            }
        }
        rel
    }

    #[test]
    fn verify_accepts_real_retained_frame_line1_and_stream_id_line2() {
        let dir = TempDir::new("muse-session-verify");
        let data = dir.canonicalize().unwrap();
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
        let root = super::super::research_report::boundary(&fs, &data).unwrap();
        let target = ensure_session_dir(root.as_ref(), "agent_1", SID);
        let content = format!(
            "{{\"retained_frame\":\"session_permission_transaction\",\"children\":[{{\"record_json\":\"{{\\\"schema_version\\\":1,\\\"stream\\\":{{\\\"kind\\\":\\\"session\\\",\\\"id\\\":\\\"{SID}\\\"}}}}\"}}]}}\n\
             {{\"schema_version\":1,\"stream\":{{\"kind\":\"session\",\"id\":\"{SID}\"}},\"payload_type\":\"runtime.session.metadata\"}}\n\
             {{\"payload_type\":\"runtime.session\",\"payload\":{{\"run_id\":\"r1\",\"event\":{{\"kind\":\"model_completed\",\"model\":\"muse-wonder-1.0\",\"usage\":{{\"input_tokens\":100,\"cached_tokens\":40,\"output_tokens\":12,\"reasoning_tokens\":5}}}}}}}}\n"
        );
        root.create_file(&target.join("session.jsonl"), content.as_bytes(), 0o600)
            .unwrap();
        assert_eq!(
            verify_seat_session_file(&fs, &data, "agent_1", SID),
            SessionFileStatus::Ok
        );
        let usage = read_session_usage_fallback(&fs, &data, "agent_1", SID).unwrap();
        assert_eq!(usage.counters.input_count, Some(100));
        assert_eq!(usage.counters.cache_read_count, Some(40));
        assert_eq!(usage.counters.output_count, Some(12));
        assert_eq!(usage.reasoning_count, Some(5));
        assert_eq!(usage.requests, Some(1));
    }

    #[test]
    fn verify_rejects_mismatched_id_missing_and_symlink() {
        let dir = TempDir::new("muse-session-reject");
        let data = dir.canonicalize().unwrap();
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
        let root = super::super::research_report::boundary(&fs, &data).unwrap();
        assert_eq!(
            verify_seat_session_file(&fs, &data, "agent_1", SID),
            SessionFileStatus::Missing
        );
        assert_eq!(
            verify_seat_session_file(&fs, &data, "agent_1", "not-a-uuid"),
            SessionFileStatus::Untrusted
        );

        let wrong_dir = ensure_session_dir(root.as_ref(), "agent_1", SID);
        let wrong_body = format!(
            "{{\"retained_frame\":\"session_permission_transaction\"}}\n\
             {{\"stream\":{{\"kind\":\"session\",\"id\":\"{OTHER}\"}}}}\n"
        );
        root.create_file(
            &wrong_dir.join("session.jsonl"),
            wrong_body.as_bytes(),
            0o600,
        )
        .unwrap();
        assert_eq!(
            verify_seat_session_file(&fs, &data, "agent_1", SID),
            SessionFileStatus::Untrusted
        );

        #[cfg(unix)]
        {
            let real_rel = Path::new("outside.jsonl");
            root.create_file(
                real_rel,
                format!("{{\"stream\":{{\"kind\":\"session\",\"id\":\"{OTHER}\"}}}}\n").as_bytes(),
                0o600,
            )
            .unwrap();
            let link_dir = ensure_session_dir(root.as_ref(), "agent_2", OTHER);
            root.create_symlink(&link_dir.join("session.jsonl"), &data.join(real_rel), false)
                .unwrap();
            assert_eq!(
                verify_seat_session_file(&fs, &data, "agent_2", OTHER),
                SessionFileStatus::Untrusted
            );
        }
    }

    #[test]
    fn head_matches_session_handles_truncated_utf8() {
        let mut bytes = format!(
            "{{\"retained_frame\":\"session_permission_transaction\"}}\n\
             {{\"stream\":{{\"kind\":\"session\",\"id\":\"{SID}\"}}}}\n"
        )
        .into_bytes();
        bytes.extend_from_slice(&[0xe2, 0x9c]); // incomplete UTF-8 at read cap
        assert!(head_matches_session(&bytes, SID));
    }
}

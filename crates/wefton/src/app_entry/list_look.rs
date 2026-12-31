//! The program's dynamic look schedule for the signed list, and the
//! per-runtime install-candidate sightings behind the two-look rule.
//!
//! Every helper here is best-effort: scheduling must never fail the
//! operation that triggered it, and a lost or damaged look file only
//! restarts the count.

use wefton_contracts::runtime_list::look::{
    COALESCE_SECS, LookFile, LookOutcome, LookState, RowSight, install_confirmed, look_due,
    note_event, record_look, sight_row,
};
use wefton_state_ports::store::StatePorts;

pub(crate) fn unix_now(now: std::time::SystemTime) -> u64 {
    now.duration_since(std::time::UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

fn read_file(state: &dyn StatePorts) -> LookFile {
    wefton_plugins::registry::n01_runtime_list_store::read_look(state.filesystem())
        .unwrap_or_default()
}

fn write_file(state: &dyn StatePorts, file: &LookFile) {
    let _ = wefton_plugins::registry::n01_runtime_list_store::write_look(state.filesystem(), file);
}

/// An event that shows something new sets the clock anew.
pub(crate) fn note_look_event(state: &dyn StatePorts, now: std::time::SystemTime) {
    let mut file = read_file(state);
    file.look = Some(note_event(file.look.as_ref(), unix_now(now)));
    write_file(state, &file);
}

/// Program start notes its event before any service exists, so it touches
/// the same file directly. Best-effort: any failure only skips the hint.
pub fn note_look_event_at(data_dir: &std::path::Path, now: std::time::SystemTime) {
    use wefton_contracts::runtime_list::look::{parse_look_file, render_look_file};
    if data_dir.as_os_str().is_empty() {
        return;
    }
    let dir = data_dir.join("runtimes");
    if !dir.is_dir() {
        return;
    }
    let path = dir.join("runtime-look.json");
    let mut file = std::fs::read(&path)
        .ok()
        .and_then(|bytes| parse_look_file(&bytes))
        .unwrap_or_default();
    file.look = Some(note_event(file.look.as_ref(), unix_now(now)));
    let Some(rendered) = render_look_file(&file) else {
        return;
    };
    let stage = dir.join(format!("runtime-look.json.{}.tmp", std::process::id()));
    let write = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        use std::io::Write;
        options.open(&stage)?.write_all(rendered.as_bytes())?;
        std::fs::rename(&stage, &path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&stage);
    }
}

/// Whether an opportunistic look (session open, scheduled pass) is due.
pub(crate) fn opportunistic_look_due(state: &dyn StatePorts, now: std::time::SystemTime) -> bool {
    look_due(read_file(state).look.as_ref(), unix_now(now))
}

/// Whether the last look succeeded recently, so skipping a fetch replays
/// the stored list instead of reporting the source offline. Only a recent
/// success counts: after a failed look the backoff stands and the cached
/// list stays offline.
pub(crate) fn recent_successful_look(state: &dyn StatePorts, now: std::time::SystemTime) -> bool {
    let now = unix_now(now);
    read_file(state).look.is_some_and(|look| {
        look.failures == 0 && look.last_look <= now && now - look.last_look < COALESCE_SECS
    })
}

/// Note that something may have changed and look when the clock says so:
/// an event looks now unless a look just happened. Best-effort: never
/// fails the caller.
pub(crate) fn note_and_look_when_due(
    state: &dyn StatePorts,
    http: &std::sync::Arc<dyn wefton_execution_ports::http::HttpPort>,
    data_dir: &std::path::Path,
    now: std::time::SystemTime,
) {
    if setup_cli_updates_enabled(state) != Ok(true) {
        return;
    }
    note_look_event(state, now);
    if !opportunistic_look_due(state, now) {
        return;
    }
    let inputs = super::runtime_fetch::RuntimeListInputs::production(std::sync::Arc::new(
        super::runtime_fetch::HostFetch::new(http.clone(), data_dir.join("runtimes")),
    ));
    let _ = super::runtime_fetch::refresh_list_at(&inputs, state, now);
}

/// Only an explicit project opt-out disables the runner's runtime updates.
pub(crate) fn project_cli_updates_enabled(
    limits: &wefton_foundation::core_error::JsonValue,
) -> bool {
    use wefton_foundation::core_error::JsonValue;
    !matches!(limits, JsonValue::Object(map)
        if matches!(map.get("runtimes"), Some(JsonValue::Object(runtimes))
            if runtimes.get("auto_update") == Some(&JsonValue::Bool(false))))
}

pub(crate) fn project_wefton_release_check_enabled(
    limits: &wefton_foundation::core_error::JsonValue,
) -> bool {
    use wefton_foundation::core_error::JsonValue;
    !matches!(limits, JsonValue::Object(map)
        if matches!(map.get("runtimes"), Some(JsonValue::Object(runtimes))
            if runtimes.get("wefton_release_check") == Some(&JsonValue::Bool(false))))
}

/// The setup answer applies to background work across the whole data folder.
/// An absent setup record keeps the default; a damaged one must not opt in.
pub(crate) fn setup_cli_updates_enabled(
    state: &dyn StatePorts,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use std::path::Path;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::filesystem::AcquisitionRequest;

    let fs = state.filesystem();
    let root = fs.bound_data_root()?;
    let pinned = fs.checked_path(&root, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let invalid = || WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "The setup context could not be read / 無法讀取設定內容".into(),
        details: Default::default(),
    };
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root,
        authorized_identity: pinned.identity().ok_or_else(invalid)?,
    })?;
    pinned.close()?;
    let path = Path::new("context.json");
    if boundary.stat(path)?.is_none() {
        return Ok(true);
    }
    let bytes = boundary.read_bounded(path, 64 * 1024)?;
    let document: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let value = match document.get("answers") {
        Some(serde_json::Value::Object(answers)) => answers.get("cliUpdates"),
        None => None,
        Some(_) => return Err(invalid()),
    };
    match value {
        Some(serde_json::Value::String(choice)) if choice == "off" => Ok(false),
        Some(serde_json::Value::String(choice)) if choice == "on" => Ok(true),
        Some(serde_json::Value::Null) | None => Ok(true),
        Some(_) => Err(invalid()),
    }
}

/// Fold one list fetch into the schedule: `sequence` when the fetched
/// bytes verified, `None` when the fetch failed or did not verify.
pub(crate) fn record_fetch_outcome(
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    sequence: Option<u64>,
) {
    let mut file = read_file(state);
    let outcome = match sequence {
        Some(sequence) => LookOutcome::Looked { sequence },
        None => LookOutcome::Failed,
    };
    file.look = Some(record_look(file.look.as_ref(), unix_now(now), outcome));
    write_file(state, &file);
}

/// Record one sighting of a runtime's install candidate. Returns whether
/// this look confirmed it. Unsigned vendors install only after
/// confirmation; signed vendors skip this gate.
pub(crate) fn sight_install_candidate(
    state: &dyn StatePorts,
    runtime: &str,
    version: &str,
    url: &str,
    size: u64,
    sri: &str,
    now: std::time::SystemTime,
) -> bool {
    let mut file = read_file(state);
    let Some((sight, confirmed)) = sight_row(
        file.rows.get(runtime),
        version,
        url,
        size,
        sri,
        unix_now(now),
    ) else {
        return false;
    };
    file.rows.insert(runtime.to_owned(), sight);
    write_file(state, &file);
    confirmed
}

/// Whether the persisted confirmation covers exactly this candidate.
pub(crate) fn install_candidate_confirmed(
    state: &dyn StatePorts,
    runtime: &str,
    version: &str,
    url: &str,
    size: u64,
    sri: &str,
    now: std::time::SystemTime,
) -> bool {
    let file = read_file(state);
    file.rows
        .get(runtime)
        .is_some_and(|sight| install_confirmed(sight, version, url, size, sri, unix_now(now)))
}

/// The last persisted schedule, for status and doctor output.
pub(crate) fn current_look(state: &dyn StatePorts) -> Option<LookState> {
    read_file(state).look
}

/// The last persisted sighting of one runtime, for status output.
pub(crate) fn current_sight(state: &dyn StatePorts, runtime: &str) -> Option<RowSight> {
    read_file(state).rows.get(runtime).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wefton_release_check_is_on_by_default_and_can_be_disabled() {
        use wefton_foundation::core_error::JsonValue;
        assert!(project_wefton_release_check_enabled(&JsonValue::Object(
            Default::default()
        )));
        let limits = JsonValue::Object(
            [(
                "runtimes".into(),
                JsonValue::Object([("wefton_release_check".into(), JsonValue::Bool(false))].into()),
            )]
            .into(),
        );
        assert!(!project_wefton_release_check_enabled(&limits));
    }

    fn test_state(root: &std::path::Path) -> std::sync::Arc<dyn StatePorts> {
        use std::time::Duration;
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        std::fs::create_dir_all(root.join("runtimes")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 1024 * 1024,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 1024 * 1024,
        });
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
        let creds = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
        std::sync::Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ))
    }

    fn at(secs: u64) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)
    }

    struct RefusedHttp;

    impl wefton_execution_ports::http::HttpPort for RefusedHttp {
        fn transfer_from_hosts(
            &self,
            _request: &wefton_execution_ports::http::HttpTransferRequest,
            _hosts: &[String],
            _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("look test must not touch the network");
        }
        fn transfer(
            &self,
            _request: &wefton_execution_ports::http::HttpTransferRequest,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("look test must not touch the network");
        }
    }

    #[test]
    fn note_and_look_notes_the_event_without_a_network() {
        use std::sync::Arc;
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let http: Arc<dyn wefton_execution_ports::http::HttpPort> = Arc::new(RefusedHttp);
        // A look a minute ago: the event changes nothing.
        record_fetch_outcome(state.as_ref(), at(1000), Some(7));
        let file =
            || std::fs::read(root.path().join("runtimes").join("runtime-look.json")).unwrap();
        let before = file();
        note_and_look_when_due(state.as_ref(), &http, root.path(), at(1060));
        assert_eq!(file(), before);
        // A look long ago with the next one still ahead: the event makes
        // the look due now, without touching the network.
        note_and_look_when_due(state.as_ref(), &http, root.path(), at(2000));
        assert_eq!(current_look(state.as_ref()).unwrap().next_look, 2000);
    }

    #[test]
    fn event_persists_and_resets_the_clock() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        assert!(opportunistic_look_due(state.as_ref(), at(100)));
        note_look_event(state.as_ref(), at(100));
        let look = current_look(state.as_ref()).unwrap();
        assert_eq!((look.next_look, look.failures), (0, 0));
        assert!(opportunistic_look_due(state.as_ref(), at(100)));
        // A fresh state survived the roundtrip, not a silent no-op.
        let raw = std::fs::read(root.path().join("runtimes").join("runtime-look.json")).unwrap();
        assert!(String::from_utf8(raw).unwrap().contains("\"next_look\":0"));
    }

    #[test]
    fn outcomes_persist_across_reads() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        record_fetch_outcome(state.as_ref(), at(100), Some(7));
        let look = current_look(state.as_ref()).unwrap();
        assert_eq!((look.last_look, look.last_sequence), (100, Some(7)));
        record_fetch_outcome(state.as_ref(), at(200), None);
        let look = current_look(state.as_ref()).unwrap();
        assert_eq!((look.failures, look.last_look), (1, 100));
    }

    #[test]
    fn sightings_confirm_after_two_identical_looks() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state(root.path());
        let url = "https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64";
        let sri = "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";
        assert!(!sight_install_candidate(
            state.as_ref(),
            "xai.grok",
            "2.0.25",
            url,
            9,
            sri,
            at(100)
        ));
        assert!(!install_candidate_confirmed(
            state.as_ref(),
            "xai.grok",
            "2.0.25",
            url,
            9,
            sri,
            at(101)
        ));
        assert!(sight_install_candidate(
            state.as_ref(),
            "xai.grok",
            "2.0.25",
            url,
            9,
            sri,
            at(100 + 2 * 3600)
        ));
        assert!(install_candidate_confirmed(
            state.as_ref(),
            "xai.grok",
            "2.0.25",
            url,
            9,
            sri,
            at(100 + 2 * 3600)
        ));
        assert!(!sight_install_candidate(
            state.as_ref(),
            "xai.grok",
            "2.0.26",
            url,
            9,
            sri,
            at(101 + 2 * 3600)
        ));
        let sight = current_sight(state.as_ref(), "xai.grok").unwrap();
        assert_eq!(sight.last_difference.as_deref(), Some("version"));
        assert!(!install_candidate_confirmed(
            state.as_ref(),
            "xai.grok",
            "2.0.26",
            url,
            9,
            sri,
            at(101 + 2 * 3600)
        ));
    }

    #[test]
    fn damaged_look_file_restarts_the_count() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("runtimes")).unwrap();
        std::fs::write(
            root.path().join("runtimes").join("runtime-look.json"),
            b"{oops",
        )
        .unwrap();
        let state = test_state(root.path());
        assert!(current_look(state.as_ref()).is_none());
        note_look_event(state.as_ref(), at(100));
        assert!(current_look(state.as_ref()).is_some());
    }

    #[test]
    fn program_start_event_touches_the_same_file() {
        let root = tempfile::tempdir().unwrap();
        // Missing runtimes dir: a silent no-op, never a failure.
        note_look_event_at(root.path(), at(100));
        assert!(!root.path().join("runtimes").exists());
        std::fs::create_dir_all(root.path().join("runtimes")).unwrap();
        note_look_event_at(root.path(), at(100));
        let state = test_state(root.path());
        let look = current_look(state.as_ref()).unwrap();
        assert_eq!((look.next_look, look.last_look), (0, 0));
    }
}

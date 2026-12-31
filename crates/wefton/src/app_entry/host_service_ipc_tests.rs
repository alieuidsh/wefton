use super::super::protocol::{HostServiceClient, WireResponse};
use super::*;
use std::cell::Cell;
use std::rc::Rc;
thread_local! {
    pub(super) static BEFORE_REMOVE: Cell<Option<Box<dyn FnOnce()>>>=const{Cell::new(None)};
}

#[test]
fn idle_timeout_defaults_to_ten_minutes_and_zero_stays_resident() {
    assert_eq!(DEFAULT_IDLE_TIMEOUT_MS, 600_000);
    assert_eq!(
        idle_timeout_of(None),
        Some(std::time::Duration::from_millis(600_000))
    );
    assert_eq!(idle_timeout_of(Some(0)), None);
    assert_eq!(
        idle_timeout_of(Some(30_000)),
        Some(std::time::Duration::from_millis(30_000))
    );
}

#[test]
fn socket_dir_never_recreates_a_removed_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(ensure_secure_socket_dir(&root).is_err());
    assert!(
        !root.exists(),
        "the socket dir must not recreate a removed root"
    );
}

#[test]
fn pmg17_socket_takeover() {
    let dir = tempfile::tempdir().unwrap();
    let path = ensure_secure_socket_dir(dir.path())
        .unwrap()
        .join(SOCKET_FILE_NAME);
    drop(UnixListener::bind(&path).unwrap());
    let contender = Rc::new(Cell::new(None));
    let second = contender.clone();
    let data = dir.path().to_owned();
    BEFORE_REMOVE.set(Some(Box::new(move || {
        second.set(Some(bind_socket(&data)));
    })));
    let first = bind_socket(dir.path());
    let other = contender.take().unwrap();
    assert_ne!(
        first.is_ok(),
        other.is_ok(),
        "both services claimed the same path"
    );
    let (listener, _, _, ino) = first.or(other).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().ino(), ino);
    assert!(ReadyMarker::prepare(&path, std::process::id()).is_err());
    assert_eq!(fs::metadata(&path).unwrap().ino(), ino);
    let _client = UnixStream::connect(&path).unwrap();
    listener.accept().unwrap();
}

#[test]
fn pmg17_ipc_large_history() {
    use wefton_lifecycle::relaunch_ledger::RelaunchSummary;
    let attempts = (1..=1000)
        .map(|i| thin_client::RelaunchAttemptView {
            attempt_id: format!("attempt-{i}"),
            owner_epoch: 1,
            ledger_revision: i,
            status: "Admitted".into(),
        })
        .collect();
    let wire = response_to_wire(HostServiceResponse::Relaunch {
        project_id: "project".into(),
        summary: RelaunchSummary {
            total_attempts: 1000,
            admitted_attempts: 1000,
            latest_revision: 1000,
            latest_attempt_id: Some("attempt-1000".into()),
        },
        attempts,
    });
    let bytes = serde_json::to_vec(&wire).unwrap();
    let (mut send, mut recv) = UnixStream::pair().unwrap();
    let budget = FrameBudget {
        deadline: Instant::now() + Duration::from_secs(60),
        shutdown: None,
    };
    budget.write(&mut send, &bytes).unwrap();
    let response: WireResponse = serde_json::from_slice(&budget.read(&mut recv).unwrap()).unwrap();
    let WireResponse::Relaunch {
        summary,
        attempts,
        history_truncated,
        ..
    } = response
    else {
        panic!()
    };
    let expired = FrameBudget {
        deadline: Instant::now(),
        shutdown: None,
    };
    assert!(expired.write(&mut send, &bytes).is_err());
    let shutdown = AtomicBool::new(true);
    let cancelled = FrameBudget {
        deadline: budget.deadline,
        shutdown: Some(&shutdown),
    };
    assert!(cancelled.read(&mut recv).is_err());
    assert!(history_truncated);
    assert_eq!(summary.total_attempts, 1000);
    assert_eq!(attempts.last().unwrap().ledger_revision, 1000);
    let overflow = WireResponse::Trees {
        project_id: "project".into(),
        trees: vec![super::super::WireTree {
            tree_id: "a".repeat(thin_client::MAX_FRAME_BYTES),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            root_pid: 1,
            lifecycle_claim_ref: "claim".into(),
        }],
    };
    let bytes = encode_response(&overflow);
    assert!(bytes.len() <= thin_client::MAX_FRAME_BYTES);
    assert!(
        matches!(serde_json::from_slice::<WireResponse>(&bytes).unwrap(), WireResponse::Error{reason,..} if reason=="host_service_frame_too_large")
    );
}

#[test]
fn pmg17_ipc_response_contract() {
    let dir = tempfile::tempdir().unwrap();
    let path = ensure_secure_socket_dir(dir.path())
        .unwrap()
        .join(SOCKET_FILE_NAME);
    let listener = UnixListener::bind(&path).unwrap();
    let client = HostServiceClient::new(dir.path());
    for (op, wrong) in [
        (
            "status",
            WireResponse::Trees {
                project_id: "a".into(),
                trees: vec![],
            },
        ),
        (
            "trees",
            WireResponse::Trees {
                project_id: "b".into(),
                trees: vec![],
            },
        ),
        (
            "stop",
            WireResponse::Health {
                protocol_version: PROTOCOL_VERSION,
                server_pid: std::process::id(),
                boot_identity: "boot".into(),
            },
        ),
        (
            "health",
            WireResponse::Health {
                protocol_version: PROTOCOL_VERSION + 1,
                server_pid: std::process::id(),
                boot_identity: "boot".into(),
            },
        ),
    ] {
        let reply = std::thread::scope(|sc| {
            sc.spawn(|| {
                let (mut peer, _) = listener.accept().unwrap();
                let budget = FrameBudget {
                    deadline: Instant::now() + Duration::from_secs(60),
                    shutdown: None,
                };
                budget.read(&mut peer).unwrap();
                budget
                    .write(&mut peer, &serde_json::to_vec(&wrong).unwrap())
                    .unwrap();
            });
            match op {
                "status" => client.status("a"),
                "trees" => client.trees("a"),
                "stop" => client.stop("a"),
                _ => client.health(),
            }
        });
        assert_eq!(reply.unwrap_err().code, ErrorCode::IntegrityFailure);
    }
}

#[test]
fn proc_address_note_names_proc_in_both_languages() {
    let (en, zh) = super::super::PROC_ADDRESS_NOTE;
    assert!(en.contains("/proc"), "{en}");
    assert!(zh.contains("/proc"), "{zh}");
}

#[test]
fn connect_reports_whether_it_went_through_the_proc_address() {
    use super::super::protocol::connect;
    let root = tempfile::tempdir().unwrap();
    let deep = root.path().join("a".repeat(120));
    std::fs::create_dir_all(&deep).unwrap();
    let missing = deep.join("host-service.sock");
    assert!(missing.as_os_str().len() > 107);
    let error = connect(&missing).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.via_proc());
    // A short path takes no detour through /proc.
    let short = root.path().join("s.sock");
    let error = connect(&short).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(!error.via_proc());
}

#[test]
fn connect_failure_through_the_proc_address_is_bilingual() {
    let root = tempfile::tempdir().unwrap();
    // A stale socket left by a dead server: the path passes the socket
    // checks, so connect() refuses through the /proc address. It is bound
    // short and renamed, because a deep path does not bind directly.
    let data = root.path().join("a".repeat(120));
    let dir = data.join(super::super::SOCKET_DIR_NAME);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join(SOCKET_FILE_NAME);
    assert!(socket.as_os_str().len() > 107);
    let staging = root.path().join("stage.sock");
    drop(UnixListener::bind(&staging).unwrap());
    std::fs::rename(&staging, &socket).unwrap();
    let error = HostServiceClient::new(&data).health().unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    let (en, zh) = error.message.split_once(" / ").expect("two halves");
    let (note_en, note_zh) = super::super::PROC_ADDRESS_NOTE;
    assert!(en.contains(note_en), "{en}");
    assert!(zh.contains(note_zh), "{zh}");
    assert!(!zh.contains(note_en), "english leaked into chinese: {zh}");
    // A short path takes no detour through /proc, so no note.
    let short = root.path().join("s");
    let short_dir = short.join(super::super::SOCKET_DIR_NAME);
    std::fs::create_dir_all(&short_dir).unwrap();
    let short_socket = short_dir.join(SOCKET_FILE_NAME);
    drop(UnixListener::bind(&short_socket).unwrap());
    let error = HostServiceClient::new(&short).health().unwrap_err();
    assert!(!error.message.contains("/proc"), "{}", error.message);
}

#[test]
fn bind_failure_keeps_the_proc_note_inside_each_language_half() {
    let refused = std::io::Error::new(std::io::ErrorKind::AddrInUse, "address in use");
    let error = super::bind_failure(true, &refused);
    assert_eq!(error.code, ErrorCode::IoError);
    let (en, zh) = error.message.split_once(" / ").expect("two halves");
    assert!(
        !en.contains(" / ") && !zh.contains(" / "),
        "{}",
        error.message
    );
    let (note_en, note_zh) = super::super::PROC_ADDRESS_NOTE;
    assert!(en.contains(note_en), "{en}");
    assert!(zh.contains(note_zh), "{zh}");
    assert!(!zh.contains(note_en), "english leaked into chinese: {zh}");
    let plain = super::bind_failure(false, &refused);
    assert!(!plain.message.contains("/proc"), "{}", plain.message);
}

//! ACCEPTANCE:
//! ACCEPTANCE:
//! ACCEPTANCE:
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};
use wefton_agents::{agent_lifecycle as al, leadership as ld, lease_store as ls};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_file(path);
}
struct TempRoot(std::path::PathBuf);
impl TempRoot {
    fn new(prefix: &str) -> Self {
        let parent = std::env::temp_dir();
        let pid = std::process::id();
        for suffix in 0..1000 {
            let path = parent.join(format!("{prefix}-{pid}-{suffix}"));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        panic!(
            "1000 fixture directories already exist for {prefix}-{pid} in {}",
            parent.display()
        )
    }
}
impl std::ops::Deref for TempRoot {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

fn services() -> (ld::Leadership, al::AgentLifecycle, TempRoot) {
    let temp = TempRoot::new("f-agents-122");
    let root = temp.0.clone();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 1024,
        },
    );
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    ));
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
        state.clone(),
        clock.clone(),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let lifecycle = al::agent_lifecycle(
        state.clone(),
        handles.clone(),
        handles.clone(),
        handles,
        registry,
        clock,
    );
    let leases = ls::lease_store(state.clone(), Duration::from_secs(60)).unwrap();
    (ld::leadership(state, leases), lifecycle, temp)
}
fn assert_refusal(e: WeftonError) {
    assert_eq!(e.code, ErrorCode::NotFound);
}
#[test]
fn renew_refuses() {
    let (l, _, _root) = services();
    for (actor, now) in [
        ("human:a", SystemTime::now()),
        ("human:a", SystemTime::UNIX_EPOCH),
        ("a", SystemTime::UNIX_EPOCH),
    ] {
        assert_refusal(
            ld::renew_leadership(&l, "p", actor, Duration::from_secs(1), now).unwrap_err(),
        );
    }
}

#[test]
fn release_refuses() {
    let (l, _, _root) = services();
    for (actor, now) in [
        ("human:a", SystemTime::now()),
        ("human:a", SystemTime::UNIX_EPOCH),
        ("a", SystemTime::UNIX_EPOCH),
    ] {
        assert_refusal(ld::release_leadership(&l, "p", actor, now).unwrap_err());
    }
}

#[test]
fn transfer_refuses() {
    let (l, _, _root) = services();
    for (actor, target_agent_id, expected_epoch, now) in [
        ("human:a", "a", 1, SystemTime::now()),
        ("human:a", "a", 1, SystemTime::UNIX_EPOCH),
        ("a", "b", 0, SystemTime::UNIX_EPOCH),
    ] {
        let request = ls::TransferRequest {
            actor: actor.into(),
            target_agent_id: target_agent_id.into(),
            expected_epoch,
        };
        assert_refusal(ld::transfer_leadership(&l, "p", &request, now).unwrap_err());
    }
}

#[test]
fn lookup_refuses() {
    let (l, _, _root) = services();
    for (live, lease_only, now) in [
        (true, false, SystemTime::now()),
        (true, true, SystemTime::UNIX_EPOCH),
        (false, false, SystemTime::UNIX_EPOCH),
    ] {
        assert_refusal(ld::current_leader_of(&l, "p", live, lease_only, now).unwrap_err());
    }
}

#[test]
fn assert_leader_refuses() {
    let (l, _, _root) = services();
    for (actor, now) in [
        ("agent:a", SystemTime::now()),
        ("agent:a", SystemTime::UNIX_EPOCH),
        ("a", SystemTime::UNIX_EPOCH),
    ] {
        assert_refusal(ld::assert_current_leader(&l, actor, "p", "x", now).unwrap_err());
    }
}

#[test]
fn require_leader_refuses() {
    let (l, _, _root) = services();
    for (epoch, now) in [
        (1, SystemTime::now()),
        (1, SystemTime::UNIX_EPOCH),
        (0, SystemTime::UNIX_EPOCH),
    ] {
        assert_refusal(ld::require_leader(&l, "p", epoch, now).unwrap_err());
    }
}

#[test]
fn model_claim_is_refused_for_set_model_and_resume() {
    let (_, l, _root) = services();
    let request = al::SetModelRequest {
        agent: "a".into(),
        model: Some("m".into()),
        route_default: false,
        effort: None,
        actor: "model:atlas".into(),
        project_id: Some("p".into()),
    };
    assert_eq!(
        al::set_agent_model(&l, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        al::resume_agent(&l, "a", "model:atlas", Some("p"))
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
}

#[test]
fn set_model_refuses() {
    let (_, l, _root) = services();
    let request = al::SetModelRequest {
        agent: "a".into(),
        model: Some("m".into()),
        route_default: false,
        effort: None,
        actor: "human:a".into(),
        project_id: Some("p".into()),
    };
    assert_refusal(al::set_agent_model(&l, &request).unwrap_err());
    let request = al::SetModelRequest {
        agent: "a".into(),
        model: None,
        route_default: false,
        effort: None,
        actor: "a".into(),
        project_id: None,
    };
    assert_eq!(
        al::set_agent_model(&l, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
}

#[test]
fn resume_refuses() {
    let (_, l, _root) = services();
    assert_refusal(al::resume_agent(&l, "a", "human:a", Some("p")).unwrap_err());
    assert_eq!(
        al::resume_agent(&l, "a", "a", None).unwrap_err().code,
        ErrorCode::Forbidden
    );
}

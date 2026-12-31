use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_maintenance::ops_cleanup::remove_git_worktree;

fn tree() -> wefton_contracts::platform_tree_records::ProcessTreeIdentity {
    wefton_contracts::platform_tree_records::ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 0,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
        assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    }
}

struct Mock {
    wait_none: bool,
    unconfirmed: bool,
}
impl wefton_execution_ports::process::ProcessPort for Mock {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Ok(if self.wait_none {
            None
        } else {
            Some(wefton_execution_ports::process::ChildExit {
                exit_code: Some(0),
                signal: None,
            })
        })
    }
    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Ok(wefton_execution_ports::process::ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(Vec::new())),
            stderr: Box::new(std::io::Cursor::new(Vec::new())),
        })
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: if self.unconfirmed {
                wefton_contracts::platform_tree_records::TreeCloseStatus::CleanupUnconfirmed
            } else {
                wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead
            },
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

#[test]
fn git_timeout_and_unconfirmed_are_surfaced() {
    let timeout = Mock {
        wait_none: true,
        unconfirmed: false,
    };
    assert!(
        remove_git_worktree(
            &timeout,
            Path::new("/tmp/repo"),
            Path::new("/tmp/wt"),
            false
        )
        .is_err()
    );
    let unconfirmed = Mock {
        wait_none: false,
        unconfirmed: true,
    };
    let error = remove_git_worktree(
        &unconfirmed,
        Path::new("/tmp/repo"),
        Path::new("/tmp/wt"),
        false,
    )
    .unwrap_err();
    assert_eq!(error.message, "git call failed");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "cleanup_unconfirmed".into()
        ))
    );
}

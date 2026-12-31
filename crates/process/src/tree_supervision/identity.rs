use std::time::SystemTime;
use wefton_contracts::platform_records::{PlatformScope, interface_revision, schema_version};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};

pub(super) fn identity(
    boot: &str,
    pid: u32,
    start: &str,
    user: u32,
    sequence: u64,
    now: SystemTime,
) -> ProcessTreeIdentity {
    let tree_id = format!("process-group:{boot}:{pid}:{start}");
    ProcessTreeIdentity {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: format!("spawn:{boot}:{sequence}"),
        scope: PlatformScope {
            os: std::env::consts::OS.into(),
            user_identity: user.to_string(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: "spawn".into(),
        tree_id: tree_id.clone(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: boot.into(),
        root_pid: pid,
        root_start_identity: start.into(),
        supervision_ref: tree_id.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: tree_id,
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: now,
        last_verified_at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn native_identity_keeps_unattributed_fields_empty() {
        let tree = identity("boot", 42, "123", 501, 7, UNIX_EPOCH);
        assert_eq!(tree.interface_revision, interface_revision());
        assert_eq!(tree.schema_version, schema_version());
        assert_eq!(tree.request_id, "spawn:boot:7");
        assert_eq!(tree.scope.os, std::env::consts::OS);
        assert_eq!(tree.scope.user_identity, "501");
        assert_eq!(tree.scope.data_dir_identity, "");
        assert_eq!(tree.scope.project_id, None);
        assert_eq!(tree.reason_code, "spawn");
        assert_eq!(tree.tree_id, "process-group:boot:42:123");
        assert_eq!(tree.supervision_ref, tree.tree_id);
        assert_eq!(tree.mechanism_evidence_ref, tree.tree_id);
        assert_eq!(
            tree.supervision_mechanism,
            SupervisionMechanism::ProcessGroup
        );
        assert_eq!(tree.assignment_status, AssignmentStatus::NotApplicable);
        assert_eq!(tree.boot_identity, "boot");
        assert_eq!(tree.root_pid, 42);
        assert_eq!(tree.root_start_identity, "123");
        assert_eq!(tree.work_identity_ref, "");
        assert_eq!(tree.owner_epoch, 0);
        assert_eq!(tree.lifecycle_claim_ref, "");
        assert_eq!(tree.backend_invocation_id, "");
        assert_eq!(tree.launch_version_ref, "");
        assert_eq!(tree.created_at, UNIX_EPOCH);
        assert_eq!(tree.last_verified_at, UNIX_EPOCH);
    }
}

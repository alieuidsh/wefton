use crate::native_lease::{COLLECTION, decode_group, encode_group, group_key};
use wefton_contracts::platform_policy_records::{InstallationLease, LeasePurpose};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseResult, TreeCloseStatus,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn refusal(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: Default::default(),
    }
}

fn matches_grant(current: &InstallationLease, granted: &InstallationLease) -> bool {
    current.fencing_revision == granted.fencing_revision
        && current.owner_epoch == granted.owner_epoch
        && current.owner_identity == granted.owner_identity
        && current.scope == granted.scope
        && current.runtime_id == granted.runtime_id
        && current.install_id == granted.install_id
        && current.version_identity_ref == granted.version_identity_ref
        && current.purpose == LeasePurpose::RunUse
}

impl super::NativeUpdateService {
    pub fn release_run_use_after_tree_close(
        &self,
        granted: &InstallationLease,
        tree: &ProcessTreeIdentity,
        close: &TreeCloseResult,
    ) -> Result<bool, WeftonError> {
        release(self._state.as_ref(), granted, tree, close)
    }
}

pub(crate) fn release(
    state: &dyn wefton_state_ports::store::StatePorts,
    granted: &InstallationLease,
    tree: &ProcessTreeIdentity,
    close: &TreeCloseResult,
) -> Result<bool, WeftonError> {
    if granted.lease_id.is_empty()
        || granted.purpose != LeasePurpose::RunUse
        || tree.tree_id.is_empty()
        || tree.tree_id != close.tree_id
        || tree.scope != granted.scope
        || close.scope != granted.scope
        || tree.owner_epoch != granted.owner_epoch
        || tree.launch_version_ref != granted.version_identity_ref
        || !matches!(
            close.status,
            TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
        )
        || (close.status == TreeCloseStatus::VerifiedDead && close.verified_scopes.is_empty())
        || !close.unconfirmed_scopes.is_empty()
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "run-use tree close is unconfirmed or mismatched",
        ));
    }
    let project = granted
        .scope
        .project_id
        .as_deref()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| refusal(ErrorCode::InvalidInput, "run-use project is missing"))?;
    let key = group_key(&granted.runtime_id, &granted.install_id)?;
    let store = state.project_store(project)?;
    // A successful close of another grant in the same group advances the
    // row version. Re-read and validate the entire group on every CAS retry.
    let mut retries = 16;
    loop {
        let Some(record) = store.get(COLLECTION, &key)? else {
            return Ok(false);
        };
        if record.id != key {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "run-use lease group is invalid",
            ));
        }
        let (high, generation, mut leases) = decode_group(record.fields.clone())?;
        if leases.iter().any(|lease| {
            lease.runtime_id != granted.runtime_id
                || lease.install_id != granted.install_id
                || lease.lease_id.is_empty()
                || lease.scope != granted.scope
        }) {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "run-use lease group is invalid",
            ));
        }
        let mut matches = leases
            .iter()
            .filter(|lease| lease.lease_id == granted.lease_id);
        let Some(current) = matches.next() else {
            return Ok(false);
        };
        if matches.next().is_some() {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "run-use lease identity is ambiguous",
            ));
        }
        if !matches_grant(current, granted) {
            return Err(refusal(
                ErrorCode::StaleEpoch,
                "run-use lease identity or fence is stale",
            ));
        }
        leases.retain(|lease| lease.lease_id != granted.lease_id);
        let fields = encode_group(high, generation, &leases)?;

        let result = store.update(COLLECTION, &key, Some(record.version), &mut |row| {
            row.fields = fields.clone();
            Ok(Some(row.clone()))
        });
        match result {
            Err(error) if error.code == ErrorCode::Conflict && retries > 0 => retries -= 1,
            Err(error) => return Err(error),
            Ok(_) => return Ok(true),
        }
    }
}

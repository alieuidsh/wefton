#![allow(dead_code)]

use super::check_tree_close_linux::{TreeCloseOutcome, close_started_tree};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseResult, TreeCloseStatus,
};
use wefton_execution_ports::process::ProcessPort;

struct Pending {
    operation_id: String,
    tree: ProcessTreeIdentity,
}

#[derive(Default)]
pub(crate) struct CheckCleanup {
    pending: Mutex<Option<Pending>>,
}

impl CheckCleanup {
    pub(crate) fn reserve(&self, operation_id: &str, tree: &ProcessTreeIdentity) -> bool {
        if operation_id.is_empty() {
            return false;
        }
        let Ok(mut slot) = self.pending.try_lock() else {
            return false;
        };
        match slot.as_ref() {
            Some(existing) => {
                existing.operation_id == operation_id && same_owner(&existing.tree, tree)
            }
            None => {
                *slot = Some(Pending {
                    operation_id: operation_id.into(),
                    tree: tree.clone(),
                });
                true
            }
        }
    }

    pub(crate) fn reconcile_owned_check(
        &self,
        process: &dyn ProcessPort,
        operation_id: &str,
        tree: &ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Option<TreeCloseResult> {
        let Ok(mut slot) = self.pending.try_lock() else {
            return None;
        };
        let pending = slot.as_ref()?;
        if pending.operation_id != operation_id || !same_owner(&pending.tree, tree) {
            return None;
        }
        let result =
            match close_started_tree(process, &pending.tree, TreeCloseMode::Cancel, deadline, "") {
                TreeCloseOutcome::Closed(result)
                    if remove_sandbox_objects(&pending.tree, deadline) =>
                {
                    *slot = None;
                    return Some(*result);
                }
                _ => unconfirmed(&pending.tree, operation_id),
            };
        Some(result)
    }
}

fn same_owner(a: &ProcessTreeIdentity, b: &ProcessTreeIdentity) -> bool {
    let mut a = a.clone();
    a.last_verified_at = b.last_verified_at;
    a == *b
}

fn remove_sandbox_objects(_tree: &ProcessTreeIdentity, _deadline: &PlatformDeadline) -> bool {
    false
}

fn unconfirmed(tree: &ProcessTreeIdentity, operation_id: &str) -> TreeCloseResult {
    TreeCloseResult {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: tree.reason_code.clone(),
        status: TreeCloseStatus::CleanupUnconfirmed,
        tree_id: tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![tree.supervision_ref.clone()],
        exit_code: None,
        signal: None,
        pending_operation_id: Some(operation_id.into()),
    }
}

pub(crate) type SharedCheckCleanup = Arc<CheckCleanup>;

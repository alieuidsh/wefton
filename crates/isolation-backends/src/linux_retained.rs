#![allow(clippy::result_large_err)]
use crate::linux_bubblewrap::BubblewrapBackend;
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
};
use wefton_execution_ports::isolation_backend::RetainedBackend;
use wefton_execution_ports::process::ChildHandle;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn fail(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: reason.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

fn confirmed(tree: &ProcessTreeIdentity, result: &TreeCloseResult) -> bool {
    matches!(
        result.status,
        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
    ) && result.tree_id == tree.tree_id
        && result.scope == tree.scope
        && result.unconfirmed_scopes.is_empty()
        && (result.status == TreeCloseStatus::AlreadyGone
            || result.verified_scopes.contains(&tree.tree_id))
}

impl BubblewrapBackend {
    fn owns(&self, tree: &ProcessTreeIdentity) -> Result<bool, WeftonError> {
        let owned = self
            .launch_owned
            .as_ref()
            .ok_or_else(|| fail(ErrorCode::Unsupported, "bubblewrap_owner_unavailable"))?;
        Ok(owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|held| {
                held.tree()
                    .is_some_and(|t| t.tree_id == tree.tree_id && t.scope == tree.scope)
            }))
    }

    fn verified_stop(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        unconfirmed: &str,
    ) -> Result<TreeCloseResult, WeftonError> {
        let owned = self
            .launch_owned
            .as_ref()
            .ok_or_else(|| fail(ErrorCode::Unsupported, "bubblewrap_owner_unavailable"))?;
        let mut owned = owned.lock().unwrap_or_else(|error| error.into_inner());
        let held = owned
            .iter_mut()
            .find(|held| held.tree() == Some(tree))
            .ok_or_else(|| fail(ErrorCode::Conflict, "bubblewrap_tree_mismatch"))?;
        if let Some(result) = &held.stopped {
            return Ok(result.clone());
        }
        let result = self.cancel_tree(request, tree)?;
        if !confirmed(tree, &result) {
            return Err(fail(ErrorCode::IoError, unconfirmed));
        }
        held.stopped = Some(result.clone());
        held._guards.2.launch_ended();
        held.marks = None;
        Ok(result)
    }

    fn cancel_tree(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<TreeCloseResult, WeftonError> {
        let process = self
            .process_owner
            .as_ref()
            .ok_or_else(|| fail(ErrorCode::Unsupported, "bubblewrap_owner_unavailable"))?;
        process.close_tree(&TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: request.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree: tree.clone(),
            mode: TreeCloseMode::Cancel,
            reason: "bubblewrap_close".into(),
            deadline: request.deadline.clone(),
            cancel_ref: request.cancel_ref.clone(),
        })
    }
}

impl RetainedBackend for BubblewrapBackend {
    fn outer_bubblewrap_verified(
        &self,
        started: &wefton_contracts::platform_records::StartedTree,
    ) -> bool {
        self.launch_owned.as_ref().is_some_and(|owned| {
            owned.lock().is_ok_and(|launches| {
                launches.iter().any(|held| {
                    held.tree() == Some(&started.tree)
                        && held.outer_verified
                        && held._guards.1.nested_sandbox_off_allowed()
                        && held.stopped.is_none()
                })
            })
        })
    }

    fn stop(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        self.verified_stop(request, tree, "bubblewrap_stop_unconfirmed")
            .map(|_| ())
    }

    fn take_stdio(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        refs: &[String],
    ) -> Result<ChildHandle, WeftonError> {
        let inputs = self
            .launch_inputs
            .as_ref()
            .ok_or_else(|| fail(ErrorCode::Unsupported, "bubblewrap_owner_unavailable"))?;
        if !self.owns(tree)? {
            return Err(fail(ErrorCode::Conflict, "bubblewrap_tree_mismatch"));
        }
        inputs
            .stdio
            .take(request, tree, refs)
            .map_err(|_| fail(ErrorCode::Conflict, "bubblewrap_stdio_mismatch"))
    }

    fn close(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        let owned = self
            .launch_owned
            .as_ref()
            .ok_or_else(|| fail(ErrorCode::Unsupported, "bubblewrap_owner_unavailable"))?;
        let links = self
            .lease_links
            .as_ref()
            .ok_or_else(|| fail(ErrorCode::Unsupported, "bubblewrap_owner_unavailable"))?;
        let result = self.verified_stop(request, tree, "bubblewrap_close_unconfirmed")?;
        if let Some(inputs) = &self.launch_inputs {
            let _ = inputs.stdio.release(request, tree);
        }
        if !links.release(tree, &result) {
            return Err(fail(
                ErrorCode::IoError,
                "bubblewrap_lease_release_unconfirmed",
            ));
        }
        owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|held| {
                held.tree()
                    .is_none_or(|t| t.tree_id != tree.tree_id || t.scope != tree.scope)
            });
        Ok(())
    }
}

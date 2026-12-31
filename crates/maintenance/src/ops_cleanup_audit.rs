use super::*;
pub(super) fn defer_until_reconciled(
    state: &dyn StatePorts,
    process: &dyn ProcessPort,
    request: &RemovalRequest,
    item: &LeftoverItem,
    reason: Option<&CleanupSkipReason>,
) -> Result<Option<CleanupIntent>, WeftonError> {
    if let Some(reason) = reason {
        let data = BTreeMap::from([("reason".into(), JsonValue::String(skip_text(reason).into()))]);
        audit_cleanup(state, request, item, "cleanup.deferred", data)?;
        return Ok(None);
    }
    let path = item.path.as_deref().ok_or_else(|| {
        cleanup_error(
            ErrorCode::InvalidInput,
            "cleanup path missing",
            "invalid_path",
        )
    })?;
    let (identity, head) = match item.kind {
        LeftoverKind::State => {
            let boundary = open_boundary(state, &request.data_dir)?;
            let relative = path.strip_prefix(&request.data_dir).map_err(|_| {
                cleanup_error(
                    ErrorCode::Forbidden,
                    "cleanup outside data dir",
                    "outside_data_dir",
                )
            })?;
            let identity = boundary.stat(relative)?.ok_or_else(|| {
                cleanup_error(ErrorCode::NotFound, "cleanup path missing", "not_found")
            })?;
            boundary.close()?;
            (identity, None)
        }
        LeftoverKind::Worktree => {
            let pinned = state.filesystem().checked_path(path, false)?;
            let identity = pinned.identity().ok_or_else(|| {
                cleanup_error(ErrorCode::NotFound, "cleanup path missing", "not_found")
            })?;
            pinned.check()?;
            let root = state.filesystem().real_path(Path::new("."))?;
            let whose = crate::ops_cleanup::whose_for_leftover(path, item.repo.as_deref());
            let head = git_output_at(process, &root, path, &["rev-parse", "HEAD"], &whose)?;
            if head.trim().is_empty() {
                return Err(cleanup_error(
                    ErrorCode::IoError,
                    "worktree HEAD unavailable",
                    "git_failed",
                ));
            }
            pinned.close()?;
            (identity, Some(head.trim().to_string()))
        }
        _ => {
            return Err(cleanup_error(
                ErrorCode::Unsupported,
                "cleanup kind unavailable",
                "unsupported",
            ));
        }
    };
    let data = BTreeMap::from([
        (
            "device".into(),
            JsonValue::String(identity.device.to_string()),
        ),
        (
            "inode".into(),
            JsonValue::String(identity.inode.to_string()),
        ),
        (
            "birthTime".into(),
            JsonValue::String(format!("{:?}", identity.birth_time)),
        ),
        (
            "head".into(),
            head.clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
    ]);
    audit_cleanup(state, request, item, "cleanup.intent", data)?;
    Ok(Some(CleanupIntent { identity, head }))
}

pub(super) fn audit_cleanup(
    state: &dyn StatePorts,
    request: &RemovalRequest,
    item: &LeftoverItem,
    action: &str,
    mut data: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    data.insert(
        "agentId".into(),
        item.agent_id
            .clone()
            .map(JsonValue::String)
            .unwrap_or(JsonValue::Null),
    );
    if action != "cleanup.deferred" {
        let path = item.path.as_deref().ok_or_else(|| {
            cleanup_error(
                ErrorCode::InvalidInput,
                "cleanup path missing",
                "invalid_path",
            )
        })?;
        data.insert(
            "path".into(),
            JsonValue::String(path_text(path)?.to_string()),
        );
        data.insert(
            "kind".into(),
            JsonValue::String(
                match item.kind {
                    LeftoverKind::State => "state",
                    LeftoverKind::Worktree => "worktree",
                    LeftoverKind::Volume => "volume",
                    LeftoverKind::Container => "container",
                }
                .into(),
            ),
        );
    }
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        action,
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

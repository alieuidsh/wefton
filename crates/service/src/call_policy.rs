#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallPolicy {
    pub id: String,
    pub policy: wefton_policy_rules::perm_preset::EffectivePermissionPolicy,
}

#[derive(Clone)]
pub struct CallPolicyRegistry {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _policies: std::collections::BTreeMap<String, crate::call_policy::CallPolicy>,
    _order: std::collections::VecDeque<String>,
}

pub fn call_policy_registry(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::call_policy::CallPolicyRegistry {
    CallPolicyRegistry {
        _state,
        _policies: std::collections::BTreeMap::new(),
        _order: std::collections::VecDeque::new(),
    }
}

pub fn resolve_call_policy(
    _registry: &mut crate::call_policy::CallPolicyRegistry,
    _effective: &wefton_policy_rules::perm_preset::EffectivePermissionPolicy,
) -> Result<crate::call_policy::CallPolicy, wefton_foundation::core_error::WeftonError> {
    let id = wefton_foundation::core_ids::new_id("policy")?;
    let policy = CallPolicy {
        id: wefton_foundation::core_ids::opaque_id_text(&id).to_string(),
        policy: _effective.clone(),
    };
    if _registry._policies.len() >= 500
        && let Some(oldest) = _registry._order.pop_front()
    {
        _registry._policies.remove(&oldest);
    }
    _registry._order.push_back(policy.id.clone());
    _registry
        ._policies
        .insert(policy.id.clone(), policy.clone());
    Ok(policy)
}

pub fn lookup_call_policy(
    _registry: &crate::call_policy::CallPolicyRegistry,
    _policy_id: &str,
) -> Result<Option<crate::call_policy::CallPolicy>, wefton_foundation::core_error::WeftonError> {
    Ok(_registry._policies.get(_policy_id).cloned())
}

pub fn call_policy_record_name(_policy_id: &str) -> String {
    format!("call-policy-{_policy_id}.json")
}

pub fn write_call_policy_record(
    _registry: &crate::call_policy::CallPolicyRegistry,
    _policy: &crate::call_policy::CallPolicy,
    _check_log_dir: &std::path::Path,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    let fs = _registry._state.filesystem();
    let pinned = fs.checked_path(_check_log_dir, false)?;
    let identity = pinned.identity().ok_or_else(not_supported)?;
    let boundary = fs.acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
        registered_source: _check_log_dir.to_path_buf(),
        authorized_identity: identity,
    })?;
    let name = call_policy_record_name(&_policy.id);
    use wefton_contracts::platform_policy_records::NetworkMode;
    use wefton_policy_rules::perm_preset::{ApprovalMode, CallAccess, PermissionPresetName};
    let preset = match _policy.policy.preset_name {
        PermissionPresetName::ReadOnly => "read-only",
        PermissionPresetName::WorkspaceWrite => "workspace-write",
        PermissionPresetName::AllowlistWrite => "allowlist-write",
        PermissionPresetName::FullAccess => "full-access",
        PermissionPresetName::Custom => "custom",
    };
    let network = match _policy.policy.network {
        Some(NetworkMode::Full) => "\"full\"",
        Some(NetworkMode::None) => "\"none\"",
        Some(NetworkMode::Allowlist) => "\"allowlist\"",
        None => "null",
    };
    let approval = match _policy.policy.approval {
        ApprovalMode::Ask => "ask",
        ApprovalMode::Never => "never",
    };
    let access = match _policy.policy.call_access {
        CallAccess::ReadOnly => "read-only",
        CallAccess::WorkspaceWrite => "workspace-write",
        CallAccess::FullAccess => "full-access",
    };
    let record = format!(
        "{{\"policyId\":{},\"presetName\":\"{preset}\",\"network\":{network},\"approval\":\"{approval}\",\"access\":\"{access}\",\"stored\":{}}}\n",
        json_string(&_policy.id),
        _policy.policy.stored,
    );
    boundary.create_file(std::path::Path::new(&name), record.as_bytes(), 0o600)?;
    boundary.close()?;
    pinned.close()?;
    Ok(_check_log_dir.join(name))
}

pub fn check_log_head_line(_policy: &crate::call_policy::CallPolicy) -> String {
    let access = match _policy.policy.call_access {
        wefton_policy_rules::perm_preset::CallAccess::ReadOnly => "read-only",
        wefton_policy_rules::perm_preset::CallAccess::WorkspaceWrite => "workspace-write",
        wefton_policy_rules::perm_preset::CallAccess::FullAccess => "full-access",
    };
    format!("{} {access}", _policy.id)
}

pub fn enforce_call_path(
    _policy: &crate::call_policy::CallPolicy,
    _path: &std::path::Path,
    _write: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    wefton_policy_rules::perm_preset::assert_launch_permitted(&_policy.policy, _write)
}

pub struct PolicyDecisions {
    _approvals: crate::approval_store::ApprovalStore,
    _writer: crate::guarded_write::GuardedWriter,
    _calls: crate::call_policy::CallPolicyRegistry,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

pub fn policy_decisions(
    _approvals: crate::approval_store::ApprovalStore,
    _writer: crate::guarded_write::GuardedWriter,
    _calls: crate::call_policy::CallPolicyRegistry,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::call_policy::PolicyDecisions {
    PolicyDecisions {
        _approvals,
        _writer,
        _calls,
        _clock,
    }
}

impl wefton_feature_ports::policy::PolicyService for PolicyDecisions {
    fn approval(
        &self,
        _action: &str,
    ) -> Result<
        wefton_feature_ports::policy::ApprovalDecision,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(not_supported())
    }
    fn guard(
        &self,
        _action: &str,
    ) -> Result<
        wefton_feature_ports::policy::GuardDecision,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(not_supported())
    }
    fn presets(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::policy::PolicyPreset>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(not_supported())
    }
    fn call_policy(
        &self,
        _preset_id: &str,
    ) -> Result<
        wefton_feature_ports::policy::PolicyPreset,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(not_supported())
    }
    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let request = crate::approval_store::ApprovalRequest {
            project_id: _project_id.to_string(),
            actor: _actor.to_string(),
            action: _action.to_string(),
            scope: _scope.map(str::to_string),
            rationale: _rationale.to_string(),
            now: self._clock.now(),
            expires_in_ms: _expires_in_ms,
        };
        crate::approval_store::request_approval(&self._approvals, &request).map(approval_json)
    }
    fn list_approvals(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::approval_store::list_approvals(&self._approvals, _project_id)
            .map(|records| records.into_iter().map(approval_json).collect())
    }
    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_policy_rules::approval_rules::ApprovalStatus;
        let decision = match _decision {
            "approved" | "APPROVED" => ApprovalStatus::Approved,
            "denied" | "DENIED" => ApprovalStatus::Denied,
            _ => {
                return Err(wefton_foundation::core_error::wefton_error(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "invalid approval decision",
                    &std::collections::BTreeMap::new(),
                    &wefton_foundation::redact::held_value_registry(),
                ));
            }
        };
        crate::approval_store::decide_approval(
            &self._approvals,
            _approval_id,
            _principal,
            decision,
            self._clock.now(),
        )
        .map(approval_json)
    }
    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(not_supported())
    }
}

fn not_supported() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "not supported",
        &std::collections::BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::compose::{BoundService, bind_service};
    let approvals =
        crate::approval_store::approval_store(_state.state.clone(), _state.held.clone());
    let writer = crate::guarded_write::guarded_writer(
        _state.state.clone(),
        crate::guarded_write::guard_registry(),
        _state.held.clone(),
    );
    let calls = call_policy_registry(_state.state.clone());
    let policy = policy_decisions(approvals, writer, calls, _execution.clock.clone());
    let agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService> = _services.clone();
    let core =
        crate::intake_core::intake_core(_state.state.clone(), agents.clone(), _state.held.clone());
    let clock = _execution.clock.clone();
    let intake = crate::intake_mcp::intake_mcp(core, std::sync::Arc::new(move || clock.now()));
    let catalog = crate::mcp_catalog::mcp_catalog(intake, agents, _state.token_issuer.clone());
    bind_service(_services, BoundService::Policy(std::sync::Arc::new(policy)))?;
    bind_service(
        _services,
        BoundService::Intake(std::sync::Arc::new(catalog)),
    )
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('\"');
    out
}

fn approval_json(
    record: wefton_policy_rules::approval_rules::ApprovalRecord,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_policy_rules::approval_rules::ApprovalStatus;
    let optional = |value: Option<String>| value.map_or(JsonValue::Null, JsonValue::String);
    let time = |value: std::time::SystemTime| {
        let millis = match value.duration_since(std::time::UNIX_EPOCH) {
            Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
            Err(error) => -i64::try_from(error.duration().as_millis()).unwrap_or(i64::MAX),
        };
        JsonValue::Number(JsonNumber::from_i64(millis))
    };
    let status = match record.decision {
        ApprovalStatus::Pending => "PENDING",
        ApprovalStatus::Approved => "APPROVED",
        ApprovalStatus::Denied => "DENIED",
        ApprovalStatus::Expired => "EXPIRED",
        ApprovalStatus::Revoked => "REVOKED",
    };
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("id".to_string(), JsonValue::String(record.id));
    fields.insert(
        "projectId".to_string(),
        JsonValue::String(record.project_id),
    );
    fields.insert(
        "requestedBy".to_string(),
        JsonValue::String(record.requested_by),
    );
    fields.insert("action".to_string(), JsonValue::String(record.action));
    fields.insert("scope".to_string(), optional(record.scope));
    fields.insert("rationale".to_string(), JsonValue::String(record.rationale));
    fields.insert(
        "requiresHuman".to_string(),
        JsonValue::Bool(record.requires_human),
    );
    fields.insert(
        "decision".to_string(),
        JsonValue::String(status.to_string()),
    );
    fields.insert("decidedBy".to_string(), optional(record.decided_by));
    fields.insert(
        "decidedAt".to_string(),
        record.decided_at.map_or(JsonValue::Null, time),
    );
    fields.insert("createdAt".to_string(), time(record.created_at));
    fields.insert("expiresAt".to_string(), time(record.expires_at));
    fields.insert(
        "consumedAt".to_string(),
        record.consumed_at.map_or(JsonValue::Null, time),
    );
    fields.insert("revokedBy".to_string(), optional(record.revoked_by));
    fields.insert(
        "revokedAt".to_string(),
        record.revoked_at.map_or(JsonValue::Null, time),
    );
    JsonValue::Object(fields)
}

pub trait FinalDenyGuard: Send + Sync {
    fn evaluate(
        &self,
        _context: &wefton_policy_rules::final_deny::FinalDenyContext,
    ) -> Result<
        wefton_policy_rules::final_deny::GuardDecision,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub struct GuardRegistry {
    _guards: Vec<Box<dyn crate::guarded_write::FinalDenyGuard>>,
}

pub fn guard_registry() -> crate::guarded_write::GuardRegistry {
    GuardRegistry {
        _guards: Vec::new(),
    }
}

pub fn register_guard(
    _registry: &mut crate::guarded_write::GuardRegistry,
    _guard: Box<dyn crate::guarded_write::FinalDenyGuard>,
) {
    _registry._guards.push(_guard);
}

pub struct GuardedWriter {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _guards: crate::guarded_write::GuardRegistry,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
}

pub fn guarded_writer(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _guards: crate::guarded_write::GuardRegistry,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
) -> crate::guarded_write::GuardedWriter {
    GuardedWriter {
        _state,
        _guards,
        _held,
    }
}

pub fn recheck_refusal(
    _writer: &crate::guarded_write::GuardedWriter,
    _context: &wefton_policy_rules::final_deny::FinalDenyContext,
) -> Result<
    wefton_policy_rules::final_deny::FinalDenyEvaluation,
    wefton_foundation::core_error::WeftonError,
> {
    let decisions = guard_decisions(_writer, _context);
    Ok(wefton_policy_rules::final_deny::evaluate_final_deny(
        _context, &decisions,
    ))
}

fn guard_decisions(
    writer: &GuardedWriter,
    context: &wefton_policy_rules::final_deny::FinalDenyContext,
) -> Vec<wefton_policy_rules::final_deny::GuardDecision> {
    writer
        ._guards
        ._guards
        .iter()
        .map(|guard| {
            guard
                .evaluate(context)
                .unwrap_or(wefton_policy_rules::final_deny::GuardDecision { outcome: None })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChangeAudit {
    pub project_id: String,
    pub actor: String,
    pub agent_id: String,
    pub approval_id: Option<String>,
    pub paths: Vec<String>,
    pub reason: Option<String>,
}

pub fn guarded_write(
    _writer: &crate::guarded_write::GuardedWriter,
    _context: &wefton_policy_rules::final_deny::FinalDenyContext,
    _audit: &crate::guarded_write::FileChangeAudit,
    _entry: &mut dyn wefton_state_ports::filesystem::OwnedEntry,
    _bytes: &[u8],
    _permissions: u32,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonValue, wefton_error};

    let decisions = guard_decisions(_writer, _context);
    let guard_result =
        wefton_policy_rules::final_deny::evaluate_file_write_guard(_context, &decisions);
    if guard_result.is_ok() {
        _entry.write(_bytes, _permissions)?;
    }
    let audit_result = (|| {
        let optional = |value: &Option<String>| match value {
            Some(value) => JsonValue::String(value.clone()),
            None => JsonValue::Null,
        };
        let mut data = std::collections::BTreeMap::new();
        data.insert(
            "projectId".to_string(),
            JsonValue::String(_audit.project_id.clone()),
        );
        data.insert(
            "agentId".to_string(),
            JsonValue::String(_audit.agent_id.clone()),
        );
        data.insert("approvalId".to_string(), optional(&_audit.approval_id));
        data.insert(
            "paths".to_string(),
            JsonValue::Array(
                _audit
                    .paths
                    .iter()
                    .cloned()
                    .map(JsonValue::String)
                    .collect(),
            ),
        );
        data.insert("reason".to_string(), optional(&_audit.reason));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            &_audit.actor,
            "session.write_outside_change",
            &JsonValue::String(format!("project:{}", _audit.project_id)),
            &JsonValue::Null,
            &JsonValue::Object(data),
            &_writer._held,
        )?;
        _writer
            ._state
            .audit()
            .append(&event, &mut |_| {})
            .map_err(|error| {
                wefton_error(error.code, &error.message, &error.details, &_writer._held)
            })?;
        Ok(())
    })();
    guard_result?;
    audit_result
}

use crate::n01_commands::imp::{agents_of, inputs_of, io_failure, with_services};
use std::io::Write;
use std::time::UNIX_EPOCH;
use wefton_cli::cli_output::ExitCode;
use wefton_contracts::stall_zero::{PendingConsumptionV1, ResultDisposition};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::stall_zero::ResultConsumptionPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{Principal, parse_principal};
use wefton_state_ports::stall_zero::{CONSUMPTION, decode, replace, stall_error};
use wefton_state_ports::store::StorePort;

fn result_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let mut error = stall_error(code, message);
    error
        .details
        .insert("reason".into(), JsonValue::String(reason.into()));
    error
}

fn missing_result_message(result_id: &str, project: &str) -> String {
    format!(
        "result {result_id} not found in project {project} / 在專案 {project} 中找不到結果 {result_id}"
    )
}

type Ack = fn(
    &GlobalContext,
    &str,
    &str,
    &str,
    ResultDisposition,
    &str,
    &mut dyn Write,
) -> Result<ExitCode, WeftonError>;
pub(super) const ACK: Option<Ack> = Some(ack);

struct Consumption<'a> {
    project: &'a str,
    owner: Option<String>,
    store: &'a dyn StorePort,
    agents: &'a dyn AgentService,
    clock: &'a dyn ClockPort,
}

impl Consumption<'_> {
    fn authorize(&self, principal: &str) -> Result<(), WeftonError> {
        let denied = || {
            result_error(
                ErrorCode::Forbidden,
                "result acknowledgement requires the current leader or owner / 結果確認需要目前的領導者或擁有者",
                "result_ack_forbidden",
            )
        };
        if principal.chars().any(char::is_control) {
            return Err(denied());
        }
        match parse_principal(principal) {
            Principal::Human(_) if self.owner.as_deref() == Some(principal) => Ok(()),
            Principal::Agent(id)
                if self.agents.current_leader(self.project)?.as_deref() == Some(&id) =>
            {
                let JsonValue::Object(agent) = self.agents.get_agent(&id)? else {
                    return Err(denied());
                };
                let text = |key: &str| match agent.get(key) {
                    Some(JsonValue::String(value)) => Some(value.as_str()),
                    _ => None,
                };
                if text("projectId") == Some(self.project)
                    && text("role") == Some("leader")
                    && matches!(text("status"), Some("IDLE" | "BUSY"))
                    && matches!(agent.get("retiredAt"), None | Some(JsonValue::Null))
                    && matches!(agent.get("revoked"), None | Some(JsonValue::Bool(false)))
                {
                    Ok(())
                } else {
                    Err(denied())
                }
            }
            _ => Err(denied()),
        }
    }
}

impl ResultConsumptionPort for Consumption<'_> {
    fn ack_result(
        &self,
        project: &str,
        principal: &str,
        result_id: &str,
        disposition: ResultDisposition,
        reason: &str,
    ) -> Result<(), WeftonError> {
        let reason = reason.trim();
        if self.project != project
            || result_id.is_empty()
            || reason.is_empty()
            || !matches!(
                disposition,
                ResultDisposition::Reviewed | ResultDisposition::Deferred
            )
        {
            return Err(result_error(
                ErrorCode::InvalidInput,
                "invalid result acknowledgement / 結果確認無效",
                "result_ack_invalid",
            ));
        }
        let missing = || {
            result_error(
                ErrorCode::NotFound,
                &missing_result_message(result_id, project),
                "result_not_found",
            )
        };
        for _ in 0..8 {
            self.authorize(principal)?;
            let stored = self
                .store
                .get(CONSUMPTION, result_id)?
                .ok_or_else(missing)?;
            let mut result: PendingConsumptionV1 = decode(&stored)?;
            if result.project != project || result.result_id != result_id {
                return Err(missing());
            }
            if result.disposition == Some(disposition)
                && result.actor.as_deref() == Some(principal)
                && result.reason.as_deref() == Some(reason)
            {
                return Ok(());
            }
            if !matches!(result.disposition, None | Some(ResultDisposition::Deferred)) {
                return Err(result_error(
                    ErrorCode::Conflict,
                    "result already has a final disposition. Check wefton scorecard --project <id> / 結果已有最終處置",
                    "result_already_final",
                ));
            }
            let decided_at = self
                .clock
                .now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
                .ok_or_else(|| {
                    result_error(
                        ErrorCode::IntegrityFailure,
                        "invalid result clock / 結果時鐘無效",
                        "result_clock_invalid",
                    )
                })?;
            result.disposition = Some(disposition);
            result.actor = Some(principal.into());
            result.decided_at = Some(decided_at);
            result.reason = Some(reason.into());
            match self
                .store
                .commit_batch(&[replace(CONSUMPTION, &stored, &result)?])
            {
                Ok(_) => return Ok(()),
                Err(error) if error.code == ErrorCode::Conflict => {}
                Err(error) => return Err(error),
            }
        }
        Err(result_error(
            ErrorCode::Conflict,
            "result acknowledgement contended / 結果確認發生衝突",
            "result_ack_contended",
        ))
    }
}

fn ack(
    context: &GlobalContext,
    project: &str,
    principal: &str,
    id: &str,
    disposition: ResultDisposition,
    reason: &str,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    with_services(context, Some(project), |set, handles| {
        let (state, execution) = inputs_of(set)?;
        let agents = agents_of(handles)?;
        Consumption {
            project,
            owner: handles.project_owner(project)?,
            store: state.state.project_store(project)?,
            agents: agents.as_ref(),
            clock: execution.clock.as_ref(),
        }
        .ack_result(project, principal, id, disposition, reason)
    })?;
    let safe_id: String = id
        .chars()
        .take(128)
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_:".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    writeln!(
        out,
        "result_acknowledged: Result {safe_id} acknowledged. / 結果已確認。"
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_result_names_its_id_and_project() {
        let message = missing_result_message("result_1", "proj_1");
        assert!(
            message.contains("result result_1 not found in project proj_1"),
            "{message}"
        );
        assert!(!message.is_ascii(), "{message}");
    }
}

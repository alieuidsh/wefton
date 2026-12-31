use super::resource_broker::wire;
use std::io::Write;
use std::time::{Duration, Instant};
use wefton_cli::cli_output::ExitCode;
use wefton_contracts::stall_zero::ResourceKind;
use wefton_execution_ports::resource_grant::{
    BROKER_SOCKET, BrokerCallV1, BrokerOperation, BrokerOutcomeV1, GRANT_DECISION_MAX_MS,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type Require = fn(ResourceKind, Option<&str>, &mut dyn Write) -> Result<ExitCode, WeftonError>;
pub(crate) const REQUIRE: Option<Require> = Some(require);

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Windows build is not available for this turn / 此回合無法使用 Windows 建置"
            .into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn require(
    resource: ResourceKind,
    action: Option<&str>,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if action.is_some_and(|code| !wire::label(code)) {
        return Err(crate::context_defaults::usage_error(
            "invalid Windows build action / Windows 建置動作無效",
        ));
    }
    let unavailable = || refused("windows_grant_unavailable");
    let nonce = wefton_foundation::core_ids::new_id("call")?;
    let call = BrokerCallV1 {
        nonce: wefton_foundation::core_ids::opaque_id_text(&nonce).into(),
        operation: if action.is_some() {
            BrokerOperation::Consume
        } else {
            BrokerOperation::Require
        },
        resource,
        action: action.map(str::to_owned),
    };
    let mut socket = wire::connect(BROKER_SOCKET).map_err(|_| unavailable())?;
    let deadline = Instant::now() + Duration::from_millis(GRANT_DECISION_MAX_MS);
    wire::write(&mut socket, &wire::call(&call), deadline).map_err(|_| unavailable())?;
    let frame = wire::read(&mut socket, deadline).map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut {
            refused("windows_grant_timeout")
        } else {
            unavailable()
        }
    })?;
    let reply = wire::decode_reply(&frame, &call).ok_or_else(unavailable)?;
    match reply.outcome {
        BrokerOutcomeV1::Available => writeln!(
            out,
            "Windows build grant available. / Windows 建置授權可用。"
        ),
        BrokerOutcomeV1::Started { job_ref } => writeln!(
            out,
            "Windows build started {job_ref}. / 已啟動 Windows 建置 {job_ref}。"
        ),
        BrokerOutcomeV1::Refused(refusal) => return Err(refused(&refusal.code)),
    }
    .map_err(|_| unavailable())?;
    Ok(ExitCode::Success)
}

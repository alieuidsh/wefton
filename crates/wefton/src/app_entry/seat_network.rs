//! Which network a seat gets, and why: the one place that decides it.
//!
//! The project names the network. `none` is offline for every seat. A full network is shared
//! with the host, so it goes only to a program somebody can answer for: a vendor's, verified
//! against the signed list, or a community program that a person confirmed, bound to that
//! program's hash and version by its admission record.

use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::runtime_list::community::{
    CommunityAdmissionRecord, confirmation_outdated, network_confirmed,
};
use wefton_contracts::runtime_list::resolve::AdmissionKind;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

/// What is known about the program of a seat.
pub(crate) enum Evidence<'a> {
    /// A vendor's runtime id: whether its admission can be verified.
    Vendor { verifiable: bool },
    /// A community runtime whose record matches the program as it is now.
    Community(&'a CommunityAdmissionRecord),
    /// A community runtime with no record that matches the program as it is now.
    CommunityUnmatched { reason: &'static str },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SeatNetwork {
    pub mode: NetworkMode,
    pub why: &'static str,
}

/// The decision. `Err` carries why the seat may not have what the project names.
pub(crate) fn decide(
    project: NetworkMode,
    evidence: &Evidence<'_>,
) -> Result<SeatNetwork, &'static str> {
    let given = |why| {
        Ok(SeatNetwork {
            mode: project.clone(),
            why,
        })
    };
    if project != NetworkMode::Full {
        return given("project_setting");
    }
    match evidence {
        Evidence::Vendor { verifiable: true } => given("vendor_verified"),
        Evidence::Vendor { verifiable: false } => Err("vendor_unverified"),
        Evidence::Community(record) if network_confirmed(record) => given("community_confirmed"),
        Evidence::Community(record) if confirmation_outdated(record) => {
            Err("community_confirmation_outdated")
        }
        Evidence::Community(_) => Err("community_not_confirmed"),
        Evidence::CommunityUnmatched { reason } => Err(reason),
    }
}

fn refused(runtime: &str, why: &str) -> WeftonError {
    let (en, zh) = if runtime.starts_with("unverified.") {
        if why == "community_confirmation_outdated" {
            // An earlier confirmation stays good for what it covered; only the full network
            // asks for the new one, with one sentence saying why.
            (
                format!(
                    "The community confirmation changed: it now also names what the full network reaches (loopback servers and abstract-socket services), so {runtime} needs a person's confirmation as it is now; run `wefton runtime community add --manifest <file> --runtime-binary <program> --pin-sha256 <hash> --accept-unverified --actor human:<name>`"
                ),
                format!(
                    "社群確認內容已變更：現在還會說明完整網路可連上什麼（loopback 伺服器與抽象 socket 服務），所以需要本人重新確認目前這個版本的 {runtime}；請執行上述指令"
                ),
            )
        } else {
            (
                format!(
                    "Full network needs a person's confirmation of {runtime} as it is now ({why}); run `wefton runtime community add --manifest <file> --runtime-binary <program> --pin-sha256 <hash> --accept-unverified --actor human:<name>`"
                ),
                format!("完整網路需要本人確認目前這個版本的 {runtime}；請執行上述指令"),
            )
        }
    } else {
        let setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
            .flag("runtime", runtime)
            .to_string();
        (
            format!(
                "Full network needs a vendor-verified runtime, and {runtime} is not verified; run `{setup}`"
            ),
            format!("完整網路需要供應商已驗證的執行階段，{runtime} 尚未通過驗證；請執行 `{setup}`"),
        )
    };
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: format!("{en} / {zh}"),
        details: [
            (
                "reason".into(),
                JsonValue::String("full_network_unverified".into()),
            ),
            ("why".into(), JsonValue::String(why.into())),
        ]
        .into(),
    }
}

/// The network of a seat of `runtime` in a project that names `project`, from what the data
/// folder records now.
pub(crate) fn of_seat(
    state: &dyn StatePorts,
    scope: &PlatformScope,
    runtime: &str,
    project: NetworkMode,
) -> Result<SeatNetwork, WeftonError> {
    let inputs = super::runtime_fetch::RuntimeListInputs::production(std::sync::Arc::new(
        super::runtime_fetch::NoFetch,
    ));
    let now = std::time::SystemTime::now();
    let data = &scope.data_dir_identity;
    let decided = if project != NetworkMode::Full {
        // No evidence is needed to give less than the host's network.
        decide(project, &Evidence::Vendor { verifiable: false })
    } else if runtime.starts_with("unverified.") {
        match super::runtime_launch::community_launch(state, data, &inputs, runtime, now) {
            Ok(plan) => decide(project, &Evidence::Community(&plan.record)),
            Err(refusal) => decide(
                project,
                &Evidence::CommunityUnmatched {
                    reason: refusal.reason,
                },
            ),
        }
    } else {
        let verifiable = super::runtime_launch::resolve_admitted(
            state, data, &inputs, runtime, now,
        )
        .is_ok_and(|admitted| {
            admitted.admission != AdmissionKind::LocalVerified || admitted.evidence_verifiable
        });
        decide(project, &Evidence::Vendor { verifiable })
    };
    decided.map_err(|why| refused(runtime, why))
}

#[cfg(test)]
#[path = "seat_network_tests.rs"]
mod tests;

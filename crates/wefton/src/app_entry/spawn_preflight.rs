//! O02 for `agent spawn`: every launch condition is probed read-only before
//! the first state change, so one refusal lists all blockers (see
//! `wefton_session_rules::launch_conditions`).
use super::dispatch_choice::{self, ChoiceInputs, Explicit};
use super::flag_pairs::{agent_pairs, take_switch};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_session_rules::launch_conditions::{
    Condition, ProbeOutcome, refuse_unless_clear_outcomes,
};
use wefton_state_ports::store::StatePorts;

/// Read-only form of spawn's own model check: runtime, role, model, effort.
pub(crate) type ModelCheck<'a> =
    dyn Fn(&str, &str, Option<&str>, Option<&str>) -> Result<(), WeftonError> + 'a;

pub(super) fn reason(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

/// Same shape the normal parser produces, so a flag typo reads identically
/// whether it is caught here or later.
fn usage(message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: Default::default(),
    }
}

pub(crate) fn check(
    argv: &[String],
    context: &GlobalContext,
    state: &dyn StatePorts,
    agents: &dyn AgentService,
    choice: Result<ChoiceInputs, WeftonError>,
    model_check: &ModelCheck,
) -> Result<(), WeftonError> {
    let (seat, argv) = take_switch(argv, "--seat");
    let pairs = agent_pairs(
        &argv,
        |name| flags::find(flags::AGENT_SPAWN, name).is_some(),
        usage,
    )?;
    let get = |name: &str| {
        pairs
            .iter()
            .find(|(seen, _)| seen == name)
            .map(|(_, value)| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let project = get("project").or_else(|| context.project.clone());
    let actor = get("actor").or_else(|| context.actor.clone());
    let role = get("role").unwrap_or_else(|| "worker".into());
    // A reviewer or leader needs no task title (see n01_agent::parse_inputs),
    // and a leader defaults its name to "leader", so their conditions are
    // probed too; other roles without a title or name are a usage error owned
    // by the normal parser.
    let title_ok = seat || get("task-title").is_some() || role == "reviewer" || role == "leader";
    let name_ok = get("name").is_some() || role == "leader";
    let (Some(project), Some(actor)) = (project, actor) else {
        return Ok(());
    };
    if !title_ok || !name_ok {
        return Ok(());
    }
    let check_first_turn = || {
        // The Linux ledger binds the message to its own dispatch id.
        let ledger = cfg!(target_os = "linux") && super::constructors::dispatch_work_enabled();
        if !ledger
            && !seat
            && role != "reviewer"
            && get("task-text").is_some()
            && let Some(id) = get("request-id")
        {
            let actor = crate::n01_commands::review_support::canonical_actor(
                agents,
                &actor,
                Some(&project),
            );
            wefton_agents::agent_dispatch::check_first_turn_request(
                state.project_store(&project)?,
                agents,
                &project,
                &actor,
                &id,
            )?;
        }
        Ok(())
    };
    let runtime =
        get("runtime").map(|id| wefton_contracts::runtime_list::aliases::canonical_runtime_id(&id));
    if let Some(id) = runtime.as_deref() {
        let consent = super::paid_models::stored_consent(&context.data_dir);
        super::paid_models::require(consent, &context.data_dir, &project, id)?;
    }
    let mut results: Vec<(Condition, ProbeOutcome)> = Vec::new();

    let in_scope = (|| {
        if let Some(root) = get("data-dir")
            && std::path::Path::new(&root) != context.data_dir
        {
            return Err(reason(
                ErrorCode::InvalidInput,
                "data_dir_mismatch",
                "--data-dir differs from the selected data root",
            ));
        }
        state
            .store()
            .get("projects", &project)?
            .ok_or_else(|| reason(ErrorCode::NotFound, "project_not_found", "unknown project"))
    })();

    // The leader is the person's own agent (or the person at the keyboard):
    // wefton starts no program for its seat, so no runtime, model, login or
    // endpoint check applies to it. When an explicit --runtime is passed
    // without --seat, admission/evidence checks still run while launch_answer
    // never refuses a leader on the role table.
    if role == "leader" && (seat || runtime.is_none()) {
        let policy = match &in_scope {
            Ok(row) => policy_present(row),
            Err(_) => Ok(()),
        };
        results.push((Condition::RuntimeAdmitted, ProbeOutcome::Pass));
        results.push((Condition::ModelAndEffort, ProbeOutcome::Pass));
        results.push((Condition::ScopeInDataRoot, in_scope.map(|_| ()).into()));
        results.push((Condition::PolicyPresent, policy.into()));
        results.push((Condition::LoginApproved, ProbeOutcome::Pass));
        results.push((Condition::EndpointsVerified, ProbeOutcome::NotApplicable));
        results.push((
            Condition::SenderResolved,
            sender(agents, &actor, &project).into(),
        ));
        refuse_unless_clear_outcomes(results)?;
        return check_first_turn();
    }

    let chosen = match &choice {
        Ok(inputs) => {
            // Setup can admit a shipped or locally registered runtime.
            // For unknown IDs, keep dispatch's model lookup refusal.
            // A successful choice must still be READY below.
            if let Some(runtime) = runtime.as_deref()
                && !inputs.ready.iter().any(|id| id == runtime)
                && (super::host_probe::shipped_manifest(runtime, None).is_ok()
                    || wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())?
                        .iter()
                        .any(|entry| entry.id == runtime))
            {
                Err(reason(
                    ErrorCode::PluginNotReady,
                    "runtime_not_ready",
                    "the runtime is not READY in this data directory",
                ))
            } else {
                dispatch_choice::choose(
                    inputs,
                    &role,
                    Explicit {
                        runtime: runtime.as_deref(),
                        model: get("model").as_deref(),
                        effort: get("effort").as_deref(),
                    },
                    get("author-runtime").as_deref(),
                    wefton_cli::ui_text::lang(),
                )
                .map_err(|refused| {
                    // What the list refuses keeps spawn's wording (the
                    // closest catalog id, the valid efforts). A refusal
                    // the list did not give is not second-guessed: the
                    // role gate, for one, refuses before any model check.
                    if !is_model_fault(&refused) {
                        return refused;
                    }
                    if let (Some(runtime), Some(model)) = (runtime.as_deref(), get("model"))
                        && let Err(second) =
                            model_check(runtime, &role, Some(&model), get("effort").as_deref())
                    {
                        // A manifest verdict names its source and stays;
                        // the second opinion only rewords what the list
                        // refused.
                        let first_reason = refused.details.get("reason");
                        let manifest_first = matches!(
                            first_reason,
                            Some(JsonValue::String(reason))
                                if matches!(
                                    reason.as_str(),
                                    "effort_not_supported"
                                        | "effort_required"
                                        | "runtime_model_id_unconfirmed"
                                )
                        );
                        if !(manifest_first && second.details.get("reason") != first_reason) {
                            return second;
                        }
                    }
                    refused
                })
                .and_then(|picked| {
                    // One function: the model check and the machine check
                    // below refuse excluded roles for every role (not only
                    // reviewer/integrator), with the runtime that can take
                    // the role named.
                    if inputs.ready.contains(&picked.runtime) {
                        let model = picked.model.as_deref();
                        model_check(&picked.runtime, &role, model, picked.effort.as_deref())
                            .map(|()| picked)
                    } else {
                        Err(reason(
                            ErrorCode::PluginNotReady,
                            "runtime_not_ready",
                            "the runtime is not READY in this data directory",
                        ))
                    }
                })
                .and_then(|picked| {
                    machine_check(
                        state,
                        context,
                        in_scope.as_ref().ok(),
                        &role,
                        &picked,
                        inputs,
                    )
                    .map(|()| picked)
                })
            }
        }
        Err(error) => Err(error.clone()),
    };
    if let Ok(picked) = &chosen
        && picked.not_checked.is_some()
    {
        // A model was taken that no fact confirmed: the next look must
        // check whether it appeared.
        super::list_look::note_look_event(state, std::time::SystemTime::now());
    }
    match &chosen {
        Err(error) if is_model_fault(error) => {
            results.push((Condition::RuntimeAdmitted, ProbeOutcome::Pass));
            results.push((Condition::ModelAndEffort, ProbeOutcome::Fail(error.clone())));
        }
        Err(error) => {
            results.push((
                Condition::RuntimeAdmitted,
                ProbeOutcome::Fail(error.clone()),
            ));
            results.push((Condition::ModelAndEffort, ProbeOutcome::Pass));
        }
        Ok(_) => {}
    }

    let policy = match &in_scope {
        Ok(row) => policy_present(row),
        Err(_) => Ok(()),
    };
    // EndpointsVerified is always assembled, never omitted: Windows probes
    // signed egress for real; Linux lists it as not applicable (see
    // `endpoints_verified`).
    let endpoints = endpoints_verified(
        state,
        context,
        in_scope.as_ref().ok(),
        &role,
        chosen.as_ref().ok().map(|c| c.runtime.as_str()),
    );
    results.push((Condition::ScopeInDataRoot, in_scope.map(|_| ()).into()));
    results.push((Condition::PolicyPresent, policy.into()));
    results.push((
        Condition::LoginApproved,
        login_approved(state, chosen.as_ref().ok().map(|c| c.runtime.as_str())).into(),
    ));
    results.push((Condition::EndpointsVerified, endpoints));
    results.push((
        Condition::SenderResolved,
        sender(agents, &actor, &project).into(),
    ));
    refuse_unless_clear_outcomes(results)?;
    check_first_turn()
}

fn is_model_fault(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(r)) if matches!(r.as_str(), "dispatch_no_model"
                | "model_unknown"
                | "effort_unknown" | "effort_required" | "effort_not_supported" | "runtime_model_id_unconfirmed"
                | "model_not_in_catalog"
                | "model_not_launchable"
                | "model_ambiguous"
                | "effort_not_in_model")
    )
}

/// Linux Full-network admission evidence, like the launch verifies.
/// Other systems take no fact: the launch judges them.
#[cfg(target_os = "linux")]
fn verified_full_network(
    state: &dyn StatePorts,
    scope: Option<&wefton_contracts::platform_records::PlatformScope>,
    network: Option<&str>,
    runtime: &str,
) -> Option<bool> {
    match (scope, network) {
        (Some(scope), Some("full")) => {
            super::current_policy::ScopedCurrentPolicy::linux_full_network_fact(
                state, scope, runtime,
            )
        }
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn verified_full_network(
    _state: &dyn StatePorts,
    _scope: Option<&wefton_contracts::platform_records::PlatformScope>,
    _network: Option<&str>,
    _runtime: &str,
) -> Option<bool> {
    None
}

/// Admission-tier and network prediction for a chosen runtime: the one
/// start function with this machine's facts, so spawn refuses what the
/// launch would refuse. Sign-in stays with `login_approved`; the
/// installed-CLI version and binary hash stay with the launch, which
/// re-verifies them at the start.
fn machine_check(
    state: &dyn StatePorts,
    context: &GlobalContext,
    project: Option<&wefton_state_ports::store::StoredRecord>,
    role: &str,
    picked: &dispatch_choice::Choice,
    inputs: &ChoiceInputs,
) -> Result<(), WeftonError> {
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer_dated, project_network,
    };
    let os = std::env::consts::OS;
    let scope = wefton_host_state::platform_scope::platform_scope(&context.data_dir).ok();
    // Seat creation never verifies the signed identity: the turn
    // launch owns that check (version and binary hash are re-verified
    // at the start), and the library spawn agrees, so both gates feed
    // the one function the same unknown fact.
    let network = project.and_then(|row| project_network(&row.fields));
    let verified = verified_full_network(state, scope.as_ref(), network, &picked.runtime);
    let rows: Vec<CatalogRow> = inputs
        .policy
        .catalog
        .iter()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    // The stored probe for the picked model rules, like at open and
    // in dispatch: the same request gets the same answer everywhere.
    let named = picked.model.as_deref();
    let acp = dispatch_choice::acp_facts_for(inputs, &picked.runtime, named)?;
    let query = StartQuery {
        runtime: &picked.runtime,
        role,
        os,
        model: named,
        effort: picked.effort.as_deref(),
        network,
        machine: MachineFacts {
            program_admitted: Some(true),
            signed_in: None,
            full_network_verified: verified,
            admitted_identity: None,
        },
        catalog: &rows,
        acp,
        agent: None,
    };
    let is_old = || wefton_models::models_catalog::list_is_old(state);
    match answer_dated(&query, &is_old) {
        StartAnswer::Launch(_) => Ok(()),
        StartAnswer::Refused(refusal) => Err(reason(
            ErrorCode::PluginNotReady,
            refusal.reason,
            &refusal.message,
        )),
    }
}

pub(super) fn policy_present(
    row: &wefton_state_ports::store::StoredRecord,
) -> Result<(), WeftonError> {
    let revision = matches!(
        row.fields.get("policyRevision"),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n > 0
    );
    if revision && matches!(row.fields.get("policy"), Some(JsonValue::Object(_))) {
        Ok(())
    } else {
        Err(reason(
            ErrorCode::PluginNotReady,
            "current_policy_document_missing",
            "the project has no launch policy",
        ))
    }
}

#[cfg(target_os = "linux")]
pub(super) fn login_approved(
    state: &dyn StatePorts,
    runtime: Option<&str>,
) -> Result<(), WeftonError> {
    if runtime != Some("openai.codex") {
        return Ok(());
    }
    super::current_policy::codex_sign_in_file(state.filesystem()).map(|_| ())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn login_approved(_: &dyn StatePorts, _: Option<&str>) -> Result<(), WeftonError> {
    Ok(())
}

/// Check verified endpoints for Windows launches with full networking.
fn endpoints_verified(
    state: &dyn StatePorts,
    context: &GlobalContext,
    project: Option<&wefton_state_ports::store::StoredRecord>,
    role: &str,
    runtime: Option<&str>,
) -> ProbeOutcome {
    #[cfg(windows)]
    {
        ProbeOutcome::from(windows_endpoints_verified(
            state, context, project, role, runtime,
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = (state, context, project, role, runtime);
        ProbeOutcome::NotApplicable
    }
}

#[cfg(windows)]
fn windows_endpoints_verified(
    state: &dyn StatePorts,
    context: &GlobalContext,
    project: Option<&wefton_state_ports::store::StoredRecord>,
    role: &str,
    runtime: Option<&str>,
) -> Result<(), WeftonError> {
    // Only a chosen runtime under a Full-network policy consumes signed
    // endpoints; when either prerequisite already failed, its own blocker
    // is listed and this probe adds nothing (mirrors `login_approved`).
    let (Some(runtime), Some(project)) = (runtime, project) else {
        return Ok(());
    };
    let _ = role;
    if wefton_contracts::launch_answer::project_network(&project.fields) != Some("full") {
        return Ok(());
    }
    let missing = |admitted: Option<&wefton_contracts::runtime_list::resolve::ResolvedIdentity>| {
        // No admission at all, or a signed row that names no hosts, keeps
        // the signed reason; a locally admitted runtime without verified
        // endpoints gets its own.
        let signed = admitted.is_none_or(|admitted| {
            admitted.admission == wefton_contracts::runtime_list::resolve::AdmissionKind::Signed
        });
        let (reason_id, message) = if signed {
            (
                "signed_endpoints_missing",
                "Windows Full needs signed relay endpoints / Windows Full 需要已簽署的轉送端點",
            )
        } else {
            (
                "verified_endpoints_missing",
                "Windows Full needs verified relay endpoints / Windows Full 需要已驗證的轉送端點",
            )
        };
        reason(ErrorCode::PluginNotReady, reason_id, message)
    };
    let scope = wefton_host_state::platform_scope::platform_scope(&context.data_dir)
        .map_err(|_| missing(None))?;
    let inputs = super::runtime_fetch::RuntimeListInputs::production(std::sync::Arc::new(
        super::runtime_fetch::NoFetch,
    ));
    let admitted = super::runtime_launch::resolve_admitted(
        state,
        &scope.data_dir_identity,
        &inputs,
        runtime,
        std::time::SystemTime::now(),
    )
    .map_err(|_| missing(None))?;
    wefton_isolation_backends::win_egress::signed_endpoint_reference(&admitted)
        .map_err(|_| missing(Some(&admitted)))?
        .map(|_| ())
        .ok_or_else(|| missing(Some(&admitted)))
}

fn sender(agents: &dyn AgentService, actor: &str, project: &str) -> Result<(), WeftonError> {
    // One word for one thing: the guide's seat name counts as the actor.
    let owned = crate::n01_commands::review_support::canonical_actor(agents, actor, Some(project));
    let actor = owned.as_str();
    let record =
        wefton_policy_rules::rbac::agent_id_of(actor).and_then(|id| agents.get_agent(&id).ok());
    if wefton_agents::agent_dispatch::actor_record_admits(
        record.as_ref(),
        actor,
        "agent.spawn",
        project,
    ) {
        Ok(())
    } else {
        Err(reason(
            ErrorCode::Forbidden,
            "sender_unresolved",
            "actor must be a human principal",
        ))
    }
}

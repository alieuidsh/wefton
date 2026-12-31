use std::time::{Duration, SystemTime};

use wefton_agents::leadership::{Leadership, acquire_leadership};
use wefton_feature_ports::agents::{AgentService, SpawnRequest};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::flag_pairs::parse_pairs;
use super::n01_agent::json_text;

const FLAGS: [&str; 6] = ["project", "actor", "agent", "ttl-ms", "data-dir", "confirm"];

fn refusal(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))].into(),
    }
}

fn invalid(message: String) -> WeftonError {
    refusal(ErrorCode::InvalidInput, &message, "usage_error")
}

struct Inputs {
    project: String,
    agent: String,
    actor: String,
    confirm: Option<String>,
    ttl: Duration,
}

fn parse_inputs(argv: &[String], context: &GlobalContext) -> Result<Inputs, WeftonError> {
    let pairs = parse_pairs(argv, |name| FLAGS.contains(&name), invalid)?;
    let get = |name: &str| -> Option<String> {
        pairs
            .iter()
            .find(|(seen, _)| seen == name)
            .map(|(_, value)| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    if let Some(root) = get("data-dir")
        && std::path::Path::new(&root) != context.data_dir
    {
        return Err(invalid(
            "--data-dir differs from the selected data root".into(),
        ));
    }
    let need = |value: Option<String>, flag: &str| -> Result<String, WeftonError> {
        value.ok_or_else(|| invalid(format!("missing input: {flag}")))
    };
    let project = need(
        get("project").or_else(|| context.project.clone()),
        "project (--project or the selected project)",
    )
    .map_err(super::readiness::missing_project)?;
    let agent = need(get("agent"), "agent (--agent)")?;
    let actor = need(
        get("actor").or_else(|| context.actor.clone()),
        "actor (--actor or the selected actor)",
    )?;
    // A person takes a seat outright; an agent takes only its own seat, with
    // an explicit confirmation naming it (checked in dispatch, where agent
    // references resolve). The person arm needs the one person question:
    // a made-up `human:<name>` over MCP, a channel, a binding, or a
    // sandbox never takes a seat without the confirmation.
    let shaped = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: &actor,
        leader_id: None,
    });
    let person = shaped
        && wefton_cli::person::admit_person(Some(&actor), context.data_source == "worker-cli")
            .is_ok();
    if shaped && !person {
        return Err(refusal(
            ErrorCode::Forbidden,
            "only a person on the host takes a seat as human:<name>; an agent takes only its own seat with --confirm <agent> / 只有主機上的人員能以 human:<名稱> 就座；代理只能以 --confirm <代理人> 接任自己的座位",
            "lead_person_only",
        ));
    }
    if !person && wefton_policy_rules::rbac::agent_id_of(&actor).is_none() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "actor must be human:<name> with a non-blank name, or the agent itself with --confirm <agent>",
            "actor_invalid",
        ));
    }
    let ttl_ms = match get("ttl-ms") {
        None => wefton_agents::lease_store::default_lease_ttl_ms(),
        Some(text) => text
            .parse::<u64>()
            .ok()
            .filter(|ms| *ms > 0)
            .ok_or_else(|| invalid("--ttl-ms must be a positive integer".into()))?,
    };
    Ok(Inputs {
        project,
        agent,
        actor,
        confirm: get("confirm"),
        ttl: Duration::from_millis(ttl_ms),
    })
}

pub(crate) fn dispatch(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    leadership: &Leadership,
    now: SystemTime,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    let inputs = parse_inputs(argv, context)?;
    let agent_id = agents.resolve_agent_id(&inputs.agent, Some(&inputs.project))?;
    // Handing the leadership to an agent for the very first time: the agent
    // takes only its own seat, with an explicit confirmation naming it.
    // The person arm is the admitted person (`parse_inputs` already
    // refused a made-up `human:<name>`); this repeats the question so
    // the seat never opens on the actor's shape alone.
    if wefton_cli::person::admit_person(Some(&inputs.actor), context.data_source == "worker-cli")
        .is_err()
    {
        let me =
            wefton_policy_rules::rbac::agent_id_of(&inputs.actor).ok_or_else(|| {
                refusal(
                    ErrorCode::InvalidInput,
                    "actor must be human:<name> with a non-blank name, or the agent itself with --confirm <agent>",
                    "actor_invalid",
                )
            })?;
        let confirm = inputs.confirm.as_deref().filter(|name| !name.is_empty());
        let Some(confirm) = confirm else {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "agent lead by an agent needs --confirm <agent> naming the same agent / 代理人接任需要 --confirm <代理人> 指名自己",
                "confirm_required",
            ));
        };
        let confirmed_id = agents.resolve_agent_id(confirm, Some(&inputs.project))?;
        if confirmed_id != agent_id {
            return Err(refusal(
                ErrorCode::Forbidden,
                "agent lead --confirm names a different agent / 接任確認指名了不同的代理人",
                "confirm_required",
            ));
        }
        if me != agent_id {
            let holder = agents.current_leader(&inputs.project).ok().flatten();
            return Err(wefton_policy_rules::lead::leader_required(
                "agent lead",
                Some(&inputs.project),
                holder.as_deref(),
            ));
        }
    }
    let lease = acquire_leadership(
        leadership,
        &inputs.project,
        &agent_id,
        &inputs.actor,
        inputs.ttl,
        now,
    )?;
    out(format!(
        "{{\"projectId\":{},\"agentId\":{},\"epoch\":{},\"expiresAt\":{}}}",
        json_text(&inputs.project),
        json_text(&lease.leader_id),
        lease.epoch,
        json_text(&wefton_agents::lease_store::lease_time_text(
            lease.expires_at
        )),
    ));
    Ok(0)
}

fn lease_held(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        && matches!(
            error.details.get("reason"),
            Some(JsonValue::String(reason)) if reason == "lease_held"
        )
}

pub(crate) fn take_leaderless_lease(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    leadership: &Leadership,
    now: SystemTime,
    request: &SpawnRequest,
    agent_id: &str,
) -> Result<(), WeftonError> {
    if request.role != "leader" {
        return Ok(());
    }
    if handles.current_leader(&request.project_id)?.is_some() {
        return Ok(());
    }
    let ttl = Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms());
    match acquire_leadership(
        leadership,
        &request.project_id,
        agent_id,
        &request.actor,
        ttl,
        now,
    ) {
        Ok(_) => {
            let _ = wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results(
                handles, &request.project_id,
            );
            Ok(())
        }
        Err(error) if lease_held(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

pub(crate) fn take_for_project(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &wefton_feature_ports::compose::ServiceHandles,
    leadership: &Leadership,
    context: &GlobalContext,
    project: &str,
    actor: &str,
    now: SystemTime,
) -> Result<(), WeftonError> {
    // Person-triggered auto-takeover stays person-triggered: an agent takes
    // a leaderless seat only through the explicit `agent lead --confirm`.
    // No live holder is decided here (a live lease returns early below), so
    // this answers exactly the person question through the one person
    // check: a made-up `human:<name>` over MCP never takes the seat.
    let person =
        wefton_cli::person::admit_person(Some(actor), context.data_source == "worker-cli").is_ok();
    if !person || agents.current_leader(project)?.is_some() {
        return Ok(());
    }

    let mut rows = state.project_store(project)?.list("agents", &|_| true)?;
    rows.sort_by(|a, b| {
        let created =
            |row: &wefton_state_ports::store::StoredRecord| match row.fields.get("createdAt") {
                Some(JsonValue::String(value)) => value.clone(),
                _ => String::new(),
            };
        created(a).cmp(&created(b)).then_with(|| a.id.cmp(&b.id))
    });
    for row in rows {
        if !matches!(row.fields.get("role"), Some(JsonValue::String(role)) if role == "leader")
            || matches!(row.fields.get("status"), Some(JsonValue::String(status)) if status == "RETIRED")
        {
            continue;
        }
        let id = &row.id;
        let args = ["--project", project, "--agent", id, "--actor", actor]
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        match dispatch(&args, context, agents, leadership, now, &mut |_| {}) {
            Ok(_) => {
                let _ = wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results(
                    agents, project,
                );
                return Ok(());
            }
            Err(error) if lease_held(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The project a command acts on: its own `--project` flag first, then the
/// context default. `None` when neither names one.
fn command_project(argv: &[String], default: Option<&str>) -> Option<String> {
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        if arg == "--project" {
            if let Some(value) = iter.next()
                && !value.is_empty()
                && !value.starts_with("--")
            {
                return Some(value.clone());
            }
        } else if let Some(value) = arg.strip_prefix("--project=")
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    default.map(str::to_owned)
}

/// A leader agent that runs a command keeps its lead while the lease is
/// live, and a person acting on a project keeps the seated leader's lease
/// alive, so a driven session does not lose its lead after 15 quiet minutes.
/// Only the command's own project is renewed — never other projects — and
/// an ended lease is never taken up again; only a fresh acquire seats a
/// holder again. Best effort: without a lease of its own the command meets
/// the ordinary authority checks, which say what to do.
pub fn keep_acting_leader(argv: &[String], context: &GlobalContext) {
    // The command's own `--actor` names who acts; without it, the context does.
    let named = argv.iter().enumerate().find_map(|(index, arg)| {
        arg.strip_prefix("--actor=").or_else(|| {
            (arg == "--actor")
                .then(|| argv.get(index + 1))?
                .map(String::as_str)
        })
    });
    // The dispatch gate refuses a bound process that names anyone else,
    // but this runs first: renew for nobody it could not name there.
    match wefton_cli::caller::binding() {
        wefton_cli::caller::Binding::Broken(_) => return,
        wefton_cli::caller::Binding::Agent(id)
            if named.is_some_and(|name| name != format!("agent:{id}")) =>
        {
            return;
        }
        _ => {}
    }
    let data_dir = context.data_dir.as_path();
    let actor = named.or(context.actor.as_deref());
    let Some(actor) = actor else {
        return;
    };
    // An unrelated command renews no lease of other projects: only the
    // command's own project, and nothing when it names none.
    let Some(project) = command_project(argv, context.project.as_deref()) else {
        return;
    };
    let agent = wefton_policy_rules::rbac::agent_id_of(actor);
    // Never create a data folder from here.
    if !data_dir.join(wefton_foundation::AUDIT_LOG_FILE).exists() {
        return;
    }
    let renew = || -> Result<(), WeftonError> {
        use wefton_state_ports::store::StatePorts;
        let state: std::sync::Arc<dyn StatePorts> = super::n01_checks::open_base(data_dir)?;
        let leases = wefton_agents::lease_store::lease_store(
            state.clone(),
            Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
        )?;
        // Every command of the leader keeps the lease alive: the holder
        // agent by its seat, a human by the principal on the lease. An
        // ended lease stays ended: acting never takes it up again.
        if let Some(agent) = agent.as_deref() {
            wefton_agents::lease_store::renew_for_holder(
                &leases,
                &project,
                agent,
                SystemTime::now,
            )?;
        } else {
            wefton_agents::lease_store::renew_for_actor(&leases, &project, actor, SystemTime::now)?;
        }
        Ok(())
    };
    if let Err(error) = renew() {
        let held = wefton_foundation::redact::held_value_registry();
        wefton_foundation::eprintln_clean!(
            "leader lease was not renewed / 無法續約領導權: {}",
            wefton_foundation::redact::scrub_secrets(&error.message, &held)
        );
    }
}

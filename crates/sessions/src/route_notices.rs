//! What a project's leader is told about the API routes its turns run on. One
//! notice goes out for each account, day and limit, by the project that
//! crossed the line; one that could not be sent is due until it is.

use std::collections::BTreeMap;

use wefton_contracts::{proto_envelope::EnvelopeInput, proto_vocab::MessageType};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::notice_policy::send_addressed_user_notice;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StorePort};
use wefton_usage::api_route::{self, Answer, Notice, Teller, TurnStop, Wait};

type Body = BTreeMap<String, JsonValue>;

fn body(text: (String, String), reason: &str, pool: &str) -> Body {
    let (en, zh) = text;
    let string = |value: &str| JsonValue::String(value.to_owned());
    BTreeMap::from([
        ("text".into(), JsonValue::String(format!("{en} / {zh}"))),
        ("reason".into(), string(reason)),
        ("runtime".into(), string(api_route::RUNTIME)),
        ("pool".into(), string(pool)),
    ])
}

/// Tell the leader about every day account of the route that is at 80 percent
/// or more, and about a provider that names no cached input.
pub(crate) fn tell_of_route(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    teller: &Teller,
    route: &str,
    now: u64,
) -> Result<(), WeftonError> {
    let store = ports.store();
    for notice in api_route::notices(store, route, now)? {
        if api_route::to_tell(store, &notice, teller, now)? {
            tell(ports, services, teller, &notice, now)?;
        }
    }
    let Some(known) = api_route::load(store, route)? else {
        return Ok(());
    };
    if let Some(text) = api_route::no_cache_of(store, &known)? {
        let key = format!(
            "api-route-no-cache:{}:{}",
            known.name,
            known.turn.tokens().unwrap_or(0)
        );
        let body = body(text, "CACHED_INPUT_NOT_REPORTED", &known.name);
        send_once(ports, services, &teller.project, &teller.agent, key, body)?;
    }
    Ok(())
}

/// Tell the leader of a wait for quota: once for each cause, also across
/// agents, processes and restarts of the host. False when nobody could be told.
pub(crate) fn tell_of_hold(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    teller: &Teller,
    runtime: &str,
    error: &WeftonError,
    reset_at_ms: Option<u64>,
) -> Result<bool, WeftonError> {
    let field = |name: &str| match error.details.get(name) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => "",
    };
    if !matches!(field("reason"), "turn_quota_held" | "runtime_quota_held") {
        return Ok(true);
    }
    let cause = format!(
        "{runtime}\0{}\0{}\0{}\0{reset_at_ms:?}{}",
        field("pool"),
        field("quota_group"),
        field("window"),
        field("episode")
    );
    let key = format!(
        "quota-wait:{}",
        wefton_foundation::sha256_hex(cause.as_bytes())
    );
    let string = |value: &str| JsonValue::String(value.to_owned());
    let mut message = error.message.clone();
    if runtime == "openai.codex"
        && !message.contains(wefton_usage_rules::present::CODEX_RESET_NOTICE)
    {
        message.push('\n');
        message.push_str(wefton_usage_rules::present::CODEX_RESET_NOTICE);
    }
    let body = BTreeMap::from([
        ("text".into(), string(&message)),
        ("reason".into(), string("QUOTA_WAIT")),
        ("runtime".into(), string(runtime)),
        ("pool".into(), string(field("pool"))),
        ("window".into(), string(field("window"))),
        (
            "reset_at_ms".into(),
            error
                .details
                .get("reset_at_ms")
                .cloned()
                .unwrap_or(JsonValue::Null),
        ),
    ]);
    send_once(ports, services, &teller.project, &teller.agent, key, body)
}

/// Tell the leader what a wait for a busy route needs a person for, each once.
pub(crate) fn tell_of_busy(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    teller: &Teller,
    wait: &Wait,
) -> Result<(), WeftonError> {
    for (cause, text) in wait.notices(&teller.agent) {
        let key = format!(
            "route-busy:{}",
            wefton_foundation::sha256_hex(cause.as_bytes())
        );
        let body = body(text, "ROUTE_BUSY", &wait.route);
        send_once(ports, services, &teller.project, &teller.agent, key, body)?;
    }
    Ok(())
}

/// Tell the leader why work waits that the runner holds back before any turn
/// is started, so that no turn can say it: its route has nothing left today. An
/// agent that also stopped at the turn limit waits for a raise: a new day does
/// not help it, so it is not told of here.
pub fn tell_of_waits(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    project: &str,
    now: u64,
) -> Result<(), WeftonError> {
    let store = ports.project_store(project)?;
    for agent in wefton_agents::runner_svc::wake::held_for_quota(store, project, api_route::RUNTIME)
    {
        let Some(row) = store.get("agents", &agent)? else {
            continue;
        };
        let Some(JsonValue::String(route)) = row.fields.get("modelId") else {
            continue;
        };
        if api_route::turn_stop_of(ports.store(), project, &agent, route)?.is_some() {
            continue;
        }
        if let Answer::WaitDay { until, spent } = api_route::answer(ports.store(), route, now)? {
            let teller = Teller {
                project: project.to_owned(),
                agent,
            };
            let error = api_route::wait_error(route, until, &spent);
            let reset = Some(until.saturating_mul(1_000));
            tell_of_hold(ports, services, &teller, api_route::RUNTIME, &error, reset)?;
        }
    }
    Ok(())
}

/// Send every notice that did not go out yet: accounts near their limit and
/// turns that stopped at theirs. The runner does so every round, for the
/// projects of other runners too: the one that crossed the line may be gone.
/// A project that cannot be told now does not keep the others from it.
pub fn send_untold(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    now: u64,
) -> Result<(), WeftonError> {
    let mut first = Ok(());
    for (teller, notice) in api_route::untold(ports.store(), now)? {
        first = first.and(tell(ports, services, &teller, &notice, now));
    }
    for stop in api_route::untold_stops(ports.store())? {
        first = first.and(tell_of_stop(ports, services, &stop));
    }
    first
}

fn tell_of_stop(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    stop: &TurnStop,
) -> Result<(), WeftonError> {
    let teller = Teller {
        project: stop.project.clone(),
        agent: stop.agent.clone(),
    };
    let error = api_route::stop_error(stop);
    if tell_of_hold(ports, services, &teller, api_route::RUNTIME, &error, None)? {
        api_route::told_stop(ports.store(), stop)?;
    }
    Ok(())
}

fn tell(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    teller: &Teller,
    notice: &Notice,
    now: u64,
) -> Result<(), WeftonError> {
    let body = body(notice.text(), "QUOTA_NEAR", &notice.name);
    let key = notice.key.clone();
    if send_once(ports, services, &teller.project, &teller.agent, key, body)? {
        api_route::told(ports.store(), notice, now)?;
    }
    Ok(())
}

/// One message to the project's leader per key, whoever sends it first. False
/// when the project has no leader to send it to.
pub(crate) fn send_once(
    ports: &dyn StatePorts,
    services: &ServiceHandles,
    project: &str,
    agent: &str,
    idempotency_key: String,
    body: Body,
) -> Result<bool, WeftonError> {
    let store = ports.project_store(project)?;
    let leader = match wefton_state_ports::leader_inbox::leader_of_record(store, project)? {
        Some(leader) => leader,
        None => match services.current_leader(project)? {
            Some(leader) => leader,
            None => return Ok(false),
        },
    };
    if already_told(store, &idempotency_key)? {
        return Ok(true);
    }
    let input = EnvelopeInput {
        project_id: project.into(),
        from: agent.into(),
        to: leader,
        message_type: MessageType::Info,
        body,
        idempotency_key,
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    };
    send_addressed_user_notice(services, &input)?;
    Ok(true)
}

/// Whether a notice with this key already went out: live or archived. A
/// notice already told stays told after it archives: sending it again would
/// fail on the archived key with different content.
fn already_told(store: &dyn StorePort, idempotency_key: &str) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::StoredRecord;
    let same_key = |row: &StoredRecord| matches!(row.fields.get("idempotency_key"), Some(JsonValue::String(key)) if key == idempotency_key);
    for collection in ["messages", "messages-archive"] {
        if !store.list(collection, &same_key)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::store::StoredRecord;

    fn told(key: &str) -> StoredRecord {
        StoredRecord {
            id: format!("m-{key}"),
            version: 1,
            fields: BTreeMap::from([(
                "idempotency_key".to_owned(),
                JsonValue::String(key.to_owned()),
            )]),
        }
    }

    #[test]
    fn an_archived_notice_stays_told() {
        let store = wefton_testkit::store::FakeStore::new();
        assert!(!already_told(&store, "k1").unwrap());
        store.seed("messages", told("k1"));
        assert!(already_told(&store, "k1").unwrap());
        assert!(!already_told(&store, "k2").unwrap());
        store.seed("messages-archive", told("k2"));
        assert!(already_told(&store, "k2").unwrap());
    }
}

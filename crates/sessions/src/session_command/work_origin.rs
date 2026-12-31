use wefton_contracts::{platform_records::PlatformScope, platform_tree_records::WorkIdentity};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

pub(super) struct WorkSeed<'a> {
    pub(super) scope: &'a PlatformScope,
    pub(super) project: &'a str,
    pub(super) agent: &'a str,
    pub(super) runtime: &'a str,
    pub(super) run: &'a str,
    pub(super) session: &'a str,
    pub(super) turn: &'a str,
    pub(super) message: &'a str,
    pub(super) context_ref: &'a str,
    pub(super) mode: &'a str,
    pub(super) task_ids: &'a [String],
}

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "host work identity is unavailable".into(),
        details: [(
            "reason".into(),
            JsonValue::String("turn_context_work_unavailable".into()),
        )]
        .into_iter()
        .collect(),
    }
}

pub(super) fn originate_locked(
    store: &dyn StorePort,
    lifecycle: &dyn LifecycleService,
    seed: &WorkSeed<'_>,
) -> Result<WorkIdentity, WeftonError> {
    if [
        seed.project,
        seed.agent,
        seed.runtime,
        seed.run,
        seed.session,
        seed.turn,
        seed.message,
        seed.context_ref,
        seed.mode,
        &seed.scope.os,
        &seed.scope.user_identity,
        &seed.scope.data_dir_identity,
    ]
    .into_iter()
    .any(str::is_empty)
        || seed
            .scope
            .project_id
            .as_deref()
            .is_some_and(|project| project != seed.project)
    {
        return Err(invalid());
    }
    let mut scope = seed.scope.clone();
    scope.project_id = Some(seed.project.into());
    let request_id = wefton_foundation::core_ids::new_id("request")?;
    let attempt_id = wefton_foundation::core_ids::new_id("attempt")?;
    let mut work = WorkIdentity {
        interface_revision: wefton_contracts::platform_records::interface_revision(),
        schema_version: wefton_contracts::platform_records::schema_version(),
        request_id: wefton_foundation::core_ids::opaque_id_text(&request_id).into(),
        scope,
        reason_code: "session_turn".into(),
        project_id: seed.project.into(),
        agent_id: seed.agent.into(),
        run_id: seed.run.into(),
        session_id: seed.session.into(),
        turn_id: Some(seed.turn.into()),
        attempt_id: wefton_foundation::core_ids::opaque_id_text(&attempt_id).into(),
        request_message_ids: vec![seed.message.into()],
        task_ids: seed.task_ids.to_vec(),
        runtime_id: seed.runtime.into(),
        mode: seed.mode.into(),
        context_identity_ref: seed.context_ref.into(),
        owner_epoch: 0,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    work.owner_epoch = crate::sessions::recovery_identity::current_epoch(store, &work)?;
    work.stop_intent_revision = lifecycle.stop_intent_revision(&work.scope)?;
    if let Some(next) = super::restart::reserved(store, seed.project, seed.agent, seed.run)? {
        work.attempt_id.clone_from(&next.attempt_id);
        work.request_id.clone_from(&next.request_id);
        work.predecessor_attempt_id
            .clone_from(&next.predecessor_attempt_id);
        if work != next {
            return Err(crate::sessions::recovery_provider::refusal("claim_lost"));
        }
    }
    Ok(work)
}

use crate::acp_manifest::{AcpManifest, LaunchValues};
use wefton_contracts::child_env::ChildEnvironment;

/// The retained owner builds argv before the transport opens. Both must
/// interpret the catalog's implicit model and validate the same choice.
pub fn checked_session_launch<'a>(
    m: &AcpManifest,
    model: Option<&'a str>,
    effort: Option<&str>,
) -> Result<(crate::acp_manifest::ResolvedLaunch, Option<&'a str>)> {
    checked_session_launch_live(m, model, effort, &[])
}

/// `checked_session_launch` with the live list in force: spawn
/// planning passes the stored probe, so a level the session answered
/// is accepted at open too.
pub fn checked_session_launch_live<'a>(
    m: &AcpManifest,
    model: Option<&'a str>,
    effort: Option<&str>,
    live: &[String],
) -> Result<(crate::acp_manifest::ResolvedLaunch, Option<&'a str>)> {
    let model = model.filter(|v| !(m.models.kind == "none" && *v == "runtime-default"));
    crate::acp_manifest::check_choice_live(m, model, effort, live)?;
    let launch =
        crate::acp_manifest::launch_for_live(m, &LaunchValues { effort, model }, live)
            .map_err(|e| error(ErrorCode::InvalidInput, &e.to_string(), e.reason))?;
    Ok((launch, model))
}

pub fn acp_session_config(
    request: &RuntimeOpenRequest,
    m: &AcpManifest,
) -> Result<AcpSessionConfig> {
    if request.runtime_id != m.id || request.mode != "acp" {
        return Err(error(
            ErrorCode::InvalidInput,
            "ACP runtime does not match manifest / ACP 執行環境與設定不符",
            "acp_manifest_mismatch",
        ));
    }
    if let Some(reason) = crate::acp_manifest::acp_launch_refusal(m) {
        return Err(error(
            ErrorCode::Unsupported,
            "Login requires host access / 登入需要主機存取權",
            reason,
        ));
    }
    let (launch, model) =
        checked_session_launch(m, request.model.as_deref(), request.effort.as_deref())?;
    Ok(AcpSessionConfig {
        command: m.launch.command.clone(),
        argv: launch.args,
        cwd: request.cwd.clone(),
        env_from: m
            .launch
            .secret_env
            .iter()
            .map(|k| (k.clone(), k.clone()))
            .collect(),
        env_literals: launch.env,
        model: model.map(str::to_owned),
        model_via: ModelVia::SetModel,
        write: request.write_access == RuntimeWriteAccess::Write,
        // The sandbox is the wall, the gate follows the role: a role
        // that may write allows everything inside /work and its own
        // home without a question; a role that may not allows reading
        // /work and refuses writes with the reason. Paths are compared
        // as the session sees them (/work), not as the host does.
        permission_mode: Some(crate::acp_permission::PermissionMode::Gated),
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots: vec!["/work".to_owned()],
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: m.usage.turn.clone(),
        resume_supported: Some(m.capabilities.resume),
    })
}

pub fn open_manifest_transport(
    process: Arc<dyn ProcessPort>,
    request: &RuntimeOpenRequest,
    manifest: AcpManifest,
    admission: Option<wefton_contracts::runtime_list::community::CommunityLaunch>,
    observer: RejectionObserver,
) -> Result<AcpTransport> {
    if admission.as_ref().map(|a| a.runtime_id.as_str())
        != (manifest.tier == crate::acp_manifest::Tier::Community).then_some(manifest.id.as_str())
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "ACP admission does not match manifest / ACP 准入資料與設定不符",
            "acp_manifest_mismatch",
        ));
    }
    let config = acp_session_config(request, &manifest)?;
    Ok(build_transport(
        process,
        ChildEnvironment::default(),
        Arc::new(held_value_registry()),
        config,
        observer,
    )?
    .with_manifest(manifest, admission))
}

/// The discovery probe deadline, set in this one place: the first
/// start of a runtime gets 30 s (a cold unpack plus the first
/// question), any later start 10 s.
pub fn catalog_probe_deadline(first_start: bool) -> TurnDeadline {
    TurnDeadline {
        expires_at: crate::rpc_client::deadline_after(if first_start { 30_000 } else { 10_000 }),
        cleanup_budget: std::time::Duration::from_secs(2),
    }
}

pub fn open_catalog_probe(
    process: Arc<dyn ProcessPort>,
    request: &RuntimeOpenRequest,
    manifest: &AcpManifest,
    isolate: impl FnOnce(
        &ChildEnvironment,
        &[String],
    ) -> Result<(
        String,
        Vec<String>,
        ChildEnvironment,
        wefton_execution_ports::process::SpawnControls,
    )>,
) -> Result<ProbeCatalog> {
    let mut config = acp_session_config(request, manifest)?;
    let (command, args, parent, spawn_controls) = isolate(&config.env_literals, &config.argv)?;
    config.command = command;
    config.argv = args;
    config.env_literals.clear();
    config.env_from.clear();
    build_transport(
        process,
        parent,
        Arc::new(held_value_registry()),
        config,
        Box::new(|_| {}),
    )?
    .with_spawn_controls(spawn_controls)
    .probe_catalog(
        &manifest.id,
        &request.cwd,
        manifest.models.kind != "none"
            && matches!(manifest.models.discover.as_str(), "session" | "acp_session"),
        // Where the effort is part of the model id, each model is asked.
        (manifest.effort.apply.kind == "model_setting")
            .then_some(manifest.effort.apply.key.as_deref())
            .flatten(),
        &request.deadline,
    )
}

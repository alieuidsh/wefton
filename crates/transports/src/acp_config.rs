use super::*;
use crate::acp_profiles::{Effort, ModelSwitch, Profile, profile_for};
use wefton_contracts::runtime_list::aliases::canonical_runtime_id;

pub(super) struct ConfiguredSession {
    pub(super) driver: Arc<Driver>,
    pub(super) runtime: String,
    profile: Option<Profile>,
    model: Option<String>,
    effort: Option<String>,
    launch: Option<RuntimeOpenRequest>,
    pub(super) copilot_state: Option<crate::vendor_diagnostic::CopilotState>,
    restart_pending: bool,
    /// Manifest launch template (raw `{effort}` form) for restart rebuilds.
    template_argv: Vec<String>,
}

fn validate_effort<'a>(
    manifest: Option<&crate::acp_manifest::AcpManifest>,
    profile: Option<&Profile>,
    runtime: &str,
    effort: Option<&'a str>,
    live: &[String],
) -> Result<Option<&'a str>> {
    let Some(effort) = effort else {
        return Ok(None);
    };
    // A non-empty live session list replaces the manifest's names, which
    // already carry the stored list when the launch was composed with one.
    let valid = match manifest {
        Some(m) => crate::acp_manifest::effective_effort_levels(&m.effort.levels, live)
            .iter()
            .any(|level| level == effort),
        None => matches!(
            effort,
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        ),
    };
    if !valid
        && let Some(m) = manifest
        && matches!(
            m.effort.apply.kind.as_str(),
            "set_config_option" | "model_setting"
        )
        && crate::acp_manifest::effective_effort_levels(&m.effort.levels, live).is_empty()
    {
        return Err(error(
            ErrorCode::InvalidInput,
            &crate::acp_manifest::no_effort_offered(&m.id),
            "invalid_effort",
        ));
    }
    if !valid {
        return Err(error(
            ErrorCode::InvalidInput,
            "Unknown ACP effort",
            "invalid_effort",
        ));
    }
    // Without a manifest no list of a model's levels is known.
    if matches!(
        profile.map(|profile| &profile.effort),
        None | Some(Effort::None)
    ) || (manifest.is_none()
        && matches!(
            profile.map(|profile| &profile.effort),
            Some(Effort::ModelSetting(_))
        ))
    {
        return Err(error(
            ErrorCode::Unsupported,
            &format!("Effort is not supported by ACP runtime {runtime}"),
            "effort_not_supported",
        ));
    }
    Ok(Some(effort))
}

fn set_option(
    driver: &Driver,
    id: &str,
    key: &str,
    value: &str,
    bound: &TurnDeadline,
) -> Result<()> {
    driver.request(
        "session/set_config_option",
        json!({"sessionId": id, "configId": key, "value": value}),
        bound,
    )?;
    Ok(())
}

fn model(
    driver: &Driver,
    profile: Option<&Profile>,
    model: Option<&str>,
    model_via: &ModelVia,
    id: &str,
    bound: &TurnDeadline,
) -> Result<()> {
    let Some(model) = model else {
        return Ok(());
    };
    match profile.map(|profile| &profile.model_switch) {
        Some(ModelSwitch::SetConfigOption(key)) => {
            driver.request_model_option(
                json!({"sessionId": id, "configId": key, "value": model}),
                bound,
            )?;
            Ok(())
        }
        Some(ModelSwitch::SetModel) | None
            if profile.is_some() || *model_via == ModelVia::SetModel =>
        {
            driver.request(
                "session/set_model",
                json!({"sessionId": id, "modelId": model}),
                bound,
            )?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// A model id carrying one setting, as the program takes it (`grok-4.7-medium`).
pub(super) fn with_setting(model: &str, _key: &str, level: &str) -> String {
    wefton_contracts::acp_live_facts::compose_model_setting_id(model, level)
}

/// Every level a program may offer as a model setting.
const SETTING_LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

fn is_transient_refresh_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("being refreshed")
        || lower.contains("try again")
        || lower.contains("temporarily")
}

/// Ask, for one model, which levels it takes: each is set in this throwaway
/// session. Accepted is offered; a refusal that names no such value, no such
/// setting, or a non-transient invalid-params (-32602) refusal is not. Any
/// other refusal means the answer is unknown, and the question fails as a
/// whole so that the old list stays.
pub(super) fn offered_settings(
    driver: &Driver,
    id: &str,
    model: &str,
    key: &str,
    bound: &TurnDeadline,
) -> Result<Vec<String>> {
    let mut offered = Vec::new();
    for level in SETTING_LEVELS {
        match set_option(driver, id, "model", &with_setting(model, key, level), bound) {
            Ok(()) => offered.push(level.to_owned()),
            Err(refused) if refused.message.contains("has no value") => {}
            Err(refused) if refused.message.contains("has no setting") => break,
            Err(refused)
                if matches!(
                    refused.details.get("code"),
                    Some(wefton_foundation::core_error::JsonValue::Number(
                        wefton_foundation::core_error::JsonNumber::Signed(-32602)
                    ))
                ) && !is_transient_refresh_error(&refused.message) => {}
            Err(refused) => {
                return Err(error(
                    ErrorCode::Unsupported,
                    &format!(
                        "The levels of {model} could not be read: {} / 無法讀取 {model} 的強度",
                        refused.message
                    ),
                    "acp_effort_levels_unknown",
                ));
            }
        }
    }
    Ok(offered)
}

fn set_effort(
    driver: &Driver,
    profile: &Profile,
    id: &str,
    tier: &str,
    bound: &TurnDeadline,
) -> Result<()> {
    match &profile.effort {
        Effort::SetConfigOption(key) => set_option(driver, id, key, tier, bound),
        Effort::Mode => {
            driver.request(
                "session/set_mode",
                json!({"sessionId": id, "modeId": tier}),
                bound,
            )?;
            Ok(())
        }
        // Composed with the model id by `apply_effort`.
        Effort::ModelSetting(_) | Effort::RestartArg | Effort::None => unreachable!(),
    }
}

fn restart_argv(template: Vec<String>, tier: Option<&str>) -> Vec<String> {
    // Rebuild from the launch template: substitute the retained tier into
    // `{effort}` / `<tier>` placeholders, drop previously resolved effort
    // forms, and only use the `-c reasoning_effort=` fallback when the
    // template carries no effort placeholder.
    let has_placeholder = template
        .iter()
        .any(|a| a.contains("{effort}") || a.contains("<tier>"));
    let mut argv: Vec<String> = Vec::new();
    let mut rebuilt = false;
    let mut index = 0;
    while index < template.len() {
        let arg = &template[index];
        // Pair form `-c reasoning_effort=<...>` (template or resolved):
        // substitute a placeholder pair, drop a resolved pair (the tier is
        // re-added below only when the template has no placeholder).
        if arg == "-c"
            && template
                .get(index + 1)
                .is_some_and(|v| v.starts_with("reasoning_effort="))
        {
            let next = &template[index + 1];
            if (next.contains("{effort}") || next.contains("<tier>"))
                && let Some(tier) = tier
            {
                argv.push(arg.clone());
                argv.push(crate::acp_manifest::legacy_effort(next, tier));
            }
            index += 2;
            continue;
        }
        if arg.contains("{effort}") || arg.contains("<tier>") {
            if let Some(tier) = tier {
                argv.push(crate::acp_manifest::legacy_effort(arg, tier));
            }
            index += 1;
            continue;
        }
        if arg.starts_with("--effort=") {
            // Resolved single-token form: rebuild in the same form.
            if let Some(tier) = tier {
                argv.push(format!("--effort={tier}"));
                rebuilt = true;
            }
            index += 1;
            continue;
        }
        if let Some((option, _)) = arg.rsplit_once('=')
            && matches!(option, "reasoning_effort" | "-c=reasoning_effort")
        {
            if let Some(tier) = tier {
                argv.push(format!("{option}={tier}"));
                rebuilt = true;
            }
            index += 1;
            continue;
        }
        argv.push(arg.clone());
        index += 1;
    }
    if !has_placeholder
        && !rebuilt
        && let Some(tier) = tier
    {
        argv.extend(["-c".into(), format!("reasoning_effort={tier}")]);
    }
    argv
}

fn ensure_restartable(request: &RuntimeOpenRequest) -> Result<()> {
    if request.retained_backend.is_some() {
        return Err(error(
            ErrorCode::Unsupported,
            "The retained Muse launch cannot restart with a different effort",
            "acp_effort_restart_unavailable",
        ));
    }
    Ok(())
}

// A load response may omit models. In that case only the same model
// validated for this agent and session may resume. Persist a digest, never
// a raw session id or account reference. One slot per agent bounds growth.
fn model_receipt(
    transport: &AcpTransport,
    request: &RuntimeOpenRequest,
    session: &str,
    model: Option<&str>,
) -> Option<(std::path::PathBuf, String)> {
    use wefton_foundation::sha256_hex;
    let r = request.retained_backend.as_ref()?.request();
    let owner = sha256_hex(
        json!([r.work.project_id, r.work.agent_id, r.runtime_id])
            .to_string()
            .as_bytes(),
    );
    let value = sha256_hex(
        json!([
            owner,
            r.version.selected_version,
            r.lease.install_id,
            transport.admission.as_ref().map(|a| &a.evidence_hash),
            format!("{:?}", transport.manifest),
            r.version.canonical_executable_identity,
            request.account_login_ref,
            session,
            model?
        ])
        .to_string()
        .as_bytes(),
    );
    Some((
        Path::new(&r.scope.data_dir_identity).join(format!(".acp-model-{owner}")),
        value,
    ))
}

impl ConfiguredSession {
    pub(super) fn open(
        transport: &AcpTransport,
        request: &RuntimeOpenRequest,
        resume: Option<&str>,
    ) -> Result<(String, Self)> {
        let canonical = canonical_runtime_id(request.runtime_id.as_str());
        let profile_id = match canonical.as_str() {
            "openai.codex" => "codex",
            "github.copilot" => "copilot",
            // agy-alias-reviewed: the ACP runtime's executable name.
            "google.agy" => "agy",
            // agy-alias-reviewed: documentation of the ACP executable mapping.
            // The mapped executable is "agy".
            "meta.muse" => "muse",
            "pi.pi" => "pi",
            "xai.grok" => "grok",
            runtime => runtime,
        };
        // Enforce the manifest resume capability before spawn.
        // A selected data-dir manifest's flag (carried on the config)
        // takes precedence over the embedded-only lookup.
        let resume_reason = match transport.config.resume_supported {
            Some(false) if resume.is_some() => Some("acp_resume_unsupported"),
            Some(_) => None,
            None => crate::acp_manifest::resume_refusal(&request.runtime_id, resume),
        };
        if let Some(reason) = resume_reason {
            return Err(error(
                ErrorCode::Unsupported,
                "ACP resume is not supported by this runtime",
                reason,
            ));
        }
        let profile = match &transport.manifest {
            Some(m) => Some(
                crate::acp_manifest::profile_from_manifest(m)
                    .map_err(|e| error(ErrorCode::InvalidInput, &e.to_string(), e.reason))?,
            ),
            None => profile_for(profile_id),
        };
        let template_argv = transport.config.argv.clone();
        // Open runs before the first answer: the profile numbers rule.
        let effort = validate_effort(
            transport.manifest.as_ref(),
            profile.as_ref(),
            &request.runtime_id,
            request.effort.as_deref(),
            &[],
        )?;
        let launch = profile
            .as_ref()
            .filter(|profile| profile.effort == Effort::RestartArg)
            .map(|_| request.clone());
        if let (Some(launch), Some(_)) = (&launch, effort)
            && transport.manifest.is_none()
        {
            ensure_restartable(launch)?;
        }
        let mut model = request
            .model
            .as_ref()
            .map(|id| id.as_str().to_owned())
            .or_else(|| transport.config.model.clone())
            .filter(|model| {
                !(model == "runtime-default"
                    && transport
                        .manifest
                        .as_ref()
                        .is_some_and(|m| m.models.kind == "none"))
            });
        // The admission list is already known when rendering argv and env.
        // A session may offer a fresher spelling once it has answered.
        if let (Some(m), Some(name)) = (&transport.manifest, &model) {
            let listed: &[String] = if m.models.discover == "static" {
                &m.models.ids
            } else {
                transport
                    .admission
                    .as_ref()
                    .map_or(&[][..], |a| a.models.as_slice())
            };
            model = Some(wefton_contracts::launch_answer::canonical_choice_model(
                listed, name,
            ));
        }
        let argv = if let Some(m) = &transport.manifest {
            crate::acp_manifest::launch_for(
                m,
                &crate::acp_manifest::LaunchValues {
                    effort,
                    model: model.as_deref(),
                },
            )
            .map_err(|e| error(ErrorCode::InvalidInput, &e.to_string(), e.reason))?
            .args
        } else if launch.is_some() {
            restart_argv(template_argv.clone(), None)
        } else {
            transport.config.argv.clone()
        };
        let driver = Arc::new(spawn(transport, request, argv, model.as_deref())?);
        if let Some(admitted) = &transport.admission {
            let hello = driver.initialize(&request.deadline)?;
            if hello["agentInfo"]["name"].as_str() != Some(&admitted.agent_name)
                || hello["protocolVersion"].as_u64() != Some(admitted.protocol_version.into())
                || (transport.config.resume_supported == Some(true)
                    && hello["agentCapabilities"]["loadSession"].as_bool() != Some(true))
            {
                return Err(error(
                    ErrorCode::PluginNotReady,
                    "Community identity changed / 社群識別已變更",
                    "community_identity_changed",
                ));
            }
        }
        let id = driver.create(
            if request.retained_backend.is_some() {
                Path::new("/work")
            } else {
                &request.cwd
            },
            &transport.config.mcp_servers,
            resume,
            &request.deadline,
        )?;
        let receipt = model_receipt(transport, request, &id, model.as_deref());
        let mut implied_open_effort: Option<String> = None;
        if let Some(m) = &transport.manifest {
            let live = lock(&driver.models).get(&id).cloned();
            let prior = matches!(m.models.discover.as_str(), "acp_session" | "session")
                && resume.is_some()
                && live.is_none()
                && receipt.as_ref().is_some_and(|(p, v)| {
                    p.symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == 64)
                        && std::fs::read(p).is_ok_and(|bytes| bytes == v.as_bytes())
                });
            let reported = if m.models.discover == "parser" {
                transport.admission.as_ref().map(|a| a.models.as_slice())
            } else {
                live.as_deref()
            };
            let advertised =
                crate::acp_manifest::discovered_models(m, reported.unwrap_or_default());
            // An advertised full id wins over splitting off a setting.
            model = model.map(|name| {
                wefton_contracts::launch_answer::canonical_choice_model(&advertised, &name)
            });
            let adv_refs: Vec<&str> = advertised.iter().map(String::as_str).collect();
            let (check_model, implied_effort) = match model.as_deref().and_then(|name| {
                wefton_contracts::acp_live_facts::split_model_setting_choice(
                    &request.runtime_id,
                    name,
                    &adv_refs,
                )
            }) {
                Some((base, eff)) => (
                    Some(wefton_contracts::launch_answer::canonical_choice_model(
                        &advertised,
                        &base,
                    )),
                    Some(eff),
                ),
                None => (model, None),
            };
            if let (Some(eff), Some(explicit)) = (implied_effort.as_deref(), effort)
                && eff != explicit
            {
                return Err(error(
                    ErrorCode::InvalidInput,
                    "Model suffix conflicts with effort / 模型名稱中的強度與 --effort 衝突",
                    "invalid_effort",
                ));
            }
            if !prior
                && let Some(reason) = crate::acp_manifest::refuse_unadvertised_model(
                    m,
                    check_model.as_deref(),
                    &advertised,
                )
            {
                let mut refused = error(
                    ErrorCode::InvalidInput,
                    "Model was not advertised / 未列出此模型",
                    reason,
                );
                if m.models.kind != "none"
                    && m.models.discover != "parser"
                    && live.as_ref().is_some_and(|models| !models.is_empty())
                {
                    refused
                        .details
                        .insert("runtimeModelMissing".into(), JsonValue::Bool(true));
                }
                return Err(refused);
            }
            model = check_model;
            if effort.is_none() {
                implied_open_effort = implied_effort;
            }
        }
        let mut configured = Self {
            driver,
            runtime: request.runtime_id.clone(),
            profile,
            model,
            effort: if transport.manifest.is_some() && launch.is_some() {
                effort.map(str::to_owned)
            } else {
                None
            },
            launch,
            copilot_state: crate::vendor_diagnostic::CopilotState::open(request),
            restart_pending: false,
            template_argv,
        };
        let effective_open_effort = effort.or(implied_open_effort.as_deref());
        if transport.manifest.is_none()
            && configured.launch.is_some()
            && effective_open_effort.is_some()
        {
            configured.restart(transport, &id, effective_open_effort, &request.deadline)?;
        } else {
            configured.set_model(transport, &id, &request.deadline)?;
            configured.apply_effort(transport, &id, effective_open_effort, &request.deadline)?;
        }
        if transport.manifest.is_some()
            && let Some((path, hash)) = receipt
        {
            let _ = crate::acp_manifest::publication::atomic_write(&path, hash.as_bytes());
        }
        Ok((id, configured))
    }

    fn set_model(&self, transport: &AcpTransport, id: &str, bound: &TurnDeadline) -> Result<()> {
        model(
            &self.driver,
            self.profile.as_ref(),
            self.model.as_deref(),
            &transport.config.model_via,
            id,
            bound,
        )
    }

    fn apply_effort(
        &mut self,
        transport: &AcpTransport,
        id: &str,
        effort: Option<&str>,
        bound: &TurnDeadline,
    ) -> Result<()> {
        if let (Some(profile), Some(tier)) = (&self.profile, effort)
            && Some(tier) != self.effort.as_deref()
        {
            let wire = transport
                .manifest
                .as_ref()
                .and_then(|m| m.effort.mapping.get(tier))
                .map_or(tier, String::as_str);
            if let Effort::ModelSetting(key) = &profile.effort {
                // The level is part of the model id: the model that was
                // chosen, else the one the session offers first.
                let model = self
                    .model
                    .clone()
                    .or_else(|| self.driver.current_model(id))
                    .ok_or_else(|| {
                        error(
                            ErrorCode::InvalidInput,
                            "A level needs a model / 強度需要指定模型",
                            "invalid_effort",
                        )
                    })?;
                set_option(
                    &self.driver,
                    id,
                    "model",
                    &with_setting(&model, key, wire),
                    bound,
                )?;
            } else {
                set_effort(&self.driver, profile, id, wire, bound)?;
            }
            self.effort = effort.map(str::to_owned);
        }
        Ok(())
    }

    pub(super) fn configure_turn(
        &mut self,
        transport: &AcpTransport,
        request: &TurnRequest,
    ) -> Result<()> {
        // The live list comes from this session's own driver: the
        // turn path already holds the session slot, so reaching back
        // through the transport maps would deadlock on it.
        let live = self.driver.live_efforts(&request.runtime_session_id);
        let effort = validate_effort(
            transport.manifest.as_ref(),
            self.profile.as_ref(),
            &self.runtime,
            request.effort.as_deref(),
            &live,
        )?;
        let id = &request.runtime_session_id;
        if !self.restart_pending {
            let session = self.driver.session(id)?;
            if lock(&session.state)
                .active
                .as_ref()
                .is_some_and(|turn| lock(&turn.state).done.is_none())
            {
                return Err(active_turn_error());
            }
        }
        if self.launch.is_some()
            && (self.restart_pending
                || effort.is_some_and(|tier| Some(tier) != self.effort.as_deref()))
        {
            let tier = effort.or(self.effort.as_deref()).map(str::to_owned);
            self.restart(transport, id, tier.as_deref(), &request.deadline)
        } else {
            self.apply_effort(transport, id, effort, &request.deadline)
        }
    }

    fn restart(
        &mut self,
        transport: &AcpTransport,
        id: &str,
        effort: Option<&str>,
        bound: &TurnDeadline,
    ) -> Result<()> {
        let mut launch = self.launch.clone().expect("restart requires a launch");
        ensure_restartable(&launch)?;
        self.restart_pending = true;
        if !verified(&self.driver.close(TreeCloseMode::Cancel, bound)?) {
            return Err(error(
                ErrorCode::IoError,
                "Could not verify ACP shutdown before restarting",
                "acp_cleanup_unconfirmed",
            ));
        }
        launch.deadline = bound.clone();
        launch.effort = effort.map(str::to_owned);
        launch.model = wefton_contracts::wire_model::WireModelId::resolve(
            &launch.runtime_id,
            &[],
            self.model.as_deref(),
        );
        let driver = Arc::new(spawn(
            transport,
            &launch,
            if let Some(m) = &transport.manifest {
                crate::acp_manifest::launch_for(
                    m,
                    &crate::acp_manifest::LaunchValues {
                        effort,
                        model: self.model.as_deref(),
                    },
                )
                .map_err(|e| error(ErrorCode::InvalidInput, &e.to_string(), e.reason))?
                .args
            } else {
                restart_argv(self.template_argv.clone(), effort)
            },
            self.model.as_deref(),
        )?);
        self.driver = driver.clone();
        driver.create(&launch.cwd, &transport.config.mcp_servers, Some(id), bound)?;
        model(
            &driver,
            self.profile.as_ref(),
            self.model.as_deref(),
            &transport.config.model_via,
            id,
            bound,
        )?;
        self.effort = effort.map(str::to_owned);
        self.restart_pending = false;
        Ok(())
    }
}

pub(super) fn spawn(
    transport: &AcpTransport,
    request: &RuntimeOpenRequest,
    argv: Vec<String>,
    launch_model: Option<&str>,
) -> Result<Driver> {
    if let Some(index) = argv.iter().position(|v| {
        (transport.manifest.is_some() && v.contains(['{', '}']))
            || v.contains("{model}")
            || v.contains("{effort}")
    }) {
        return Err(error(
            ErrorCode::InvalidInput,
            &format!(
                "Unresolved launch placeholder at launch.args[{index}] / 啟動參數含未解析的佔位字"
            ),
            "acp_manifest_placeholder_unresolved",
        ));
    }
    let remaining_ms = ms(request
        .deadline
        .expires_at
        .saturating_duration_since(Instant::now()));
    if remaining_ms == 0
        || transport
            .process
            .cancellation_requested(&request.cancellation_ref)?
    {
        return Err(error(
            ErrorCode::InvalidTransition,
            "ACP opening deadline elapsed or cancelled",
            "acp_open_expired",
        ));
    }
    let mut extra: BTreeMap<_, _> = transport
        .config
        .env_from
        .iter()
        .map(|(dest, source)| (dest.clone(), transport.parent[source].clone()))
        .collect();
    // Only credential values sourced from the parent env are held secrets;
    // manifest literals are public values and must not mask reply text.
    let mut registry = (*transport.held).clone();
    for secret in extra.values() {
        register_held_value(&mut registry, secret);
    }
    // Manifest literal env values are values, not credential source names.
    extra.extend(transport.config.env_literals.clone());
    if let Some(manifest) = &transport.manifest {
        let values = crate::acp_manifest::LaunchValues {
            effort: request.effort.as_deref(),
            model: launch_model,
        };
        extra.extend(
            crate::acp_manifest::launch_for(manifest, &values)
                .map_err(|e| error(ErrorCode::InvalidInput, &e.to_string(), e.reason))?
                .env,
        );
    }
    // After the secret registry: a login home is a path, not a credential, so
    // it stays out of the held set and remains visible in diagnostics.
    if transport
        .manifest
        .as_ref()
        .is_none_or(|m| m.login.linux_dir.is_none())
        && let Some(login) = crate::account_login::resolve_account_login_env(
            &request.runtime_id,
            &request.account_login_ref,
        )?
    {
        extra.extend(login);
    }
    let held = Arc::new(Mutex::new(registry));
    let spawn = ProcessSpawnRequest {
        command: transport.config.command.clone(),
        argv,
        cwd: transport.config.cwd.clone(),
        environment: wefton_contracts::child_env::allowlisted_env(
            &transport.parent,
            &extra,
            &wefton_contracts::child_env::LOGIN_XDG_DIR_NAMES
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>(),
            &[],
        )?,
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: request.cancellation_ref.clone(),
            phase: "runtime_open".into(),
            remaining_ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let process: Arc<dyn ProcessPort> = match &request.retained_backend {
        Some(binding) => Arc::new(crate::retained_process::RetainedProcess::new(
            binding.clone(),
            transport.process.clone(),
            request,
            &request.plugin_version,
        )?),
        None => transport.process.clone(),
    };
    let stderr_held = held.clone();
    let mut stderr = wefton_foundation::redact::redaction_stream();
    let client = rpc_client::spawn_stdio_client(
        process,
        &spawn,
        &RpcClientOptions {
            request_timeout_ms: rpc_client::default_request_timeout_ms(),
            drain_timeout_ms: rpc_client::default_drain_timeout_ms(),
        },
        Box::new(|_| {}),
        Box::new(move |text| {
            let _ = wefton_foundation::redact::scrub_secret_chunk(
                &mut stderr,
                &text,
                &lock(&stderr_held),
            );
        }),
        true,
    )?;
    let mut driver = Driver::new(
        client,
        &AcpDriverOptions {
            client_info: None,
            steer_via: None,
            steer_acceptance_ms: transport.config.steer_acceptance_ms,
            usage_sources: transport.config.usage_sources.clone(),
        },
        held,
    );
    let writable = request.write_access != RuntimeWriteAccess::Read
        && request.scope.mode != RuntimeWriteAccess::Read;
    // Known from the launch that was really used: the retained tree
    // verified as outer bubblewrap, not from a setting or a path.
    let sandboxed = request
        .retained_backend
        .as_ref()
        .is_some_and(|bound| bound.backend().outer_bubblewrap_verified(bound.started()));
    let no_ask_launch_switch = transport
        .manifest
        .as_ref()
        .is_some_and(|m| m.launch.sandboxed_args.is_some());
    driver.install_permissions(
        PermissionGate {
            allow_all_permissions: writable && transport.config.allow_all_permissions,
            write: writable && transport.config.write,
            permission_mode: transport.config.permission_mode.clone(),
        },
        transport.roots.clone(),
        transport.observer.clone(),
        request.runtime_id.clone(),
        sandboxed,
        no_ask_launch_switch,
    );
    Ok(driver)
}

#[cfg(test)]
mod effort_diagnostic_tests {
    #[test]
    fn invalid_effort_diagnostic_never_contains_supplied_value() {
        let supplied = "synthetic-supplied-effort-value-12345";
        let err =
            super::validate_effort(None, None, "openai.codex", Some(supplied), &[]).unwrap_err();
        assert!(!format!("{err:?} {}", err.message).contains(supplied));
        assert_eq!(
            err.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "invalid_effort".into()
            ))
        );
    }
}

#[cfg(test)]
mod restart_argv_tests {
    #[test]
    fn restart_replaces_resolved_effort_forms() {
        // Resolved single-token form rebuilds in its own mapped form.
        let argv = vec!["--acp".to_string(), "--effort=low".to_string()];
        assert_eq!(
            super::restart_argv(argv, Some("high")),
            vec!["--acp".to_string(), "--effort=high".to_string()]
        );
        // Template pair form substitutes instead of vanishing.
        let argv = vec![
            "acp".to_string(),
            "-c".to_string(),
            "reasoning_effort={effort}".to_string(),
        ];
        assert_eq!(
            super::restart_argv(argv, Some("high")),
            vec![
                "acp".to_string(),
                "-c".to_string(),
                "reasoning_effort=high".to_string()
            ]
        );
        let argv = vec![
            "acp".to_string(),
            "-c".to_string(),
            "reasoning_effort=<tier>".to_string(),
        ];
        assert_eq!(
            super::restart_argv(argv, Some("high")),
            vec![
                "acp".to_string(),
                "-c".to_string(),
                "reasoning_effort=high".to_string()
            ]
        );
        let argv = vec![
            "-c".to_string(),
            "reasoning_effort=low".to_string(),
            "--acp".to_string(),
        ];
        assert_eq!(
            super::restart_argv(argv.clone(), Some("high")),
            vec![
                "--acp".to_string(),
                "-c".to_string(),
                "reasoning_effort=high".to_string()
            ]
        );
        assert_eq!(super::restart_argv(argv, None), vec!["--acp".to_string()]);
    }
}

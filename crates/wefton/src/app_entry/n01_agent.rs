use super::dispatch_choice::{self, ChoiceInputs, Explicit};
use super::flag_pairs::{agent_pairs, take_switch};
use wefton_feature_ports::agents::{AgentService, SpawnRequest};
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_feature_ports::sessions::AskRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

trait Steps {
    fn spawn(
        &self,
        request: &SpawnRequest,
        request_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError>;
    fn begin_ask(&self, request: &AskRequest) -> Result<JsonValue, WeftonError>;
    /// The review plan of the task just given out, before its turn runs.
    fn plan(&self, _inputs: &Inputs, _task_id: &str, _agent_id: &str) -> Result<(), WeftonError> {
        Ok(())
    }

    fn after_spawn(&self, _request: &SpawnRequest, _agent_id: &str) -> Result<(), WeftonError> {
        Ok(())
    }
    /// Refuses a spawn whose first turn would have no sender; `Some` is the
    /// sender the ask is given.
    fn ensure_sender(&self, _inputs: &Inputs) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }
    fn actor_record(&self, _agent_id: &str, _project: &str) -> Option<JsonValue> {
        None
    }
    fn choice_inputs(&self) -> Option<&ChoiceInputs> {
        None
    }
    fn tty(&self) -> bool {
        false
    }
    /// The seat roster for the one name-to-id turn below; `None` keeps
    /// the actor as typed (test doubles without seats).
    fn agents(&self) -> Option<&dyn AgentService> {
        None
    }
}

/// The one name-to-id turn of this entry: a seat name in `--actor`
/// becomes `agent:<id>` before admission, the spawn request, the first
/// ask, the ledger and the seat copy see it, so the audit, the claim and
/// every row behind them hold the true id. Humans, ids and unresolvable
/// references pass through unchanged, and the checks then refuse exactly
/// as before.
fn canonical_inputs(agents: &dyn AgentService, inputs: &mut Inputs) {
    inputs.actor = crate::n01_commands::review_support::canonical_actor(
        agents,
        &inputs.actor,
        Some(&inputs.project),
    );
}

fn admit_actor(steps: &dyn Steps, inputs: &Inputs) -> Result<(), WeftonError> {
    let record = wefton_policy_rules::rbac::agent_id_of(&inputs.actor)
        .and_then(|id| steps.actor_record(&id, &inputs.project));
    if wefton_agents::agent_dispatch::actor_record_admits(
        record.as_ref(),
        &inputs.actor,
        "agent.spawn",
        &inputs.project,
    ) {
        Ok(())
    } else {
        // Same stable reason as the launch check's sender condition.
        let mut error = invalid(
            if cfg!(windows) {
                "actor must be a human principal / 操作者必須是人類"
            } else {
                "actor must be a human principal"
            }
            .into(),
        );
        error.details.insert(
            "reason".into(),
            JsonValue::String("sender_unresolved".into()),
        );
        Err(error)
    }
}

pub(crate) type Spawner<'a> =
    &'a dyn Fn(&SpawnRequest, Option<&str>) -> Result<JsonValue, WeftonError>;

pub(crate) type LeadStep<'a> = &'a dyn Fn(&SpawnRequest, &str) -> Result<(), WeftonError>;

struct Wired<'a> {
    agents: &'a dyn AgentService,
    spawner: Option<Spawner<'a>>,
    lead: Option<LeadStep<'a>>,
    choice: Option<&'a ChoiceInputs>,
    tty: bool,
}

impl Steps for Wired<'_> {
    fn spawn(
        &self,
        request: &SpawnRequest,
        request_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        if let Some(spawner) = self.spawner {
            return spawner(request, request_id);
        }
        match request_id {
            Some(id) => self.agents.spawn_agent_for_request(request, id),
            None => self.agents.spawn_agent(request),
        }
    }
    fn begin_ask(&self, request: &AskRequest) -> Result<JsonValue, WeftonError> {
        self.agents.begin_ask(request)
    }
    fn plan(&self, inputs: &Inputs, task_id: &str, agent_id: &str) -> Result<(), WeftonError> {
        self.agents.plan_leader_task(
            &inputs.project,
            task_id,
            agent_id,
            &inputs.actor,
            inputs.tier.as_deref(),
        )
    }
    fn after_spawn(&self, request: &SpawnRequest, agent_id: &str) -> Result<(), WeftonError> {
        match self.lead {
            Some(lead) => lead(request, agent_id),
            None => Ok(()),
        }
    }
    fn ensure_sender(&self, inputs: &Inputs) -> Result<Option<String>, WeftonError> {
        super::spawn_sender::settle(
            self.agents,
            &super::spawn_sender::Wanted {
                from: inputs.from.as_deref(),
                request_id: inputs.request_id.as_deref(),
                actor: &inputs.actor,
                project: &inputs.project,
                takes_lead: inputs.role == "leader" && self.lead.is_some(),
            },
        )
    }
    fn actor_record(&self, agent_id: &str, project: &str) -> Option<JsonValue> {
        // One word for one thing: the guide's seat name counts as the actor.
        // Scoped to the project, so the same name in another project neither
        // admits here nor turns ambiguous; anything unresolved falls back to
        // the id lookup it replaced.
        let id = self
            .agents
            .resolve_agent_id(agent_id, Some(project))
            .unwrap_or_else(|_| agent_id.to_owned());
        self.agents.get_agent(&id).ok()
    }
    fn choice_inputs(&self) -> Option<&ChoiceInputs> {
        self.choice
    }
    fn tty(&self) -> bool {
        self.tty
    }
    fn agents(&self) -> Option<&dyn AgentService> {
        Some(self.agents)
    }
}

fn invalid(message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: Default::default(),
    }
}

struct Inputs {
    project: String,
    actor: String,
    name: String,
    role: String,
    runtime: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    task_text: String,
    from: Option<String>,
    request_id: Option<String>,
    author_runtime: Option<String>,
    /// Create the seat and queue no first turn.
    seat: bool,
    /// A `--task-text` was given; a seat or reviewer says it was not queued.
    text_given: bool,
    tier: Option<String>,
}

impl Inputs {
    fn needs_sender(&self, ledger: bool) -> bool {
        !self.seat || self.from.is_some() || ledger
    }
}

fn parse_inputs(argv: &[String], context: &GlobalContext) -> Result<Inputs, WeftonError> {
    let (seat, argv) = take_switch(argv, "--seat");
    let pairs = agent_pairs(
        &argv,
        |name| flags::find(flags::AGENT_SPAWN, name).is_some(),
        invalid,
    )?;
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
    let actor = need(
        get("actor").or_else(|| context.actor.clone()),
        "actor (--actor or the selected actor)",
    )?;
    let role = get("role").unwrap_or_else(|| "worker".to_string());
    let name = match get("name") {
        Some(name) => name,
        None if role == "leader" => "leader".to_string(),
        None => return Err(invalid("missing input: name (--name)".into())),
    };
    // A reviewer is bound to the task it reviews by the later review
    // request, so spawn does not need a title for it; the ask still
    // needs a non-empty text, derived here when neither title nor
    // task-text was given. A leader seat starts no runtime program and
    // accepts `--role leader` without `--name` or `--task-title`. Every
    // other role keeps the title requirement.
    let task_title = get("task-title");
    if pairs
        .iter()
        .any(|(key, value)| key == "task-text" && value.trim().is_empty())
    {
        return Err(invalid(
            "--task-text must contain a brief / --task-text 須包含簡報".into(),
        ));
    }
    if seat && get("task-text").is_some() {
        return Err(invalid(
            "--seat queues no turn; drop --task-text or --seat / --seat 不會排入回合；請拿掉 --task-text 或 --seat".into(),
        ));
    }
    if role != "reviewer" && role != "leader" && !seat {
        need(task_title.clone(), "task title (--task-title)")?;
    }
    let task_text = get("task-text")
        .or(task_title)
        .or_else(|| (seat || role == "leader").then(|| name.clone()))
        .or_else(|| {
            (role == "reviewer")
                .then(|| reviewer_default_task_text(wefton_cli::ui_text::lang()).to_string())
        })
        .ok_or_else(|| invalid("missing input: task title (--task-title)".into()))?;
    wefton_task_rules::brief_cap::validate_brief_text(&task_text)?;
    Ok(Inputs {
        project,
        actor,
        name,
        role,
        runtime: get("runtime"),
        model: get("model"),
        effort: get("effort"),
        task_text,
        from: get("from"),
        request_id: get("request-id"),
        author_runtime: get("author-runtime"),
        seat,
        text_given: get("task-text").is_some(),
        tier: super::n01_ask::checked_tier(
            pairs
                .iter()
                .find(|(name, _)| name == "tier")
                .map(|(_, value)| value.trim().to_owned()),
        )?,
    })
}

fn reviewer_default_task_text(lang: wefton_cli::cli_output::Language) -> &'static str {
    wefton_cli::ui_text::pick_lang(
        lang,
        "Review the assigned work and report the result.",
        "審查指派的工作並回報結果。",
    )
}

pub(super) fn text_of(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn required_text(value: &JsonValue, key: &str, step: &str) -> Result<String, WeftonError> {
    text_of(value, key).ok_or_else(|| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!("{step} returned no {key}"),
        details: Default::default(),
    })
}

fn with_existing(mut error: WeftonError, existing: &[(&str, &str)]) -> WeftonError {
    let listed: Vec<String> = existing
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    error.message = format!("{}; already created: {}", error.message, listed.join(" "));
    for (key, value) in existing {
        error
            .details
            .insert((*key).to_string(), JsonValue::String((*value).to_string()));
    }
    error
}

fn new_request_id() -> Result<String, WeftonError> {
    let id = wefton_foundation::core_ids::new_id("req")?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&id).to_string())
}

pub(crate) fn json_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", other as u32)),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn run(
    argv: &[String],
    context: &GlobalContext,
    steps: &dyn Steps,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    let mut inputs = parse_inputs(argv, context)?;
    if let Some(agents) = steps.agents() {
        canonical_inputs(agents, &mut inputs);
    }
    admit_actor(steps, &inputs)?;
    let request_id = match &inputs.request_id {
        Some(id) => id.clone(),
        None => new_request_id()?,
    };
    submit(inputs, steps, &request_id, None, out)
}

fn submit(
    mut inputs: Inputs,
    steps: &dyn Steps,
    request_id: &str,
    dispatch_id: Option<&str>,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    let lang = wefton_cli::ui_text::lang();
    let source = steps.choice_inputs();
    let choice = if inputs.role == "leader" && (inputs.seat || inputs.runtime.is_none()) {
        // The leader is the person's own agent: no runtime is chosen or
        // checked for its seat; canonicalize an explicitly given id only.
        inputs.runtime = inputs
            .runtime
            .map(|id| wefton_contracts::runtime_list::aliases::canonical_runtime_id(&id));
        None
    } else {
        match source {
            Some(choice_inputs) => {
                let explicit = Explicit {
                    runtime: inputs.runtime.as_deref(),
                    model: inputs.model.as_deref(),
                    effort: inputs.effort.as_deref(),
                };
                let choice = dispatch_choice::choose(
                    choice_inputs,
                    &inputs.role,
                    explicit,
                    inputs.author_runtime.as_deref(),
                    lang.clone(),
                )?;
                inputs.runtime = Some(choice.runtime.clone());
                inputs.model = choice.model.clone();
                inputs.effort = choice.effort.clone();
                Some(choice)
            }
            None => None,
        }
    };
    let spawn = SpawnRequest {
        project_id: inputs.project.clone(),
        role: inputs.role.clone(),
        actor: inputs.actor.clone(),
        runtime: inputs.runtime.clone(),
        parent: None,
        // A reviewer's policy model is applied by the spawn itself, so
        // the seat records it as the policy's, not as asked for.
        model: inputs.model.clone().filter(|_| {
            !(inputs.role == "reviewer"
                && choice
                    .as_ref()
                    .is_some_and(|choice| choice.model_source == dispatch_choice::POLICY))
        }),
        effort: inputs.effort.clone(),
        worktree: None,
        worktree_of: None,
        refs: Vec::new(),
        options: Vec::new(),
        no_create_worktree: false,
        purpose: None,
        name: Some(inputs.name.clone()),
        task_class: None,
    };
    let store = source
        .and_then(|source| source.admissions.state.as_ref())
        .map(|state| state.project_store(&inputs.project))
        .transpose()?;
    let sender = if inputs.needs_sender(dispatch_id.is_some()) {
        steps.ensure_sender(&inputs)?
    } else {
        // An explicit seat queues no turn, so no sender needs to exist yet.
        None
    };
    let spawned = steps.spawn(&spawn, dispatch_id.or(inputs.request_id.as_deref()))?;
    let agent_id = required_text(&spawned, "id", "agent spawn")?;
    let existing = [("agentId", agent_id.as_str())];
    if let (Some(store), Some(choice)) = (store, choice.as_ref())
        && let Some(admission) = choice.admission_value.as_deref()
    {
        super::runtime_reporting::record_assignment(store, &agent_id, &choice.runtime, admission)
            .map_err(|error| with_existing(error, &existing))?;
    }
    steps
        .after_spawn(&spawn, &agent_id)
        .map_err(|error| with_existing(error, &existing))?;
    // A title names a seat; work is what `--task-text` gives. A reviewer gets
    // work only from a review request. Without work no turn is queued.
    if dispatch_id.is_none() && (!inputs.text_given || inputs.role == "reviewer") {
        let fields = choice
            .as_ref()
            .map_or(String::new(), dispatch_choice::json_fields);
        // Only a reviewer can get here with a text.
        let note = if inputs.text_given {
            format!(
                ",\"note\":{}",
                json_text(
                    "a reviewer gets work from review requests; the task text was not queued / 審查者的工作來自審查請求；任務文字未排入"
                )
            )
        } else {
            String::new()
        };
        // A seat names its assignment on the TTY like the task
        // flow does, so TTY-only readers learn it too.
        if let Some(choice) = choice.as_ref().filter(|_| steps.tty()) {
            out(dispatch_choice::human_line(choice, lang.clone()));
        }
        out(format!(
            "{{\"agentId\":{},\"requestId\":{},\"seat\":true{note}{fields}}}",
            json_text(&agent_id),
            json_text(request_id),
        ));
        return Ok(0);
    }
    let began = steps
        .begin_ask(&AskRequest {
            routing: None,
            agent: agent_id.clone(),
            text: inputs.task_text.clone(),
            actor: inputs.actor.clone(),
            project_id: Some(inputs.project.clone()),
            from: sender.or_else(|| inputs.from.clone()),
            request_id: Some(request_id.into()),
            task: None,
            task_assign: true,
            task_tier: inputs.tier.clone(),
            write: inputs.role != "integrator",
            model: choice.as_ref().and_then(|value| value.model.clone()),
            effort: choice.as_ref().and_then(|value| value.effort.clone()),
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            kind: None,
            files: Vec::new(),
        })
        .map_err(|error| with_existing(error, &existing))?;
    let run_id = required_text(&began, "runId", "ask begin")
        .map_err(|error| with_existing(error, &existing))?;
    let task_id = required_text(&began, "taskId", "ask begin")
        .map_err(|error| with_existing(error, &existing))?;
    steps
        .plan(&inputs, &task_id, &agent_id)
        .map_err(|error| with_existing(error, &existing))?;
    let mut fields = choice
        .as_ref()
        .map_or(String::new(), dispatch_choice::json_fields);
    if let Some(id) = dispatch_id {
        fields.push_str(&format!(",\"dispatchId\":{}", json_text(id)));
    }
    if let Some(choice) = choice.as_ref().filter(|_| steps.tty()) {
        out(dispatch_choice::human_line(choice, lang.clone()));
    }
    out(format!(
        "{{\"agentId\":{},\"taskId\":{},\"requestId\":{},\"runId\":{}{fields}}}",
        json_text(&agent_id),
        json_text(&task_id),
        json_text(request_id),
        json_text(&run_id),
    ));
    Ok(0)
}

#[cfg(target_os = "linux")]
pub(crate) fn admit_first_turn(
    argv: &[String],
    context: &GlobalContext,
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<Option<Box<dyn wefton_state_ports::host_work::WorkGuard>>, WeftonError> {
    let inputs = parse_inputs(argv, context)?;
    if !cfg!(feature = "stall-zero-a") && (!inputs.text_given || inputs.role == "reviewer") {
        return Ok(None);
    }
    state.project_store(&inputs.project)?.begin_host_work(
        wefton_state_ports::host_work::WorkKind::Turn,
        inputs.request_id.as_deref().unwrap_or(&inputs.name),
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn copy_candidate(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
) -> Result<Option<crate::worker_copy::Seat>, WeftonError> {
    let mut inputs = parse_inputs(argv, context)?;
    canonical_inputs(agents, &mut inputs);
    if inputs.role != "worker" || !wefton_agents::agent_lifecycle::valid_agent_name(&inputs.name) {
        return Ok(None);
    }
    let steps = Wired {
        agents,
        spawner: None,
        lead: None,
        choice: None,
        tty: false,
    };
    admit_actor(&steps, &inputs)?;
    // Keep the normal sender refusal ahead of any detached work.
    if inputs.needs_sender(super::constructors::dispatch_work_enabled()) {
        steps.ensure_sender(&inputs)?;
    }
    let bindings = serde_json::json!([
        &inputs.project,
        &inputs.actor,
        &inputs.name,
        &inputs.runtime,
        &inputs.model,
        &inputs.effort,
        &inputs.task_text,
        &inputs.from,
        &inputs.author_runtime,
        inputs.seat,
        inputs.text_given,
        &inputs.tier,
    ]);
    let intent = wefton_foundation::sha256_hex::sha256_hex(bindings.to_string().as_bytes());
    Ok(Some(crate::worker_copy::Seat {
        intent,
        project: inputs.project,
        name: inputs.name,
        actor: inputs.actor,
        request_id: inputs.request_id,
    }))
}

pub(crate) fn dispatch(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    run(
        argv,
        context,
        &Wired {
            agents,
            spawner: None,
            lead: None,
            choice: None,
            tty: false,
        },
        out,
    )
}

pub(crate) fn dispatch_with_spawner(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    spawner: Spawner<'_>,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    dispatch_with_leadership(argv, context, agents, spawner, None, out)
}

pub(crate) fn dispatch_with_leadership(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    spawner: Spawner<'_>,
    lead: Option<LeadStep<'_>>,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    run(
        argv,
        context,
        &Wired {
            agents,
            spawner: Some(spawner),
            lead,
            choice: None,
            tty: false,
        },
        out,
    )
}

pub(crate) fn dispatch_with_choice(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    spawner: Spawner<'_>,
    lead: Option<LeadStep<'_>>,
    choice: &ChoiceInputs,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    run(
        argv,
        context,
        &Wired {
            agents,
            spawner: Some(spawner),
            lead,
            choice: Some(choice),
            tty: std::io::IsTerminal::is_terminal(&std::io::stdout()),
        },
        out,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_with_ledger(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    spawner: Spawner<'_>,
    lead: Option<LeadStep<'_>>,
    choice: &dyn Fn() -> Result<ChoiceInputs, WeftonError>,
    state: &dyn wefton_state_ports::store::StatePorts,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    use wefton_contracts::stall_zero::{
        ADMISSION_MAX_MS, DispatchOrigin, DispatchPhase, DispatchV1,
    };
    use wefton_state_ports::stall_zero::DispatchLedger;

    let mut inputs = parse_inputs(argv, context)?;
    canonical_inputs(agents, &mut inputs);
    let steps = Wired {
        agents,
        spawner: Some(spawner),
        lead,
        choice: None,
        tty: std::io::IsTerminal::is_terminal(&std::io::stdout()),
    };
    admit_actor(&steps, &inputs)?;
    let project = inputs.project.clone();
    let store = state.project_store(&project)?;
    let ledger = DispatchLedger::new(store, &project);
    let now = super::n01_ask::dispatch_time(clock.now());
    let id = wefton_foundation::core_ids::new_id("dispatch")?;
    let intent = serde_json::json!([
        &inputs.name,
        &inputs.role,
        &inputs.runtime,
        &inputs.model,
        &inputs.effort,
        &inputs.task_text,
        &inputs.from,
        &inputs.author_runtime
    ])
    .to_string();
    let dispatch = ledger.reserve(
        DispatchV1 {
            project: inputs.project.clone(),
            dispatch_id: wefton_foundation::core_ids::opaque_id_text(&id).into(),
            request_id: match &inputs.request_id {
                Some(id) => id.clone(),
                None => new_request_id()?,
            },
            intent_digest: wefton_foundation::sha256_hex::sha256_hex(intent.as_bytes()),
            requester: inputs.actor.clone(),
            target: inputs.name.clone(),
            task_id: None,
            message_id: None,
            run_id: None,
            model: inputs.model.clone(),
            effort: inputs.effort.clone(),
            parent_id: None,
            origin: DispatchOrigin::SpawnTask,
            grant_requirement: None,
            created_at: now,
            admit_by: now.saturating_add(ADMISSION_MAX_MS),
            generation: 1,
            phase: DispatchPhase::Reserved,
        },
        Vec::new(),
    )?;
    let correlate = |error| super::n01_ask::with_dispatch_ids(&dispatch, error);
    if dispatch.phase == DispatchPhase::Ended {
        return Err(correlate(WeftonError {
            code: ErrorCode::Conflict,
            message: "dispatch already ended; use wefton wait with the returned ID".into(),
            details: Default::default(),
        }));
    }
    if dispatch.phase != DispatchPhase::Reserved {
        let run = store
            .get("runs", &dispatch.dispatch_id)
            .map_err(correlate)?
            .ok_or_else(|| correlate(invalid("spawn dispatch is missing its bound run".into())))?;
        let field = |key| match run.fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        };
        if field("runId") != dispatch.run_id.as_deref()
            || field("actor") != Some(dispatch.requester.as_str())
            || field("requestMessageId") != dispatch.message_id.as_deref()
        {
            return Err(correlate(invalid(
                "spawn dispatch run binding is invalid".into(),
            )));
        }
        let mut replay = serde_json::json!({
            "dispatchId": dispatch.dispatch_id,
            "requestId": dispatch.request_id,
            "runId": dispatch.run_id,
            "agentId": field("agentId"),
            "taskId": field("taskId"),
        });
        if let Some(agent) = field("agentId")
            && let Some(row) = store.get("agents", agent).map_err(correlate)?
            && let Some(JsonValue::Object(record)) = row.fields.get("choiceRecord")
        {
            replay_choice_fields(record, &mut replay);
        }
        if let Some(agent) = field("agentId")
            && let Some(snapshot) = store.get("agent-admissions", agent).map_err(correlate)?
        {
            for key in [
                "runtime_tier",
                "runtime_admission",
                "warning_en",
                "warning_zh_tw",
            ] {
                if let Some(JsonValue::String(value)) = snapshot.fields.get(key) {
                    replay[key] = value.as_str().into();
                }
            }
            if let Some(JsonValue::String(runtime)) = snapshot.fields.get("runtimeId") {
                replay["runtime"] = runtime.as_str().into();
                if steps.tty()
                    && let (Some(en), Some(zh)) = (
                        replay["warning_en"].as_str(),
                        replay["warning_zh_tw"].as_str(),
                    )
                {
                    let warning =
                        wefton_cli::ui_text::pick_lang(wefton_cli::ui_text::lang(), en, zh);
                    out(format!(
                        "{runtime} (community / unverified 社群／未驗證) {warning}"
                    ));
                }
            }
        }
        out(replay.to_string());
        return Ok(0);
    }
    let result = (|| {
        let choice = choice()?;
        let selected = Wired {
            choice: Some(&choice),
            ..steps
        };
        submit(
            inputs,
            &selected,
            &dispatch.request_id,
            Some(&dispatch.dispatch_id),
            out,
        )
    })();
    result.map_err(|error| super::n01_ask::finish_preflight(&ledger, &dispatch, clock.now(), error))
}

/// The replay carries the model/effort ledger, not only the
/// admission snapshot, so a re-read sees what the run chose.
fn replay_choice_fields(
    record: &std::collections::BTreeMap<String, JsonValue>,
    replay: &mut serde_json::Value,
) {
    for key in ["model", "effort", "reason"] {
        match record.get(key) {
            Some(JsonValue::String(text)) => {
                replay[key] = serde_json::Value::String(text.clone());
            }
            Some(JsonValue::Null) => {
                replay[key] = serde_json::Value::Null;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "n01_agent_tests.rs"]
mod tests;

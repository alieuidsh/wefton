use std::collections::BTreeMap;
use wefton_cli::cli_output::Language;
use wefton_cli::ui_text::pick_lang;
use wefton_contracts::proto_vocab::PluginState;
use wefton_contracts::runtime_list::aliases::canonical_runtime_id;
use wefton_contracts::runtime_list::vendor::{Vendor, unknown_vendor_sentence};
use wefton_feature_ports::launch_judge::plan;
use wefton_feature_ports::launch_plan::{ValueSource, in_order};
use wefton_feature_ports::models::SpawnModelPolicy;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::FilesystemPort;

pub(crate) const FLAG: &str = "flag";
pub(crate) const AGENT: &str = "agent";
pub(crate) const POLICY: &str = "policy";
pub(crate) const DEFAULT: &str = "default";
const POLICY_FALLBACK: &str = "policy_fallback";

pub(crate) struct ChoiceInputs {
    pub(crate) policy: SpawnModelPolicy,
    pub(crate) ready: Vec<String>,
    /// Actual admission value per runtime id, from the admission
    /// records (never derived from the id prefix). Empty in unit tests.
    pub(crate) admissions: Admissions,
}

type Admission = Result<Option<String>, WeftonError>;
#[derive(Default)]
pub(crate) struct Admissions {
    pub(super) state: Option<std::sync::Arc<dyn wefton_state_ports::store::StatePorts>>,
    rows: BTreeMap<String, std::sync::OnceLock<Admission>>,
}
impl Admissions {
    pub(crate) fn get(&self, id: &str) -> Option<&Admission> {
        let state = self.state.as_ref()?;
        Some(
            self.rows
                .get(id)?
                .get_or_init(|| super::runtime_reporting::admission(state.as_ref(), id)),
        )
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Explicit<'a> {
    pub(crate) runtime: Option<&'a str>,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
}

/// A filled model, effort pair with their sources, plus the start's own
/// "not checked" note when the model was accepted without a fact saying yes.
/// The model is `None` when nobody chose one: the empty string never
/// means unnamed here.
type FilledModel = (
    Option<String>,
    &'static str,
    Option<String>,
    &'static str,
    Option<String>,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) runtime: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) runtime_source: &'static str,
    pub(crate) model_source: &'static str,
    pub(crate) effort_source: &'static str,
    /// The start's own "not checked" note when the model was accepted
    /// without a fact saying yes (no list, an old list, a community
    /// program): not known is not no, and the spawn says so.
    pub(crate) not_checked: Option<String>,
    pub(crate) same_vendor_fallback: bool,
    /// Bilingual Unknown-vendor note (`en / zh`), when an unknown
    /// vendor left a reviewer candidate out.
    pub(crate) unknown_vendor_note: Option<String>,
    /// Actual admission value from the record, when known.
    pub(crate) admission_value: Option<String>,
}

/// Keep failures scoped to the selected runtime. Legacy Ready rows without
/// admission evidence carry no label and cannot authorize a launch.
pub(crate) fn production_inputs(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    policy: SpawnModelPolicy,
    project: Option<&str>,
) -> Result<ChoiceInputs, WeftonError> {
    let mut ready = ready_runtimes(state.filesystem())?;
    let consent = state
        .filesystem()
        .bound_data_root()
        .ok()
        .and_then(|root| super::paid_models::stored_consent(&root));
    super::paid_models::filter(consent, &mut ready, state.filesystem(), project);
    let admissions = Admissions {
        state: Some(state),
        rows: ready
            .iter()
            .map(|id| (id.clone(), std::sync::OnceLock::new()))
            .collect(),
    };
    Ok(ChoiceInputs {
        ready,
        policy,
        admissions,
    })
}

fn evidence(inputs: &ChoiceInputs, id: &str) -> Result<Option<String>, WeftonError> {
    match inputs.admissions.get(id) {
        Some(value) => value.clone(),
        None if id.starts_with("unverified.") => Err(refusal(
            "selected_launch_unverified",
            "Missing community admission / 缺少社群驗證紀錄".into(),
        )),
        None => Ok(None),
    }
}

pub(crate) fn ready_runtimes(fs: &dyn FilesystemPort) -> Result<Vec<String>, WeftonError> {
    Ok(wefton_plugins::registry::n01_registry_file::inventory(fs)?
        .into_iter()
        .filter(|entry| entry.state == PluginState::Ready)
        .map(|entry| entry.id)
        .collect())
}

fn policy_key<'a>(policy: &SpawnModelPolicy, runtime: &'a str) -> &'a str {
    if policy.assignments.contains_key(runtime)
        || policy.catalog.iter().any(|r| r.runtime == runtime)
    {
        runtime
    } else {
        runtime.rsplit('.').next().unwrap_or(runtime)
    }
}

fn has_role(policy: &SpawnModelPolicy, runtime: &str, role: &str) -> bool {
    policy
        .assignments
        .get(policy_key(policy, runtime))
        .is_some_and(|roles| roles.contains_key(role))
}

/// A ready `unverified.*` runtime is community; it is never
/// auto-selected. It may only appear when policy assignments explicitly
/// name this exact id (FLAG `--runtime` selection bypasses ordered_ready).
fn auto_selectable(inputs: &ChoiceInputs, id: &str, role: &str) -> bool {
    let community = id.starts_with("unverified.");
    // Community opt-in needs the EXACT id assigned to THIS
    // role; a suffix key or a worker-only assignment never selects it.
    !community || (inputs.policy.assignments.contains_key(id) && has_role(&inputs.policy, id, role))
}

fn ordered_ready(inputs: &ChoiceInputs, role: &str) -> Vec<String> {
    use wefton_contracts::runtime_list::aliases::launch_supported;
    let policy = &inputs.policy;
    let os = std::env::consts::OS;
    // Whatever spawn accepts can start: runtimes this release cannot
    // launch on this system are never auto-selected.
    let ready: Vec<&String> = inputs
        .ready
        .iter()
        .filter(|id| launch_supported(id, os))
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: &String| {
        if !out.contains(id) {
            out.push(id.clone());
        }
    };
    for key in policy.assignments.keys() {
        for id in ready.iter().filter(|id| {
            policy_key(policy, id) == key && (!id.starts_with("unverified.") || key == **id)
        }) {
            if has_role(policy, id, role) {
                push(id);
            }
        }
    }
    for row in &policy.catalog {
        for id in ready
            .iter()
            .filter(|id| policy_key(policy, id) == row.runtime)
            .filter(|id| auto_selectable(inputs, id, role))
        {
            push(id);
        }
    }
    for id in ready.iter().filter(|id| auto_selectable(inputs, id, role)) {
        push(id);
    }
    out
}

fn refusal(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message,
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.into()))]),
    }
}

pub(crate) fn no_runtime(lang: Language) -> WeftonError {
    refusal(
        "dispatch_no_runtime",
        pick_lang(
            lang.clone(),
            "dispatch_no_runtime: no READY runtime to dispatch to; run setup to make one ready",
            "dispatch_no_runtime：沒有可派工的 READY 執行環境；請先執行 setup 讓一個執行環境就緒",
        )
        .to_string(),
    )
}

pub(crate) fn no_model(lang: Language, runtime: &str) -> WeftonError {
    if runtime == "pi.pi" {
        // pi models are the person's own routes, not synced catalog
        // entries: maintenance cannot bring them.
        let text = pick_lang(
            lang.clone(),
            "dispatch_no_model: pi turns run on an API route, but none is stored; run `wefton api-route set --provider <id> --actor human:<name>`",
            "dispatch_no_model：pi 回合使用 API 路由，但尚未儲存；請執行 `wefton api-route set --provider <id> --actor human:<名稱>`",
        );
        return refusal("dispatch_no_model", text.to_string());
    }
    let repair = super::model_sync_repair::command();
    let en = format!(
        "dispatch_no_model: the catalog has no model for runtime {{runtime}}; run `{repair}` to sync the catalog"
    );
    let zh = format!(
        "dispatch_no_model：執行環境 {{runtime}} 在模型目錄中沒有模型；請執行 `{repair}` 同步模型目錄"
    );
    let text = pick_lang(lang.clone(), &en, &zh);
    refusal("dispatch_no_model", text.replace("{runtime}", runtime))
}

fn ambiguous_model(lang: Language, routes: &[String]) -> WeftonError {
    let text = pick_lang(
        lang.clone(),
        "dispatch_model_ambiguous: pi turns need one route: pass --model <route> (stored: {routes})",
        "dispatch_model_ambiguous：pi 回合需要指定一個路由：請用 --model <路由>（已儲存：{routes}）",
    );
    refusal(
        "dispatch_model_ambiguous",
        text.replace("{routes}", &routes.join(", ")),
    )
}

/// ACP manifest facts for the one start function: the live levels the
/// last probe stored for the chosen model are the offered set, the
/// manifest's list only where nothing was probed. Shipped runtimes
/// resolve from their embedded manifest, community runtimes from the
/// admitted manifest in this data dir; other runtimes take none.
pub(crate) fn acp_facts_for(
    inputs: &ChoiceInputs,
    runtime: &str,
    model: Option<&str>,
) -> Result<wefton_contracts::launch_answer::AcpInput, WeftonError> {
    use wefton_contracts::acp_live_facts::acp_input_for;
    use wefton_contracts::launch_answer::AcpInput;
    if !wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime) {
        return Ok(AcpInput::NotAcp);
    }
    let Some(state) = inputs.admissions.state.as_deref() else {
        // No state to read: the embedded manifest with no stored rows
        // (shipped), or an unreadable manifest (community).
        return Ok(acp_input_for(
            std::env::consts::OS,
            runtime,
            None,
            &[],
            model,
        ));
    };
    acp_facts_for_state(state, runtime, model)
}

/// `set-model` on a community seat asks its manifest too: what is
/// written must be what the program's own command takes.
pub(crate) fn check_community_choice(
    state: &dyn wefton_state_ports::store::StatePorts,
    agent: &JsonValue,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(), WeftonError> {
    let field = |key: &str| match agent {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
            _ => None,
        },
        _ => None,
    };
    let Some(runtime) = field("runtimePluginId") else {
        return Ok(());
    };
    if model.is_none() && effort.is_none() {
        return Ok(());
    }
    // `runtime-default` names no model, like at the start: a
    // models:none manifest takes it with the effort it offers.
    let written = in_order(model, field("modelId"), None, None)
        .map(|(model, _)| model)
        .filter(|model| *model != "runtime-default");
    // No readable manifest is no fact: the turn's own start decides.
    // The stored probe for the written model rules, like at open.
    let Ok(acp) = acp_facts_for_state(state, runtime, written) else {
        return Ok(());
    };
    let wefton_contracts::launch_answer::AcpInput::Facts(acp) = acp else {
        return Ok(());
    };
    // The verdict the service reaches: a written effort is judged
    // strictly, with the seat's; otherwise the stored level, else the
    // cleared state the service falls back to. Only what refuses in
    // both states refuses here, so this pre-check never dead-ends a
    // command the service would take.
    let judge = |effort: Option<&str>| {
        wefton_contracts::launch_answer::check_manifest_choice(
            &acp.offered_efforts,
            acp.static_models.as_deref(),
            acp.models_none,
            acp.model_required,
            acp.effort_required,
            written,
            effort,
        )
    };
    let stored = if effort.is_none() {
        field("effort")
    } else {
        None
    };
    let report = |reason: &str| {
        refusal(
            reason,
            "the community runtime's manifest does not take this model or effort / 社群執行環境的設定不接受此模型或強度"
                .to_owned(),
        )
    };
    match judge(effort.or(stored)) {
        Ok(()) => Ok(()),
        Err(first) => {
            if stored.is_none() {
                return Err(report(first));
            }
            judge(None).map_err(report)
        }
    }
}

/// Same, from a state handle directly (dispatch plan and launch). The
/// chosen model selects the stored row, like the open check.
pub(crate) fn acp_facts_for_state(
    state: &dyn wefton_state_ports::store::StatePorts,
    runtime: &str,
    model: Option<&str>,
) -> Result<wefton_contracts::launch_answer::AcpInput, WeftonError> {
    use wefton_contracts::acp_live_facts::{LiveManifest, acp_input_for};
    use wefton_contracts::launch_answer::{AcpInput, CatalogRow};
    if !wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime) {
        return Ok(AcpInput::NotAcp);
    }
    // At launch the plan must exist: a community runtime without a
    // checked plan cannot start, so its error refuses. The stored probe
    // for this model rules, like the plan that chose it.
    let community: Option<LiveManifest> = if runtime.starts_with("unverified.") {
        let root = state.filesystem().bound_data_root()?;
        let manifest = super::runtime_launch::checked_plan(
            state,
            &root.to_string_lossy(),
            runtime,
            std::time::SystemTime::now(),
        )?
        .manifest;
        Some(wefton_transports::acp_manifest::live_manifest_shape(
            &manifest,
        ))
    } else {
        None
    };
    // The stored probe rules here too, not only at open: what the last
    // probe stored for this model is what the core judges. Without a
    // list the manifest counts, as before.
    let rows: Vec<CatalogRow> = policy_catalog_rows(state)
        .into_iter()
        .map(|entry| CatalogRow {
            model: entry.model.clone(),
            cli_id: entry.cli_id.clone(),
            efforts: entry.efforts.clone(),
            namespace: entry.cli.clone(),
        })
        .collect();
    Ok(acp_input_for(
        std::env::consts::OS,
        runtime,
        community.as_ref(),
        &rows,
        model,
    ))
}

/// The stored catalog rows the probe wrote, for the one builder. No
/// rows, no match, or an unreadable policy means no list: the manifest
/// rules. Rows a replaced binary or a changed sign-in left behind do
/// not speak either: only the program and login in place vouch.
fn policy_catalog_rows(
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Vec<wefton_model_rules::model_policy::CatalogEntry> {
    let Ok(Some(row)) = state.store().get("model-policy", "policy") else {
        return Vec::new();
    };
    let catalog =
        wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(row.fields))
            .map(|policy| policy.catalog)
            .unwrap_or_default();
    super::live_efforts::retain_current_entries(catalog, state)
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn reviewer_default(
    policy: &SpawnModelPolicy,
    runtime: &str,
    key: &str,
    effort: Option<&str>,
    has_author: bool,
) -> Option<wefton_dispatcher_rules::route::Routed> {
    use wefton_contracts::review_choice::StoredAnswer;
    use wefton_dispatcher_rules::difficulty::Tier;
    use wefton_dispatcher_rules::route::{
        CatalogModel, RouteOutcome, is_placeholder, reviewer_for, row_class,
    };

    let rows: Vec<_> = policy
        .catalog
        .iter()
        .filter(|row| row.runtime == key && !is_placeholder(&row.model))
        .filter(|row| {
            effort.is_none_or(|want| {
                row.efforts
                    .iter()
                    .any(|value| value.eq_ignore_ascii_case(want))
            })
        })
        .map(|row| CatalogModel {
            runtime: runtime.to_owned(),
            model: row.model.clone(),
            class: row.tier.clone(),
            efforts: row.efforts.clone(),
            effort_required: wefton_contracts::runtime_list::aliases::launch_requires_effort(
                runtime,
            ),
            is_main_model: false,
            available: true,
            load_count: 0,
            quota_pct: None,
            hold: None,
            blocked_hours_left: None,
            cost_rank: 2,
            pace_allowance: None,
            pace_hours_left: None,
            pace_remaining: None,
            pace_window: None,
            pace_unknown_why: None,
        })
        .filter(|row| has_author || row_class(row) == "top")
        .collect();
    // A review requested for an author can fall back to a working model.
    // An unnamed seat only has a recommendation when the catalog offers a top reviewer.
    let tiers: &[Tier] = if has_author {
        &[Tier::T3, Tier::T2]
    } else {
        &[Tier::T3]
    };
    tiers.iter().find_map(|&tier| {
        match reviewer_for(tier, "", "", &rows, false, StoredAnswer::Yes) {
            RouteOutcome::Routed(picked) => Some(picked),
            RouteOutcome::Hold { .. } | RouteOutcome::ReviewHeld { .. } => None,
        }
    })
}

fn fill_model(
    inputs: &ChoiceInputs,
    runtime: &str,
    role: &str,
    explicit: Explicit<'_>,
    agent: Option<&AgentView>,
    reviewer_of: Option<&str>,
    lang: Language,
) -> Result<FilledModel, WeftonError> {
    let agent_model = agent.and_then(|view| view.model.as_deref());
    let agent_effort = agent.and_then(|view| view.effort.as_deref());
    let agent_id = agent.map(|view| view.id.as_str());
    use wefton_contracts::launch_answer::{CatalogRow, MachineFacts, StartAnswer, StartQuery};
    let community = runtime.starts_with("unverified.")
        && evidence(inputs, runtime)?.as_deref() == Some("community");
    let key = if community {
        runtime
    } else {
        policy_key(&inputs.policy, runtime)
    };
    // Policy cells know leader/worker/reviewer only; researchers and
    // dispatchers inherit the worker cell (like spawn and policy limits).
    let cell_role = match role {
        "researcher" | "dispatcher" => "worker",
        _ => role,
    };
    let cell = inputs
        .policy
        .assignments
        .get(key)
        .and_then(|roles| roles.get(cell_role));
    let os = std::env::consts::OS;
    // First setup recommends a pair for an unassigned reviewer. Other
    // unnamed seats use the vendor's defaults. Pi needs a billing route.
    let pi = key == "pi.pi" || runtime == "pi.pi";
    let recommended = if role == "reviewer"
        && !pi
        && explicit.model.is_none()
        && agent_model.is_none()
        && cell.is_none()
    {
        reviewer_default(
            &inputs.policy,
            runtime,
            key,
            explicit.effort.or(agent_effort),
            reviewer_of.is_some(),
        )
    } else {
        None
    };
    let picked_model = in_order(
        explicit.model,
        agent_model,
        cell.map(|cell| cell.model.as_str()),
        recommended.as_ref().map(|choice| choice.model.as_str()),
    );
    // pi turns bill a stored route. One stored route is taken and
    // named; none or several are refused here at spawn, with the
    // list, never at the turn.
    let picked_model = if pi {
        Some(
            wefton_feature_ports::launch_plan::pi_spawn_choice(&inputs.policy, picked_model)
                .map_err(|routes| {
                    if routes.is_empty() {
                        no_model(lang.clone(), "pi.pi")
                    } else {
                        ambiguous_model(lang.clone(), &routes)
                    }
                })?,
        )
    } else {
        picked_model
    };
    let Some((model, source)) = picked_model else {
        let cell_effort = cell.and_then(|cell| cell.effort.as_deref());
        let picked = in_order(explicit.effort, agent_effort, cell_effort, None);
        let wanted_effort = picked.map(|(effort, _)| effort);
        let effort_source = match picked.map(|(_, source)| source) {
            Some(ValueSource::Written) => FLAG,
            Some(ValueSource::Seat) => AGENT,
            Some(ValueSource::Policy) => POLICY,
            Some(ValueSource::Default) | None => DEFAULT,
        };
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
        let acp = acp_facts_for(inputs, runtime, None)?;
        let query = StartQuery {
            runtime,
            role,
            os,
            model: None,
            effort: wanted_effort,
            network: None,
            machine: MachineFacts {
                program_admitted: None,
                signed_in: None,
                full_network_verified: None,
                admitted_identity: None,
            },
            catalog: &rows,
            acp,
            agent: None,
        };
        return match wefton_contracts::launch_answer::answer_dated(&query, &|| {
            inputs
                .admissions
                .state
                .as_deref()
                .is_some_and(wefton_models::models_catalog::list_is_old)
        }) {
            StartAnswer::Launch(launch) => Ok((
                None,
                DEFAULT,
                launch.effort,
                effort_source,
                launch.not_checked,
            )),
            StartAnswer::Refused(denied) => {
                let mut message = denied.message;
                if wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime)
                    && matches!(
                        denied.reason,
                        "effort_not_supported" | "effort_required" | "runtime_model_id_unconfirmed"
                    )
                {
                    let source = if denied.reason.starts_with("effort_") {
                        effort_source
                    } else {
                        DEFAULT
                    };
                    message.push_str(&format!(" (source / 來源 {source})"));
                }
                Err(refusal(denied.reason, message))
            }
        };
    };
    let model = model.to_string();
    let model_source = match source {
        ValueSource::Written => FLAG,
        ValueSource::Seat => AGENT,
        ValueSource::Policy => POLICY,
        ValueSource::Default => DEFAULT,
    };
    let catalog_names: Vec<&str> = inputs
        .policy
        .catalog
        .iter()
        .filter(|row| row.runtime == key)
        .map(|row| row.model.as_str())
        .collect();
    let split = wefton_contracts::acp_live_facts::split_model_setting_choice(
        runtime,
        &model,
        &catalog_names,
    );
    let split_conflict = matches!(
        (&split, explicit.effort),
        (Some((_, suffix)), Some(explicit_eff)) if explicit_eff != suffix
    );
    let model = match (&split, split_conflict) {
        (Some((base, _)), false) => base.clone(),
        _ => model,
    };
    let split_effort = (!split_conflict)
        .then(|| split.as_ref().map(|(_, eff)| eff.as_str()))
        .flatten();
    let cell_effort = cell.and_then(|cell| cell.effort.as_deref());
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
    // A written model the list does not know is taken as written, but
    // it takes no stored effort with it: the seat and policy efforts
    // belong to the models they were stored with, not to this one. A
    // written effort still applies. Known is the one core's own match,
    // letter case and separators aside.
    let explicit_unknown = explicit
        .model
        .is_some_and(|name| !wefton_contracts::launch_answer::model_known(&rows, runtime, name));
    let written = explicit.effort.or(split_effort);
    let picked = if explicit_unknown {
        written.map(|effort| (effort, ValueSource::Written))
    } else {
        in_order(
            written,
            agent_effort,
            cell_effort,
            recommended
                .as_ref()
                .and_then(|choice| choice.effort.as_deref()),
        )
    };
    let wanted_effort = picked.map(|(effort, _)| effort);
    let effort_source = match picked.map(|(_, source)| source) {
        Some(ValueSource::Written) => FLAG,
        Some(ValueSource::Seat) => AGENT,
        Some(ValueSource::Policy) => POLICY,
        Some(ValueSource::Default) | None => DEFAULT,
    };
    // The live levels the last probe stored for the chosen model are
    // the input of the one core; the manifest's list counts only
    // where nothing was probed.
    let acp = acp_facts_for(inputs, runtime, Some(model.as_str()))?;
    // Whatever spawn accepts can start: the one function proves the
    // candidate, so the prediction and the launch cannot differ.
    // Readiness and sign-in stay with the outer gates (preflight,
    // registration); the choice predicts runtime, role, model, effort.
    let ask = |effort: Option<&str>| {
        let query = StartQuery {
            runtime,
            role,
            os,
            model: Some(model.as_str()),
            effort,
            network: None,
            machine: MachineFacts {
                program_admitted: None,
                signed_in: None,
                full_network_verified: None,
                admitted_identity: None,
            },
            catalog: &rows,
            acp: acp.clone(),
            agent: agent_id,
        };
        wefton_contracts::launch_answer::answer_dated(&query, &|| {
            inputs
                .admissions
                .state
                .as_deref()
                .is_some_and(wefton_models::models_catalog::list_is_old)
        })
    };
    let verdict = ask(wanted_effort);
    // A routed default the launch cannot take is left out; only an
    // asked-for or stored effort is refused. When the launch takes no
    // effort at all the retry lands; when it still refuses, the first
    // verdict names what the policy asked for.
    let retry_without_cell_effort = wanted_effort.is_some()
        && effort_source == POLICY
        && matches!(&verdict, StartAnswer::Refused(refusal) if refusal.reason.starts_with("effort_"));
    let verdict = if retry_without_cell_effort {
        match ask(None) {
            launched @ StartAnswer::Launch(_) => launched,
            StartAnswer::Refused(_) => verdict,
        }
    } else {
        verdict
    };
    match verdict {
        StartAnswer::Launch(launch) => {
            let effort_source = if retry_without_cell_effort {
                POLICY_FALLBACK
            } else if wanted_effort.is_none() && launch.effort.is_some() {
                DEFAULT
            } else {
                effort_source
            };
            let not_checked = launch.not_checked.clone();
            Ok((
                Some(model),
                model_source,
                launch.effort,
                effort_source,
                not_checked,
            ))
        }
        StartAnswer::Refused(denied) => {
            // A model freshly written on this command that the recorded
            // policy never offered is a typo: unknown, not gone. A name
            // the seat holds (even when written again), and any stored
            // or once-offered name, keeps its sentence.
            use wefton_contracts::launch_answer::ModelOrigin;
            let origin = if model_source == FLAG
                && explicit.model.is_some_and(|name| Some(name) != agent_model)
            {
                ModelOrigin::Typed
            } else {
                ModelOrigin::Stored
            };
            let mut message = if origin == ModelOrigin::Typed {
                let offered = wefton_feature_ports::models::spawn_rows_offered(
                    &inputs.policy.catalog,
                    runtime,
                    model.as_str(),
                );
                wefton_contracts::launch_answer::reword_typed_unknown(
                    &denied.message,
                    runtime,
                    origin,
                    offered,
                )
            } else {
                denied.message
            };
            if wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime)
                && matches!(
                    denied.reason,
                    "effort_not_supported" | "effort_required" | "runtime_model_id_unconfirmed"
                )
            {
                let source = if denied.reason.starts_with("effort_") {
                    effort_source
                } else {
                    model_source
                };
                message.push_str(&format!(" (source / 來源 {source})"));
            }
            // A refusal that names a repair prints it: the leader runs
            // the command by itself, no person is asked.
            if let Some(repair) = denied.repair {
                message = format!("{message}. Repair: {repair} / 修正：{repair}");
            }
            Err(refusal(denied.reason, message))
        }
    }
}

/// The first runtime whose launch is of another maker than the author's,
/// else the first known-maker runtime besides the author's own, else the
/// first whose maker is known. The author's model is not known here:
/// only its runtime is named.
fn pick_reviewer<'a>(
    inputs: &ChoiceInputs,
    ordered: &'a [String],
    author_id: &str,
    written: Option<&str>,
) -> Option<&'a String> {
    let author = plan(None, author_id, "worker", None, None, None).vendor();
    let launch = |id: &str| {
        plan(
            Some(&inputs.policy),
            id,
            "reviewer",
            written,
            None,
            Some(std::env::consts::OS),
        )
    };
    let offered = |id: &&String| launch(id).offered(&inputs.policy);
    let known = |id: &&String| !launch(id).vendor().is_unknown();
    ordered
        .iter()
        .filter(offered)
        .find(|id| Vendor::differs(&author, &launch(id).vendor()))
        .or_else(|| {
            ordered
                .iter()
                .filter(offered)
                .filter(|id| id.as_str() != author_id)
                .find(known)
        })
        .or_else(|| ordered.iter().filter(offered).find(known))
}

/// Whether the reviewer is not shown to be of another maker, and why
/// when a maker is not known.
fn judge_reviewer(
    inputs: &ChoiceInputs,
    author: &str,
    runtime: &str,
    model: Option<&str>,
    picked: bool,
) -> (bool, Option<String>) {
    let author_plan = plan(None, author, "worker", None, None, None);
    let launch = plan(None, runtime, "reviewer", model, None, None);
    if Vendor::differs(&author_plan.vendor(), &launch.vendor()) {
        return (false, None);
    }
    let mut notes: Vec<(String, String)> = Vec::new();
    if author_plan.vendor().is_unknown() {
        notes.push(unknown_vendor_sentence(
            &format!("author {author}"),
            &format!("作者 {author}"),
            author,
            "unset",
            "this command names no author model; `wefton review assign` judges the worker by the model its task ran with",
            "此指令未指定作者模型；`wefton review assign` 會依任務實際使用的模型判定工作者",
        ));
    }
    let others: Vec<&String> = if picked {
        inputs.ready.iter().collect()
    } else {
        Vec::new()
    };
    let mut unknown = |id: &str, model: Option<&str>| {
        let help = format!("--runtime {id} --model <model-id>");
        notes.push(unknown_vendor_sentence(
            &format!("candidate {id}"),
            &format!("候選 {id}"),
            id,
            model.unwrap_or("unset"),
            &format!("name it with its model: `{help}`"),
            &format!("請連同模型指定：`{help}`"),
        ));
    };
    if launch.vendor().is_unknown() {
        unknown(runtime, model);
    }
    for id in others
        .into_iter()
        .filter(|id| id.as_str() != runtime)
        .take(3)
    {
        let other = plan(
            Some(&inputs.policy),
            id,
            "reviewer",
            None,
            None,
            Some(std::env::consts::OS),
        );
        if other.vendor().is_unknown() {
            unknown(id, other.model.as_deref());
        }
    }
    let note = (!notes.is_empty()).then(|| {
        let (en, zh): (Vec<_>, Vec<_>) = notes.into_iter().unzip();
        format!("{} / {}", en.join("; "), zh.join("；"))
    });
    (true, note)
}

/// The ids of `pool` whose list holds the named model, in pool order:
/// the launch's own match (`model_known`), so the pick and the later
/// judgement never disagree about what the list knows.
fn offering_runtimes<'a>(
    inputs: &ChoiceInputs,
    pool: &'a [String],
    model: &str,
) -> Vec<&'a String> {
    use wefton_contracts::launch_answer::{CatalogRow, model_known};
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
    pool.iter()
        .filter(|id| model_known(&rows, id, model))
        .collect()
}

fn common_prefix_len(first: &str, second: &str) -> usize {
    first
        .chars()
        .zip(second.chars())
        .take_while(|(a, b)| a == b)
        .count()
}

/// Nearest model ids across every vendor's list, for a model no ready
/// list holds: prefix-scored like the launch's own `offered now`.
fn nearest_models(inputs: &ChoiceInputs, model: &str) -> Vec<String> {
    let mut scored: Vec<(usize, usize, &str)> = inputs
        .policy
        .catalog
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let id = row.cli_id.as_deref().unwrap_or(row.model.as_str());
            (common_prefix_len(id, model), index, id)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut seen = std::collections::BTreeSet::new();
    scored
        .into_iter()
        .map(|(_, _, id)| id)
        .filter(|id| seen.insert(*id))
        .take(8)
        .map(str::to_owned)
        .collect()
}

/// Several ready vendors offer the named model: name them, so the
/// leader picks one with `--runtime` instead of spending quota on a
/// vendor it never chose.
fn model_vendor_ambiguous(model: &str, vendors: &[&String]) -> WeftonError {
    let names: Vec<&str> = vendors.iter().map(|id| id.as_str()).collect();
    refusal(
        "model_vendor_ambiguous",
        format!(
            "model {model} is offered by several vendors: {}; name one with --runtime / 模型 {model} 有多個廠商提供：{}；請用 --runtime 指定其一",
            names.join(", "),
            names.join("、")
        ),
    )
}

/// The model is in no ready vendor's list: the nearest names across
/// all lists, or the vendors that offer it without being ready.
fn model_unknown_across_lists(inputs: &ChoiceInputs, model: &str) -> WeftonError {
    use wefton_contracts::launch_answer::{CatalogRow, model_known};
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
    // A namespace counts as ready under its full id or its last
    // segment, the same match the launch judges by.
    let namespace_ready = |namespace: &str| {
        inputs
            .ready
            .iter()
            .any(|id| id == namespace || id.rsplit('.').next().unwrap_or(id.as_str()) == namespace)
    };
    let mut unready: Vec<&str> = Vec::new();
    for row in &inputs.policy.catalog {
        if !unready.contains(&row.runtime.as_str())
            && !namespace_ready(&row.runtime)
            && model_known(&rows, &row.runtime, model)
        {
            unready.push(row.runtime.as_str());
        }
    }
    if !unready.is_empty() {
        return refusal(
            "model_vendor_not_ready",
            format!(
                "model {model} is offered by {}, which is not ready; ready now: {} / 模型 {model} 由 {} 提供，但尚未就緒；目前就緒：{}",
                unready.join(", "),
                inputs.ready.join(", "),
                unready.join("、"),
                inputs.ready.join("、")
            ),
        );
    }
    let nearest = nearest_models(inputs, model).join(", ");
    refusal(
        "model_unknown",
        format!(
            "model {model} is in no ready vendor's list; nearest: {nearest} / 模型 {model} 不在任何就緒廠商的清單中；最接近：{nearest}"
        ),
    )
}

pub(crate) fn choose(
    inputs: &ChoiceInputs,
    role: &str,
    explicit: Explicit<'_>,
    reviewer_of: Option<&str>,
    lang: Language,
) -> Result<Choice, WeftonError> {
    // The leader is the person's own agent (or the person at the keyboard):
    // wefton starts no program for its seat, so when no runtime is named no
    // runtime is needed and none may be refused for it. When an explicit
    // --runtime is passed without --seat, admission/evidence checks still run
    // while launch_answer never refuses a leader on the role table.
    if role == "leader" && explicit.runtime.is_none() {
        return Ok(Choice {
            runtime: explicit
                .runtime
                .map(canonical_runtime_id)
                .unwrap_or_else(|| "none".into()),
            model: explicit.model.map(str::to_owned),
            effort: explicit.effort.map(str::to_owned),
            runtime_source: if explicit.runtime.is_some() {
                FLAG
            } else {
                DEFAULT
            },
            model_source: if explicit.model.is_some() {
                FLAG
            } else {
                DEFAULT
            },
            effort_source: if explicit.effort.is_some() {
                FLAG
            } else {
                DEFAULT
            },
            not_checked: None,
            same_vendor_fallback: false,
            unknown_vendor_note: None,
            admission_value: None,
        });
    }
    if inputs.ready.is_empty() {
        return Err(no_runtime(lang.clone()));
    }
    // A community review is advisory and cannot satisfy required review.
    if role == "reviewer"
        && let Some(runtime) = explicit.runtime
        && runtime.starts_with("unverified.")
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "community runtime cannot be the gating reviewer / 社群 runtime 不能當擋合併的審查者".into(),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("community_reviewer_not_gating".into()),
            )]),
        });
    }
    let mut same_vendor_fallback = false;
    let mut unknown_vendor_note: Option<String> = None;
    let (runtime, runtime_source) = match explicit.runtime {
        Some(runtime) => (canonical_runtime_id(runtime), FLAG),
        None => {
            let ordered = ordered_ready(inputs, role);
            let first = ordered.first().ok_or_else(|| no_runtime(lang.clone()))?;
            let author = reviewer_of.map(canonical_runtime_id);
            // A model named without --runtime is looked for in every
            // ready vendor's list before any one list judges it (live:
            // a Muse model was refused as gone from the Codex list).
            // One hit is that vendor; several name their vendors. The
            // reviewer pick already searches the lists, so it keeps
            // its own cross-vendor choice.
            let offering = match (role, explicit.model) {
                ("reviewer", _) | (_, None) => Vec::new(),
                _ => offering_runtimes(inputs, &ordered, explicit.model.unwrap_or_default()),
            };
            if offering.len() > 1 {
                return Err(model_vendor_ambiguous(
                    explicit.model.unwrap_or_default(),
                    &offering,
                ));
            }
            if offering.is_empty() && explicit.model.is_some() && role != "reviewer" {
                let model = explicit.model.unwrap_or_default();
                match offering_runtimes(inputs, &inputs.ready, model).as_slice() {
                    [] => {}
                    [one] => {
                        return Err(refusal(
                            "model_vendor_not_selected",
                            format!(
                                "model {model} is offered by {}, which is not auto-selected; name it with --runtime {} / 模型 {model} 由 {} 提供，但不會自動選用；請用 --runtime {} 指定",
                                one, one, one, one
                            ),
                        ));
                    }
                    several => {
                        return Err(model_vendor_ambiguous(model, several));
                    }
                }
            }
            let sole = offering.first().copied();
            let picked = match (sole, author.filter(|_| role == "reviewer")) {
                (Some(one), _) => one,
                (None, Some(author)) => {
                    pick_reviewer(inputs, &ordered, &author, explicit.model).unwrap_or(first)
                }
                (None, None) => first,
            };
            let source = if has_role(&inputs.policy, picked, role) {
                POLICY
            } else {
                DEFAULT
            };
            (picked.clone(), source)
        }
    };
    // Final check - no automatic, policy or diversity path
    // may land on a community gating reviewer either.
    if role == "reviewer" && runtime.starts_with("unverified.") {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "community runtime cannot be the gating reviewer / 社群 runtime 不能當擋合併的審查者".to_string(),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("community_reviewer_not_gating".into()),
            )]),
        });
    }
    let filled = fill_model(inputs, &runtime, role, explicit, None, reviewer_of, lang);
    let (model, model_source, effort, effort_source, not_checked) = match filled {
        Ok(filled) => filled,
        // No runtime was named and no ready list holds the model: the
        // one list that judged it cannot speak for all of them, so the
        // refusal names the nearest names across every vendor's list
        // instead of that list's. Only the message changes, and only
        // for this case; a named runtime keeps judging its own list.
        Err(error)
            if explicit.runtime.is_none()
                && explicit.model.is_some()
                && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "model_unknown") =>
        {
            return Err(model_unknown_across_lists(
                inputs,
                explicit.model.unwrap_or_default(),
            ));
        }
        Err(error) => return Err(error),
    };
    // Judged by the very runtime and model handed on, whoever chose them.
    if role == "reviewer"
        && let Some(author) = reviewer_of.map(canonical_runtime_id)
    {
        (same_vendor_fallback, unknown_vendor_note) = judge_reviewer(
            inputs,
            &author,
            &runtime,
            model.as_deref(),
            explicit.runtime.is_none(),
        );
    }
    Ok(Choice {
        admission_value: evidence(inputs, &runtime)?,
        runtime,
        model,
        effort,
        runtime_source,
        model_source,
        effort_source,
        not_checked,
        same_vendor_fallback,
        unknown_vendor_note,
    })
}

pub(crate) struct AgentView {
    pub(crate) id: String,
    pub(crate) runtime: String,
    pub(crate) role: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
}

fn text_field(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn agent_view(agent: &JsonValue, id: &str) -> Option<AgentView> {
    Some(AgentView {
        id: id.to_owned(),
        runtime: text_field(agent, "runtimePluginId")?,
        role: text_field(agent, "role").unwrap_or_else(|| "worker".into()),
        // The same fields turn-start resolution fills an unset request
        // model/effort from (sessions host_resolution use_agent_setting):
        // modelId for the model, effort for the effort.
        model: text_field(agent, "modelId").or_else(|| text_field(agent, "model")),
        effort: text_field(agent, "effort"),
    })
}

pub(crate) fn choose_for_agent(
    inputs: &ChoiceInputs,
    agent: &AgentView,
    explicit: Explicit<'_>,
    lang: Language,
) -> Result<Choice, WeftonError> {
    if agent.role == "reviewer" && agent.runtime.starts_with("unverified.") {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "community runtime cannot be the gating reviewer / 社群 runtime 不能當擋合併的審查者".to_string(),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("community_reviewer_not_gating".into()),
            )]),
        });
    }
    // Codex queues asks before its native launch preflight. Withhold a stale
    // label and preserve the launcher's binary_hash refusal and retry path.
    let admission_value = match evidence(inputs, &agent.runtime) {
        Err(e)
            if agent.runtime == super::runtime_launch::CODEX_RUNTIME_ID
                && matches!(e.details.get("reason"), Some(JsonValue::String(reason)) if reason == "runtime_binary_changed") =>
        {
            None
        }
        value => value?,
    };
    let (model, model_source, effort, effort_source, not_checked) = fill_model(
        inputs,
        &agent.runtime,
        &agent.role,
        explicit,
        Some(agent),
        None,
        lang,
    )?;
    Ok(Choice {
        admission_value,
        runtime: agent.runtime.clone(),
        model,
        effort,
        runtime_source: DEFAULT,
        model_source,
        effort_source,
        not_checked,
        same_vendor_fallback: false,
        unknown_vendor_note: None,
    })
}

// Only a successful retry in fill_model sets POLICY_FALLBACK.
fn effort_display(choice: &Choice) -> (&'static str, Option<(&'static str, &'static str)>) {
    if choice.effort_source == POLICY_FALLBACK {
        (
            DEFAULT,
            Some((
                "The selected model does not support the policy effort. The runtime will use its default.",
                "所選模型不支援政策指定的強度，將使用執行環境的預設強度。",
            )),
        )
    } else {
        (choice.effort_source, None)
    }
}

pub(crate) fn json_fields(choice: &Choice) -> String {
    let text = super::n01_agent::json_text;
    let (source, note) = effort_display(choice);
    let effort = choice.effort.as_deref().map_or("null".into(), text);
    let model = choice
        .model
        .as_deref()
        .unwrap_or("vendor default (not told)");
    let mut out = format!(
        ",\"runtime\":{},\"model\":{},\"effort\":{},\"source\":{{\"runtime\":{},\"model\":{},\"effort\":{}}}",
        text(&choice.runtime),
        text(model),
        effort,
        text(choice.runtime_source),
        text(choice.model_source),
        text(source),
    );
    if let Some((en, zh)) = note {
        out.push_str(&format!(
            ",\"effortNote\":{}",
            text(&format!("{en} / {zh}"))
        ));
    }
    if let Some(note) = choice.not_checked.as_deref() {
        out.push_str(&format!(",\"modelNotChecked\":{}", text(note)));
    }
    if choice.same_vendor_fallback {
        out.push_str(",\"reviewerVendorFallback\":true");
    }
    if let Some(note) = choice.unknown_vendor_note.as_deref() {
        out.push_str(&format!(",\"reviewerVendorNote\":{}", text(note)));
    }
    if let Some(admission) = choice.admission_value.as_deref()
        && let serde_json::Value::Object(fields) =
            super::runtime_reporting::label(&choice.runtime, admission)
    {
        for (k, v) in fields {
            out.push_str(&format!(",{}:{}", text(&k), v));
        }
    }
    out
}

fn source_label(lang: Language, source: &str) -> &'static str {
    match source {
        FLAG => pick_lang(lang.clone(), "flag", "指定"),
        AGENT => pick_lang(lang.clone(), "agent", "代理設定"),
        POLICY => pick_lang(lang.clone(), "policy", "政策"),
        _ => pick_lang(lang.clone(), "default", "預設"),
    }
}

pub(crate) fn human_line(choice: &Choice, lang: Language) -> String {
    let (source, note) = effort_display(choice);
    let effort = choice
        .effort
        .clone()
        .unwrap_or_else(|| pick_lang(lang.clone(), "runtime default", "執行環境預設").to_string());
    let mut line = format!(
        "{} {} ({}), {} {} ({}), {} {} ({})",
        pick_lang(lang.clone(), "dispatch: runtime", "派工：執行環境"),
        choice.runtime,
        source_label(lang.clone(), choice.runtime_source),
        pick_lang(lang.clone(), "model", "模型"),
        choice.model.as_deref().unwrap_or_else(|| pick_lang(
            lang.clone(),
            "vendor default (not told)",
            "廠商預設（未告知）",
        )),
        source_label(lang.clone(), choice.model_source),
        pick_lang(lang.clone(), "effort", "強度"),
        effort,
        source_label(lang.clone(), source),
    );
    if let Some((en, zh)) = note {
        line.push_str(". ");
        line.push_str(pick_lang(lang.clone(), en, zh));
    }
    if let Some(note) = choice.not_checked.as_deref() {
        line.push_str("; ");
        line.push_str(note);
    }
    if choice.same_vendor_fallback && choice.runtime_source == FLAG {
        line.push_str(pick_lang(
            lang.clone(),
            "; the reviewer is not shown to be of another vendor than the author",
            "；無法確認審查者與作者不同廠牌",
        ));
    } else if choice.same_vendor_fallback {
        line.push_str(pick_lang(
            lang.clone(),
            "; only the author's vendor is READY, so the reviewer shares it",
            "；只有作者同廠牌的執行環境就緒，審查者只能沿用同廠牌",
        ));
    }
    if let Some(note) = choice.unknown_vendor_note.as_deref() {
        line.push_str("; ");
        line.push_str(note);
    }
    if choice.admission_value.as_deref() == Some("community") {
        let (en, zh) = wefton_transports::acp_manifest::community_warning();
        line.push_str(" (community / unverified 社群／未驗證) ");
        line.push_str(pick_lang(lang, en, zh));
    }
    line
}

#[cfg(test)]
#[path = "dispatch_choice_alias_tests.rs"]
mod alias_tests;

#[cfg(test)]
mod tier_routing_tests {
    use super::*;
    use wefton_feature_ports::models::SpawnModelPolicy;

    fn inputs(ready: Vec<String>) -> ChoiceInputs {
        ChoiceInputs {
            policy: SpawnModelPolicy {
                catalog: Vec::new(),
                assignments: BTreeMap::new(),
            },
            ready,
            admissions: Default::default(),
        }
    }

    #[test]
    fn community_opt_in_needs_exact_id_and_role() {
        use wefton_feature_ports::models::{SpawnAssignment, SpawnCatalogEntry};
        let policy = SpawnModelPolicy {
            catalog: vec![
                SpawnCatalogEntry {
                    model: "m-codex".into(),
                    runtime: "openai.codex".into(),
                    cli_id: None,
                    // A Codex launch needs an effort; the row offers one.
                    efforts: vec!["high".into()],
                    tier: None,
                },
                SpawnCatalogEntry {
                    model: "m-fake".into(),
                    runtime: "unverified.fake".into(),
                    cli_id: None,
                    efforts: vec![],
                    tier: None,
                },
            ],
            assignments: BTreeMap::from([
                // Worker-only assignment for the community runtime.
                (
                    "unverified.fake".to_string(),
                    BTreeMap::from([(
                        "worker".to_string(),
                        SpawnAssignment {
                            model: "m-fake".into(),
                            effort: None,
                        },
                    )]),
                ),
                (
                    "openai.codex".to_string(),
                    BTreeMap::from([(
                        "reviewer".to_string(),
                        SpawnAssignment {
                            model: "m-codex".into(),
                            effort: None,
                        },
                    )]),
                ),
            ]),
        };
        let inputs = ChoiceInputs {
            policy,
            ready: vec!["openai.codex".into(), "unverified.fake".into()],
            admissions: Default::default(),
        };
        // Reviewer selection must not land on the worker-only community id.
        let choice = choose(
            &inputs,
            "reviewer",
            Explicit {
                runtime: None,
                model: None,
                effort: None,
            },
            Some("openai.codex"),
            wefton_feature_ports::skills::SkillLanguage::En,
        )
        .unwrap();
        assert_eq!(choice.runtime, "openai.codex");
        // A short suffix assignment key must not opt the community id in.
        let mut inputs2 = ChoiceInputs {
            policy: SpawnModelPolicy {
                catalog: inputs.policy.catalog.clone(),
                assignments: inputs.policy.assignments.clone(),
            },
            ready: inputs.ready.clone(),
            admissions: Default::default(),
        };
        inputs2.policy.assignments.remove("unverified.fake");
        inputs2.policy.assignments.insert(
            "fake".to_string(),
            BTreeMap::from([(
                "worker".to_string(),
                SpawnAssignment {
                    model: "m-fake".into(),
                    effort: None,
                },
            )]),
        );
        assert_eq!(
            ordered_ready(&inputs2, "worker"),
            vec!["openai.codex".to_string()]
        );
        // A reviewer policy assignment to the community id is refused.
        let mut inputs3 = ChoiceInputs {
            policy: SpawnModelPolicy {
                catalog: inputs.policy.catalog.clone(),
                assignments: inputs.policy.assignments.clone(),
            },
            ready: inputs.ready.clone(),
            admissions: Default::default(),
        };
        inputs3
            .policy
            .assignments
            .get_mut("unverified.fake")
            .unwrap()
            .insert(
                "reviewer".to_string(),
                SpawnAssignment {
                    model: "m-fake".into(),
                    effort: None,
                },
            );
        inputs3
            .policy
            .assignments
            .get_mut("openai.codex")
            .unwrap()
            .remove("reviewer");
        let err = choose(
            &inputs3,
            "reviewer",
            Explicit {
                runtime: None,
                model: None,
                effort: None,
            },
            None,
            wefton_feature_ports::skills::SkillLanguage::En,
        )
        .unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("community_reviewer_not_gating".into()))
        );
    }

    #[test]
    fn community_never_auto_selected() {
        let inputs = inputs(vec!["openai.codex".into(), "unverified.fake".into()]);
        assert_eq!(
            ordered_ready(&inputs, "worker"),
            vec!["openai.codex".to_string()]
        );
        assert_eq!(
            ordered_ready(&inputs, "reviewer"),
            vec!["openai.codex".to_string()]
        );
    }
}

#[cfg(test)]
mod gating_reviewer_tests {
    use super::*;
    use wefton_feature_ports::models::SpawnModelPolicy;

    #[test]
    fn community_gating_reviewer_refused() {
        let inputs = ChoiceInputs {
            policy: SpawnModelPolicy {
                catalog: Vec::new(),
                assignments: BTreeMap::new(),
            },
            ready: vec!["openai.codex".into(), "unverified.fake".into()],
            admissions: Default::default(),
        };
        let err = choose(
            &inputs,
            "reviewer",
            Explicit {
                runtime: Some("unverified.fake"),
                model: None,
                effort: None,
            },
            None,
            wefton_feature_ports::skills::SkillLanguage::En,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("community_reviewer_not_gating".into()))
        );
    }
}

#[cfg(test)]
mod tier_json_tests {
    #[test]
    fn dispatch_json_carries_tier_fields() {
        let choice = super::Choice {
            runtime: "unverified.fake".into(),
            model: Some("m".into()),
            effort: None,
            runtime_source: "flag",
            model_source: "flag",
            effort_source: "flag",
            same_vendor_fallback: false,
            unknown_vendor_note: None,
            not_checked: None,
            admission_value: Some("community".into()),
        };
        let out = super::json_fields(&choice);
        assert!(out.contains("\"runtime_tier\":\"community\""), "{out}");
        assert!(out.contains("\"runtime_admission\":\"community\""), "{out}");
    }
}

#[cfg(test)]
mod ledger_tier_tests {
    /// Two launches, compared as the pick compares them.
    fn cross_vendor_trusted(author: &str, model: &str, reviewer: &str, other: &str) -> bool {
        use wefton_contracts::runtime_list::vendor::Vendor;
        use wefton_feature_ports::launch_judge::plan;
        let launch =
            |runtime: &str, model: &str| plan(None, runtime, "worker", Some(model), None, None);
        Vendor::differs(
            &launch(author, model).vendor(),
            &launch(reviewer, other).vendor(),
        )
    }
    use wefton_feature_ports::review_freshness::pass_counts_toward_gate;
    use wefton_foundation::core_error::JsonValue;
    #[test]
    fn community_review_never_gates_or_counts_cross_vendor() {
        let counts = |tier: &str, advisory| {
            pass_counts_toward_gate(&JsonValue::Object(
                [
                    ("verdict".into(), JsonValue::String("PASS".into())),
                    ("reviewer_tier".into(), JsonValue::String(tier.into())),
                    ("advisory".into(), JsonValue::Bool(advisory)),
                ]
                .into(),
            ))
        };
        assert!(counts("verified", false));
        assert!(!counts("community", false));
        assert!(!counts("verified", true));
        assert!(cross_vendor_trusted(
            "openai.codex",
            "gpt-6",
            "meta.muse",
            "muse-spark-1.3"
        ));
        assert!(!cross_vendor_trusted(
            "openai.codex",
            "gpt-6",
            "unverified.fake",
            "gpt-6"
        ));
        // An unknown model is never a different vendor, even beside a
        // known one.
        assert!(!cross_vendor_trusted(
            "openai.codex",
            "gpt-6",
            "github.copilot",
            "auto"
        ));
    }
}

#[cfg(test)]
mod tier_human_tests {
    #[test]
    fn community_human_line_carries_warning_label() {
        let choice = super::Choice {
            runtime: "unverified.fake".into(),
            model: Some("m".into()),
            effort: None,
            runtime_source: "flag",
            model_source: "flag",
            effort_source: "flag",
            same_vendor_fallback: false,
            unknown_vendor_note: None,
            not_checked: None,
            admission_value: Some("community".into()),
        };
        let line = super::human_line(&choice, wefton_feature_ports::skills::SkillLanguage::En);
        assert!(line.contains("community / unverified"), "{line}");
        let verified = super::Choice {
            runtime: "openai.codex".into(),
            admission_value: Some("signed".into()),
            ..choice.clone()
        };
        let line = super::human_line(&verified, wefton_feature_ports::skills::SkillLanguage::En);
        assert!(!line.contains("community / unverified"), "{line}");
    }
}

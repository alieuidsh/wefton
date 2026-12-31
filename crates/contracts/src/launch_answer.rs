//! ONE answer to "can this be started".
//!
//! Whether a (runtime, role, system, model, effort, network) combination
//! can start used to be answered in many places, each with a part of the
//! truth: spawn checked the catalog, the launch checked the role file,
//! dispatch checked neither. [`answer`] is the only decider now. Every
//! command that predicts a start (`agent spawn`, `agent set-model`,
//! `dispatch plan`, `dispatch launch`, `agent ask`, `models list`,
//! `status`, `doctor`) and every path that performs one (the turn-start
//! model check, the retained-launch pin checks, the ACP choice check,
//! the role gate) asks it.
//!
//! The function reads the runtime's own records and nothing else:
//! `assets/runtimes/roles/*.json` (which role runs where, via
//! [`crate::runtime_roles`]), the shipped ACP facts in the runtime records
//! (which effort and model an ACP launch takes, via
//! [`crate::acp_manifest_facts`]), and the caller's model catalogue.
//! Nothing is written down twice: the launch-side checks call the same
//! shared core ([`check_manifest_choice`], the default readers) instead
//! of keeping their own copies. No runtime is fixed to one model or one
//! effort: what is offered comes from the program's own model list and
//! effort levels, as the catalogue reads them.
//!
//! NOT KNOWN IS NOT NO. A refusal needs a fact that says no: a list of
//! models or efforts that is there, belongs to this runtime, is not out
//! of date and does not hold what was asked, or a runtime record that
//! rules it out. Without one the answer is a launch that names what was
//! not checked ([`ExactLaunch::not_checked`]) and the turn's own start
//! decides.
//!
//! Machine facts the caller cannot know cheaply are `None` and never
//! refuse: the launch probes them for real. A `Some(false)` fact refuses
//! with the command that repairs it.

use crate::acp_manifest_facts;
use crate::runtime_list::aliases;
use crate::runtime_roles::RuntimeRoleTable;

/// Facts about this machine. `None` means unknown: an unknown fact never
/// refuses, because the launch itself probes it before starting.
#[derive(Debug, Clone, Default)]
pub struct MachineFacts {
    /// The runtime program was found and its admission record is usable.
    pub program_admitted: Option<bool>,
    /// A sign-in for the runtime is present.
    pub signed_in: Option<bool>,
    /// Linux only: a Full-network launch verified the runtime's admission
    /// evidence against the pinned keys.
    pub full_network_verified: Option<bool>,
    /// The runtime has exactly one admitted signed identity for this
    /// platform (version, 64-hex binary hash), like the launch requires.
    pub admitted_identity: Option<bool>,
}

/// One model catalogue row for the queried runtime.
#[derive(Debug, Clone)]
pub struct CatalogRow {
    /// The stored model label.
    pub model: String,
    /// The id sent to the CLI, when it differs from the label.
    pub cli_id: Option<String>,
    /// Efforts the row offers.
    pub efforts: Vec<String>,
    /// The catalogue namespace of the row (full runtime id or its last
    /// segment, as sync wrote it).
    pub namespace: String,
}

/// ACP manifest facts for runtimes whose manifest is per-data-dir
/// (`unverified.*`). Shipped runtimes resolve from the embedded
/// profiles; explicit facts win when both are given.
#[derive(Debug, Clone, Default)]
pub struct AcpFacts {
    /// Efforts the manifest offers (`[]` when the protocol takes none).
    pub offered_efforts: Vec<String>,
    /// Model ids a `static` manifest lists; `None` when any non-blank id
    /// (or none, see `model_required`) is accepted.
    pub static_models: Option<Vec<String>>,
    /// The manifest takes no model at all (`models.kind == "none"`).
    pub models_none: bool,
    /// The launch template needs `{model}` even when no model is named.
    pub model_required: bool,
    /// The launch needs a named effort (`restart_arg`).
    pub effort_required: bool,
    /// Empty offered levels may still be listed by a probe (the apply
    /// kind takes levels): a no-levels refusal names the version and
    /// the probe instead of the bare unsupported sentence.
    pub probe_lists_levels: bool,
}

/// How [`answer`] learns the ACP manifest facts: built ONLY by the one
/// builder
/// ([`acp_input_for`](crate::acp_live_facts::acp_input_for)). A runtime
/// that uses ACP never takes a silent `None` anymore: the caller states
/// explicitly that ACP does not govern (`NotAcp`), that the manifest
/// could not be read (`UnknownManifest`, the launch decides), or hands
/// the facts in force (`Facts`).
#[derive(Debug, Clone)]
pub enum AcpInput {
    NotAcp,
    UnknownManifest,
    Facts(AcpFacts),
}

/// What [`answer`] decides about.
#[derive(Clone)]
pub struct StartQuery<'a> {
    /// Canonical runtime id (the caller canonicalizes first).
    pub runtime: &'a str,
    /// Spawn role (`worker`, `reviewer`, `leader`, ...).
    pub role: &'a str,
    /// `std::env::consts::OS` of the machine that would start it.
    pub os: &'a str,
    /// Asked-for model label or CLI id; `None` takes the runtime default.
    pub model: Option<&'a str>,
    /// Asked-for effort; `None` takes the launch default when the launch
    /// needs one, else the CLI default.
    pub effort: Option<&'a str>,
    /// Project sandbox network (`none`, `allowlist`, `full`).
    pub network: Option<&'a str>,
    /// This machine's facts (see [`MachineFacts`]).
    pub machine: MachineFacts,
    /// Catalogue rows (unfiltered; [`answer`] picks its namespace).
    pub catalog: &'a [CatalogRow],
    /// ACP manifest facts in force (see [`AcpInput`]): built ONLY by
    /// the one builder, never a silent `None`.
    pub acp: AcpInput,
    /// Agent id for repair commands; `None` (spawn) renders no
    /// agent-bound repair, only the hint in the message.
    pub agent: Option<&'a str>,
}

/// The exact launch [`answer`] proved: model id, effort, everything
/// filled in. `model` stays `None` when the caller named none: the
/// runtime default applies at the start, and `default_model` names the
/// concrete row the answer and the plan show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactLaunch {
    pub runtime: String,
    pub role: String,
    pub model: Option<String>,
    pub default_model: Option<String>,
    pub wire_id: Option<String>,
    pub effort: Option<String>,
    /// `not checked: <why>` (both languages) when a part of the question
    /// had no fact to answer it; `None` when everything was checked.
    pub not_checked: Option<String>,
}

/// The one refusal: a stable reason plus the bilingual message and,
/// when one exists, the exact command that repairs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRefusal {
    pub reason: &'static str,
    pub message: String,
    pub repair: Option<String>,
}

/// The answer: either the exact launch or the one refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartAnswer {
    Launch(ExactLaunch),
    Refused(StartRefusal),
}

pub const REASON_ROLE: &str = "runtime_role_unconfirmed";
pub const REASON_LOGIN: &str = "runtime_login_required";

/// The write mode a spawn role launches with: workers, engineers and
/// reviewers write; leaders, dispatchers and researchers read (mirrors
/// the turn-start write gate, which refuses those roles a write turn).
pub fn required_mode(role: &str) -> &'static str {
    match role {
        "worker" | "engineer" | "reviewer" => "write",
        _ => "read",
    }
}

/// Catalogue namespace for a runtime: the full id when any row carries
/// it, else the last id segment, as sync writes it. Every caller shares
/// this one rule.
pub fn preferred_namespace(catalog: &[CatalogRow], runtime: &str) -> String {
    if catalog.iter().any(|row| row.namespace == runtime) {
        runtime.to_owned()
    } else {
        runtime.rsplit('.').next().unwrap_or(runtime).to_owned()
    }
}

/// Project sandbox network from a project row's fields
/// (`policy.sandbox.network`), for start predictions. One reader for
/// every gate, including test shims that cannot see the app tree.
pub fn project_network(
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Option<&str> {
    use wefton_foundation::core_error::JsonValue;
    let policy = fields.get("policy")?;
    let sandbox = match policy {
        JsonValue::Object(policy) => policy.get("sandbox")?,
        _ => return None,
    };
    match sandbox {
        JsonValue::Object(sandbox) => match sandbox.get("network") {
            Some(JsonValue::String(network)) => Some(network.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// Canonical runtime id for a catalog CLI name: the contracts alias
/// table first, then the known full ids by last segment.
pub fn canon_runtime(cli: &str, known: &[String]) -> String {
    let aliased = aliases::canonical_runtime_id(cli);
    if aliased != cli {
        return aliased.to_string();
    }
    if cli.contains('.') {
        return cli.to_string();
    }
    if let Some(id) = known.iter().find(|id| id.rsplit('.').next() == Some(cli)) {
        return id.clone();
    }
    cli.to_string()
}

/// Runtimes whose role file takes `role` on `os`, for refusal messages
/// ("which runtime can take the role").
pub fn role_takers(role: &str, os: &str) -> Vec<String> {
    RuntimeRoleTable::shipped().takers(os, role, required_mode(role))
}

/// The role refusal message, shared by the prediction and the
/// launch-side policy preflight: why, which runtime can take the
/// role, and (for a leader) how to begin without a runtime.
pub fn role_refusal_message(runtime: &str, role: &str, os: &str) -> String {
    let takers = role_takers(role, os);
    let list = if takers.is_empty() {
        "none".to_string()
    } else {
        takers.join(", ")
    };
    let mut message = format!(
        "runtime role file does not allow role {role} on {os} for {runtime}; runtimes that take {role} on {os}: {list} / 執行環境角色檔不允許 {runtime} 在 {os} 擔任 {role}；可在 {os} 擔任 {role} 的執行環境：{list}"
    );
    if role == "leader" {
        message.push_str("; a leader seat starts no runtime program: `wefton agent spawn --name <name> --role leader --seat --project <id> --actor human:<name>` / leader 席位不會啟動任何執行環境程式：`wefton agent spawn --name <name> --role leader --seat --project <id> --actor human:<name>`");
    }
    message
}

/// The role gate on its own, for the launch-side policy preflight of a
/// turn (which owns no catalog): same table, same message. The leader
/// bypass lives in [`answer`], not here: a turn is never a seat.
pub fn check_role(runtime: &str, role: &str, os: &str) -> Result<(), StartRefusal> {
    if RuntimeRoleTable::shipped().allows(runtime, os, role, required_mode(role)) {
        return Ok(());
    }
    Err(StartRefusal {
        reason: REASON_ROLE,
        message: role_refusal_message(runtime, role, os),
        repair: None,
    })
}

/// Refusal when the runtime has no admitted signed identity for this
/// platform: the launch-side text, shared with the policy preflight.
pub fn identity_refusal() -> StartRefusal {
    StartRefusal {
        reason: "current_policy_agent_unconfirmed",
        message: "current launch policy is unconfirmed: runtime has no admitted signed identity for this platform / 目前啟動原則未確認：此執行環境在此平台沒有已准入的已簽署識別"
            .to_owned(),
        repair: None,
    }
}

/// The actor a printed repair names: the project leader or a person
/// may run it (`agent set-model` and `maintenance` both accept a lead
/// actor), so the command names both and the reader picks their side.
pub const REPAIR_ACTOR: &str = "agent:<leader>|human:<name>";

/// Exact `set-model` repair for an agent, quoting spaced labels.
pub fn set_model_repair(agent: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let mut command =
        wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "set-model"]);
    // A dash-led agent travels as `--agent=` so the program never reads it
    // as another flag.
    command = if agent.starts_with('-') {
        command.flag("agent", agent)
    } else {
        command.arg(agent)
    };
    if let Some(model) = model {
        command = command.flag("model", model);
    }
    if let Some(effort) = effort {
        command = command.flag("effort", effort);
    }
    command.flag("actor", REPAIR_ACTOR).to_string()
}

/// Repair when only a catalogue sync helps.
pub fn maintenance_repair() -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["maintenance"])
        .flag("actor", REPAIR_ACTOR)
        .to_string()
}

/// Choice spelling without letter case, whitespace and separators,
/// shared by the core matcher and the stored-levels lookup.
pub fn normalize_choice(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn normalize(value: &str) -> String {
    normalize_choice(value)
}

/// The listed id a written model names when letter case and separators
/// do not count (`M-A` finds `m-a`): the unique static id it normalizes
/// to. `None` when it names none or several. The same spelling help the
/// start gives a written model, shared by every check of the one core.
pub fn canonical_static_model(ids: &[String], asked: &str) -> Option<String> {
    let key = normalize(asked);
    if key.is_empty() {
        return None;
    }
    let mut found = ids
        .iter()
        .filter(|listed| normalize(listed) == key)
        .map(String::as_str);
    match (found.next(), found.next()) {
        (Some(one), None) => Some(one.to_owned()),
        _ => None,
    }
}

/// A written model spelled as listed: the unique static id it names
/// (`M-A` launches as `m-a`), else the model as written. Every launch
/// renders the canonical id, so the turn, its receipt and its resume
/// all name the same model.
pub fn canonical_choice_model(ids: &[String], model: &str) -> String {
    canonical_static_model(ids, model).unwrap_or_else(|| model.to_owned())
}

/// Shared ACP model/effort core: [`answer`] and the launch-side
/// `check_choice` both call it, so the prediction and the start cannot
/// differ. `model` is the effective id (`None` = runtime default).
/// Returns the stable refusal reason on mismatch. The model is judged
/// first: when both the model and the effort are unoffered, the person
/// must change the model first.
pub fn check_manifest_choice(
    offered_efforts: &[String],
    static_models: Option<&[String]>,
    models_none: bool,
    model_required: bool,
    effort_required: bool,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(), &'static str> {
    let _ = model_required;
    let invalid = match model {
        Some(id) => {
            models_none
                || id.trim().is_empty()
                || static_models.is_some_and(|ids| {
                    !ids.iter().any(|listed| listed == id)
                        && canonical_static_model(ids, id).is_none()
                })
        }
        // Nobody named a model: the vendor's own default decides.
        None => false,
    };
    if invalid {
        return Err("runtime_model_id_unconfirmed");
    }
    if effort.is_some_and(|asked| !offered_efforts.iter().any(|level| level == asked)) {
        return Err("effort_not_supported");
    }
    if effort.is_none() && effort_required {
        return Err("effort_required");
    }
    Ok(())
}

fn refused(reason: &'static str, message: String, repair: Option<String>) -> StartAnswer {
    StartAnswer::Refused(StartRefusal {
        reason,
        message,
        repair,
    })
}

const NOT_CHECKED_ROLE: &str =
    "not checked: this runtime has no role file / 未檢查：此執行環境沒有角色檔";
const NOT_CHECKED_NO_LIST: &str =
    "not checked: there is no model list for this runtime / 未檢查：此執行環境沒有模型清單";
const NOT_CHECKED_COMMUNITY: &str = "not checked: a community runtime may offer models the list does not hold / 未檢查：社群執行環境可能提供清單以外的模型";
const NOT_CHECKED_OLD: &str = "not checked: the model list is out of date / 未檢查：模型清單已過時";

/// [`answer`] for a caller that can tell how old the model list is: a
/// refusal the list gave is asked again without it when it is out of
/// date, so only the runtime records still refuse. `is_old` is read
/// only when there is a refusal.
pub fn answer_dated(q: &StartQuery, is_old: &dyn Fn() -> bool) -> StartAnswer {
    let verdict = answer(q);
    if !matches!(&verdict, StartAnswer::Refused(_)) || q.catalog.is_empty() || !is_old() {
        return verdict;
    }
    let undated = StartQuery {
        catalog: &[],
        acp: q.acp.clone(),
        machine: q.machine.clone(),
        ..*q
    };
    match answer(&undated) {
        StartAnswer::Launch(mut launch) => {
            launch.not_checked = Some(NOT_CHECKED_OLD.to_owned());
            StartAnswer::Launch(launch)
        }
        refused => refused,
    }
}

/// The one answer: either the exact launch or the one refusal.
/// The model is judged before the effort: a catalog row must resolve
/// before its levels can refuse.
pub fn answer(q: &StartQuery) -> StartAnswer {
    // The leader is the person's own agent (or the person at the keyboard):
    // wefton starts no program for its seat, so no runtime is needed and
    // none may be refused for it.
    if q.role == "leader" {
        return StartAnswer::Launch(ExactLaunch {
            runtime: q.runtime.to_owned(),
            role: "leader".to_owned(),
            model: q.model.map(str::to_owned),
            default_model: None,
            wire_id: q.model.map(str::to_owned),
            effort: q.effort.map(str::to_owned),
            not_checked: None,
        });
    }
    let runtime = q.runtime;
    let os = q.os;
    if !aliases::launch_supported(runtime, os) {
        return refused(
            "runtime_launch_unsupported",
            format!(
                "{runtime} cannot start on this system in this release; spawn on a runtime the release launches / {runtime} 在此系統的本版本中無法啟動；請改用本版本可啟動的執行環境"
            ),
            None,
        );
    }
    // The same role rule the turn applies, for every role: a seat whose
    // turns would be refused is refused when it is made. A runtime id
    // without a role file has no fact to refuse with.
    let mut not_checked: Option<&'static str> = None;
    if !RuntimeRoleTable::shipped().has_role_file(runtime) {
        not_checked = Some(NOT_CHECKED_ROLE);
    } else if let Err(refusal) = check_role(runtime, q.role, os) {
        return StartAnswer::Refused(refusal);
    }
    if q.machine.admitted_identity == Some(false) {
        return StartAnswer::Refused(identity_refusal());
    }
    if q.machine.program_admitted == Some(false) {
        return refused(
            "runtime_not_ready",
            "the runtime is not READY in this data directory; run setup to make one ready / 執行環境在此資料目錄中尚未就緒；請執行 setup 讓一個執行環境就緒"
                .to_string(),
            None,
        );
    }
    if q.machine.signed_in == Some(false) {
        return refuse_login(runtime);
    }
    if os == "windows" && q.network.is_some_and(|network| network != "full") {
        return refused(
            "network_enforcement_unavailable",
            "Windows launches need a Full-network policy; the restricted token has no network boundary / Windows 啟動需要完整網路原則；受限權杖沒有網路邊界"
                .to_string(),
            None,
        );
    }
    if os == "linux" && q.network == Some("full") && q.machine.full_network_verified == Some(false)
    {
        return refused(
            "full_network_unverified",
            "a Full-network launch needs verified admission evidence for this runtime; re-add the runtime through setup / 完整網路啟動需要此執行環境已驗證的准入證明；請透過 setup 重新加入執行環境"
                .to_string(),
            None,
        );
    }
    let space = preferred_namespace(q.catalog, runtime);
    let rows: Vec<&CatalogRow> = q
        .catalog
        .iter()
        .filter(|row| row.namespace == space)
        .collect();
    let catalog_names: Vec<&str> = rows.iter().map(|row| row.model.as_str()).collect();
    let split = q.model.and_then(|model| {
        crate::acp_live_facts::split_model_setting_choice(runtime, model, &catalog_names)
    });
    let original_model = q.model;
    let original_effort = q.effort;
    let (effective_model, effective_effort) = match (&split, q.effort) {
        (Some((base, suffix)), _) => (Some(base.as_str()), Some(suffix.as_str())),
        (None, effort) => (q.model, effort),
    };
    let mut normalized_q = q.clone();
    normalized_q.model = effective_model;
    normalized_q.effort = effective_effort;
    let q = &normalized_q;
    let community = runtime.starts_with("unverified.");
    let resolved: Option<&CatalogRow> = match q.model {
        None => None,
        Some(model) if model.trim().is_empty() => {
            return refused(
                "model_not_in_catalog",
                "model must not be blank / 模型不可為空".to_string(),
                default_repair(q.agent, &rows, runtime, os),
            );
        }
        // No list for this runtime: nothing says the model is wrong.
        Some(_) if rows.is_empty() => {
            not_checked.get_or_insert(NOT_CHECKED_NO_LIST);
            None
        }
        Some(model) => match match_model(&rows, model, community) {
            Ok(row) => Some(row),
            // A community program's models are not all told in advance.
            Err("model_unknown") if community => {
                not_checked.get_or_insert(NOT_CHECKED_COMMUNITY);
                None
            }
            Err(reason) => {
                return refused(
                    reason,
                    match reason {
                        "model_ambiguous" => "model name matches multiple catalog entries / 模型名稱對應到多筆目錄項目".to_string(),
                        _ => {
                            let offered = offered_ids(&rows, model).join(", ");
                            unresolved_model_message(
                                runtime,
                                model,
                                ModelOrigin::Stored,
                                true,
                                &offered,
                            )
                        }
                    },
                    default_repair(q.agent, &rows, runtime, os),
                );
            }
        },
    };
    // A conflicting embedded level is actionable only after the model is
    // known: otherwise the user first needs the repair for the gone model.
    if let (Some((base, suffix)), Some(explicit)) = (&split, original_effort)
        && explicit != suffix
    {
        return refused(
            "effort_not_supported",
            format!(
                "model {model} already names effort '{suffix}', which conflicts with --effort {explicit} / 模型 {model} 已指定強度 '{suffix}'，與 --effort {explicit} 衝突",
                model = original_model.unwrap_or(base)
            ),
            None,
        );
    }
    // A model no list holds is passed as written.
    let unlisted: Option<&str> = match resolved {
        Some(_) => None,
        None => q.model,
    };
    let default_row: Option<&CatalogRow> = rows.first().copied();
    if generic_acp(os, runtime)
        && let Err(reason) = check_acp_model(q, resolved)
    {
        let offered = acp_offered(os, runtime, &q.acp).unwrap_or_default();
        let probeable = matches!(&q.acp, AcpInput::Facts(facts) if facts.probe_lists_levels);
        let (message, repair) = match reason {
            "effort_not_supported" => (
                unsupported_effort_message(runtime, &offered, probeable),
                effort_repair(q.agent, offered.first().map(String::as_str), probeable),
            ),
            "effort_required" => (
                format!(
                    "Select an effort level ({}) / 請選擇強度（{}）",
                    offered.join(", "),
                    offered.join(", ")
                ),
                effort_repair(q.agent, offered.first().map(String::as_str), probeable),
            ),
            _ => (
                "Model is not confirmed / 未確認模型".to_string(),
                default_repair(q.agent, &rows, runtime, os),
            ),
        };
        return refused(reason, message, repair);
    }
    let wire_id: Option<String> = match resolved {
        None => unlisted
            .filter(|model| *model != "runtime-default")
            .map(str::to_owned),
        Some(row) => match row.cli_id.as_deref() {
            Some(id) => Some(id.to_owned()),
            None if row.model == "runtime-default" => None,
            None => Some(row.model.clone()),
        },
    };
    // The wire id must be a single token only where the launch speaks
    // it (generic ACP); native CLIs take the program's own id.
    if generic_acp(os, runtime)
        && wire_id
            .as_deref()
            .is_some_and(|id| id.is_empty() || id.chars().any(char::is_whitespace))
    {
        return refused(
            "runtime_model_id_unconfirmed",
            "Native runtime model id is unconfirmed / 模型識別未確認".to_string(),
            default_repair(q.agent, &rows, runtime, os),
        );
    }
    let offered = acp_offered(os, runtime, &q.acp);
    // A manifest-required effort refuses unnamed above. Nobody naming a
    // level leaves it unnamed: the vendor's own default decides.
    let effort: Option<String> = match q.effort {
        Some(asked) => {
            // With a list and no model the effort has nothing to be read
            // against; without a list it is passed as written.
            // A manifest-driven launch takes an effort for the program's
            // own default model.
            if resolved.is_none()
                && unlisted.is_none()
                && !rows.is_empty()
                && !generic_acp(os, runtime)
            {
                return refused(
                    "effort_not_in_model",
                    "effort requires a selected catalog model / 指定強度需要先選定目錄模型"
                        .to_string(),
                    default_repair(q.agent, &rows, runtime, os),
                );
            }
            let launchable = launchable_efforts_for(offered.as_deref(), resolved);
            if let Some(set) = launchable
                && !set.iter().any(|level| level == asked)
            {
                // A row that offers no level takes no choice at all: the
                // screen says so instead of listing "none" as a level.
                if offered.is_none() && set.is_empty() {
                    let model = resolved.map_or("the selected model", |row| row.model.as_str());
                    return refused(
                        "effort_not_in_model",
                        format!(
                            "model {model} on {runtime} takes no effort choice in this mode; run without --effort / 模型 {model} 在 {runtime} 的此模式下不接受強度選擇；請不要帶 --effort 執行"
                        ),
                        effort_repair(q.agent, None, false),
                    );
                }
                let valid = if set.is_empty() {
                    "none".to_owned()
                } else {
                    set.join(", ")
                };
                return refused(
                    if offered.is_some() {
                        "effort_not_supported"
                    } else {
                        "effort_not_in_model"
                    },
                    match offered {
                        Some(set) => unsupported_effort_message(
                            runtime,
                            &set,
                            matches!(&q.acp, AcpInput::Facts(facts) if facts.probe_lists_levels),
                        ),
                        None => format!(
                            "effort is not supported by {model}; valid efforts: {valid} / 所選模型不支援此強度；有效強度：{valid}",
                            model = resolved.map_or("the selected model", |row| row.model.as_str()),
                        ),
                    },
                    effort_repair(
                        q.agent,
                        set.first().map(|first| first.as_str()),
                        matches!(&q.acp, AcpInput::Facts(facts) if facts.probe_lists_levels),
                    ),
                );
            }
            Some(asked.to_owned())
        }
        // Nobody naming a level leaves it unnamed, whether or not a
        // model was named with it: the vendor's own default decides.
        // No catalog row, profile or runtime table fills the missing
        // half. (A manifest that needs an effort to build its own
        // command refuses above, in `check_acp_model`.)
        None => None,
    };
    let wire_id = match (runtime, wire_id, effort.as_deref()) {
        ("xai.grok", Some(base), Some(level)) => Some(
            crate::acp_live_facts::compose_model_setting_id(&base, level),
        ),
        (_, other, _) => other,
    };
    StartAnswer::Launch(ExactLaunch {
        runtime: runtime.to_owned(),
        role: q.role.to_owned(),
        model: resolved
            .map(|row| row.model.clone())
            .or_else(|| unlisted.map(str::to_owned)),
        default_model: default_row.map(|row| row.model.clone()),
        wire_id,
        effort,
        not_checked: not_checked.map(str::to_owned),
    })
}

/// The ids the list offers for a gone id: at most 8, those with the
/// longest equal beginning first, catalog order breaking ties. The
/// seat keeps the program's own id, so each row offers its program
/// id, falling back to the row label when the row names none. Never
/// empty when the list is not.
fn offered_ids(rows: &[&CatalogRow], gone: &str) -> Vec<String> {
    let mut scored: Vec<(usize, usize, &str)> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let id = row.cli_id.as_deref().unwrap_or(row.model.as_str());
            (common_prefix_len(id, gone), index, id)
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

fn common_prefix_len(first: &str, second: &str) -> usize {
    first
        .chars()
        .zip(second.chars())
        .take_while(|(a, b)| a == b)
        .count()
}

/// Exact model match wins first (normalization collapses distinct ids,
/// so it may only disambiguate selections that match no row exactly,
/// and only when unambiguous). Community rows need the exact id.
fn match_model<'r>(
    rows: &[&'r CatalogRow],
    model: &str,
    community: bool,
) -> Result<&'r CatalogRow, &'static str> {
    let mut exact = rows
        .iter()
        .filter(|row| row.model == model || row.cli_id.as_deref() == Some(model));
    let first = exact.next();
    let second = exact.next();
    match (first, second) {
        (Some(row), None) => return Ok(row),
        (Some(_), Some(_)) => return Err("model_ambiguous"),
        _ => {}
    }
    if community {
        return Err("model_unknown");
    }
    let key = normalize(model);
    if key.is_empty() {
        return Err("model_unknown");
    }
    let mut fuzzy = rows.iter().filter(|row| {
        normalize(&row.model) == key || row.cli_id.as_deref().is_some_and(|id| normalize(id) == key)
    });
    match (fuzzy.next(), fuzzy.next()) {
        (Some(row), None) => Ok(row),
        (Some(_), Some(_)) => Err("model_ambiguous"),
        (None, _) => Err("model_unknown"),
    }
}

/// Whether a written model names a row of this runtime's list: the
/// same exact-then-normalized match the start judges by
/// (`GPT_6.2-Sol` names `gpt-6.2-sol`). Every check of "unknown
/// model" shares this one rule, so the prediction and the launch
/// never disagree about what the list knows.
pub fn model_known(catalog: &[CatalogRow], runtime: &str, model: &str) -> bool {
    let space = preferred_namespace(catalog, runtime);
    let rows: Vec<&CatalogRow> = catalog
        .iter()
        .filter(|row| row.namespace == space)
        .collect();
    match_model(&rows, model, runtime.starts_with("unverified.")).is_ok()
}

/// Where a judged model name comes from: typed on this command
/// ([`ModelOrigin::Typed`]), or read from a record ([`ModelOrigin::Stored`]:
/// the seat's own pin, a policy cell, a route default, replayed turn
/// flags). A stored name was accepted before, so when the live list no
/// longer offers it the name is gone, whatever any record still holds;
/// only a freshly typed name nobody ever offered is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelOrigin {
    Typed,
    Stored,
}

/// The one sentence for a model the live list does not offer. A stored
/// name, and a typed name the record once offered, are gone; only a
/// typed name nobody ever offered is unknown, with a spelling hint.
/// The offered list is named either way; the refusal code is unchanged.
pub fn unresolved_model_message(
    runtime: &str,
    asked: &str,
    origin: ModelOrigin,
    was_offered: bool,
    offered: &str,
) -> String {
    match (origin, was_offered) {
        (ModelOrigin::Stored, _) | (ModelOrigin::Typed, true) => format!(
            "model {asked} is gone from the {runtime} list; offered now: {offered} / 模型 {asked} 已不在 {runtime} 清單中；目前提供：{offered}"
        ),
        (ModelOrigin::Typed, false) => format!(
            "model {asked} is unknown; check the spelling; offered now: {offered} / 模型 {asked} 未知；請檢查拼字；目前提供：{offered}"
        ),
    }
}

/// Reword a consumed gone-claim for a freshly typed name nobody ever
/// offered: the name is unknown (a typo), not a dropped model. The
/// offered list and any repair tail stay as they are; only the reason
/// words change, in both languages, to [`unresolved_model_message`]'s
/// unknown sentence. Anything but the gone-claim, and any stored or
/// once-offered name, passes through unchanged.
pub fn reword_typed_unknown(
    original: &str,
    runtime: &str,
    origin: ModelOrigin,
    was_offered: bool,
) -> String {
    if origin == ModelOrigin::Stored || was_offered {
        return original.to_owned();
    }
    let (head, repair) = match original.split_once(". Repair: ") {
        Some((head, tail)) => (head, Some(tail)),
        None => (original, None),
    };
    let en_gone = format!("is gone from the {runtime} list");
    let zh_gone = format!("已不在 {runtime} 清單中");
    let reworded = head
        .replace(en_gone.as_str(), "is unknown; check the spelling")
        .replace(zh_gone.as_str(), "未知；請檢查拼字");
    if reworded == head || reworded.contains("is gone from the") || reworded.contains("已不在") {
        // Not the gone-claim (another reason's sentence): leave it.
        return original.to_owned();
    }
    match repair {
        Some(tail) => format!("{head}. Repair: {tail}", head = reworded),
        None => reworded,
    }
}

/// Repair for a model the catalog no longer resolves: `set-model` to
/// the default the launch serves (the first catalog row), plus its
/// launchable effort when the launch needs one. A catalog sync when
/// nothing suggests a model. `None` when no agent names the repair
/// target.
fn default_repair(
    agent: Option<&str>,
    rows: &[&CatalogRow],
    runtime: &str,
    os: &str,
) -> Option<String> {
    let agent = agent?;
    let Some(row) = rows.first().copied() else {
        return Some(maintenance_repair());
    };
    // The repair suggests a level the launch takes: the same facts the
    // one builder gives for this row (no community manifest is readable
    // here, so community rows stay row-ruled, as before).
    let owned: Vec<CatalogRow> = rows.iter().map(|row| (*row).clone()).collect();
    let input =
        crate::acp_live_facts::acp_input_for(os, runtime, None, &owned, Some(row.model.as_str()));
    let effort = aliases::launch_requires_effort(runtime)
        .then(|| launchable_efforts(runtime, os, &row.efforts, &input))
        .and_then(|narrowed| narrowed.first().cloned());
    Some(set_model_repair(
        agent,
        Some(row.model.as_str()),
        effort.as_deref(),
    ))
}

/// Repair for a model the catalog no longer resolves: `set-model`
/// to the launchable default (the first catalog row), plus its
/// launchable effort when the launch needs one. A catalog sync when
/// nothing suggests a model. Launch-side builders share this one
/// repair.
pub fn default_repair_command(
    catalog: &[CatalogRow],
    runtime: &str,
    os: &str,
    agent: &str,
) -> Option<String> {
    let space = preferred_namespace(catalog, runtime);
    let rows: Vec<&CatalogRow> = catalog
        .iter()
        .filter(|row| row.namespace == space)
        .collect();
    default_repair(Some(agent), &rows, runtime, os)
}

/// Repair for an unresolvable effort: `set-model` to the first effort
/// the launch takes for the resolved model's row (ACP offered, else
/// row), else the first row's. `None` when the catalog offers nothing
/// to suggest.
pub fn effort_repair_command(
    catalog: &[CatalogRow],
    runtime: &str,
    os: &str,
    agent: &str,
    model: &str,
) -> Option<String> {
    let space = preferred_namespace(catalog, runtime);
    let row = catalog
        .iter()
        .find(|row| row.namespace == space && row.model == model)
        .or_else(|| catalog.iter().find(|row| row.namespace == space))?;
    // The same facts the one builder gives for this row, so the repair
    // suggests a level the launch takes.
    let input = crate::acp_live_facts::acp_input_for(os, runtime, None, catalog, Some(model));
    launchable_efforts(runtime, os, &row.efforts, &input)
        .first()
        .map(|first| set_model_repair(agent, None, Some(first)))
}

/// Repair for a refused effort: `set-model` to the first launchable
/// effort, the models-read command when the runtime can be probed and
/// has no read list yet, or `--route-default` otherwise.
fn effort_repair(agent: Option<&str>, first: Option<&str>, probeable: bool) -> Option<String> {
    if first.is_none() && probeable {
        return Some("wefton maintenance --only models --actor human:<name>".to_owned());
    }
    let agent = agent?;
    match first {
        // The model validated; only the effort is replayed.
        Some(effort) => Some(set_model_repair(agent, None, Some(effort))),
        None => {
            let mut command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "set-model"]);
            command = if agent.starts_with('-') {
                command.flag("agent", agent)
            } else {
                command.arg(agent)
            };
            Some(
                command
                    .arg("--route-default")
                    .flag("actor", REPAIR_ACTOR)
                    .to_string(),
            )
        }
    }
}

/// Repair for a refused model when an effort was asked too: `set-model`
/// to the launchable default (the first catalog row) with the asked
/// effort when the row takes it, else the row's first launchable
/// effort. One command sets both, so the seat starts after it runs.
/// `None` when no agent names the repair target, or no row suggests a
/// model.
pub fn model_effort_repair_command(
    catalog: &[CatalogRow],
    runtime: &str,
    os: &str,
    agent: &str,
    effort: &str,
) -> Option<String> {
    let space = preferred_namespace(catalog, runtime);
    let row = catalog.iter().find(|row| row.namespace == space)?;
    // The same facts the one builder gives for this row, so the repair
    // suggests a level the launch takes (no community manifest is
    // readable here, so community rows stay row-ruled, as before).
    let input =
        crate::acp_live_facts::acp_input_for(os, runtime, None, catalog, Some(row.model.as_str()));
    let launchable = launchable_efforts(runtime, os, &row.efforts, &input);
    let pick = if launchable.iter().any(|level| level == effort) {
        Some(effort)
    } else {
        launchable.first().map(String::as_str)
    };
    Some(set_model_repair(agent, Some(row.model.as_str()), pick))
}

fn refuse_login(runtime: &str) -> StartAnswer {
    let hint = acp_manifest_facts::acp_login_hint(runtime);
    let mut message =
        format!("{runtime} is not signed in; sign in and retry / {runtime} 尚未登入；請登入後重試");
    if let Some(hint) = hint.as_deref()
        && !message.contains(hint)
    {
        message.push_str(&format!(" ({hint})"));
    }
    refused(
        REASON_LOGIN,
        message,
        aliases::login_command(runtime).map(str::to_owned),
    )
}

/// Whether an ACP manifest governs this launch (mirrors the factory
/// routing: generic ACP on Linux only).
fn generic_acp(os: &str, runtime: &str) -> bool {
    acp_manifest_facts::uses_generic_acp_on(os, runtime)
}

/// The unsupported-effort sentence: when the launch offers no level
/// at all and a probe may still list some, it names the version and
/// the probe (the same sentence the launch refuses with).
fn unsupported_effort_message(runtime: &str, offered: &[String], probeable: bool) -> String {
    if offered.is_empty() && probeable {
        crate::acp_live_facts::no_effort_sentence(runtime)
    } else {
        "Unsupported runtime effort / 執行環境不支援此強度".to_string()
    }
}

/// Offered ACP efforts for the launch: the facts the one builder gave.
/// `None` when no manifest constrains the effort: the runtime is not
/// ACP-governed (`NotAcp`, the caller's explicit word) or its manifest
/// could not be read (`UnknownManifest`, the launch decides).
fn acp_offered(os: &str, runtime: &str, acp: &AcpInput) -> Option<Vec<String>> {
    if !generic_acp(os, runtime) {
        return None;
    }
    match acp {
        AcpInput::Facts(facts) => Some(facts.offered_efforts.clone()),
        AcpInput::NotAcp | AcpInput::UnknownManifest => None,
    }
}

fn check_acp_model(q: &StartQuery, resolved: Option<&CatalogRow>) -> Result<(), &'static str> {
    // The stored `runtime-default` pseudo-model means "no choice",
    // like the launch filters it before checking.
    let effective: Option<&str> = match resolved {
        None => q.model.filter(|model| *model != "runtime-default"),
        Some(row) if row.model == "runtime-default" && row.cli_id.is_none() => None,
        Some(row) => Some(row.model.as_str()),
    };
    match &q.acp {
        AcpInput::Facts(facts) => check_manifest_choice(
            &facts.offered_efforts,
            facts.static_models.as_deref(),
            facts.models_none,
            facts.model_required,
            facts.effort_required,
            effective,
            q.effort,
        ),
        // No stated facts, no refusal: `NotAcp` is the caller's
        // explicit word that no ACP manifest governs, and an unreadable
        // manifest leaves the judgment to the launch.
        AcpInput::NotAcp | AcpInput::UnknownManifest => Ok(()),
    }
}

/// Efforts a launch of this combination takes, in preference order:
/// the ACP offered set, else the catalog row. `None` when nothing
/// constrains the effort.
fn launchable_efforts_for(
    offered: Option<&[String]>,
    resolved: Option<&CatalogRow>,
) -> Option<Vec<String>> {
    if let Some(offered) = offered {
        return Some(offered.to_vec());
    }
    resolved.map(|row| row.efforts.clone())
}

/// Efforts a launch of this runtime takes for a catalog row, for
/// list displays (`models list`, dispatch plan): the ACP offered set
/// intersected with the row, else the row itself.
pub fn launchable_efforts(
    runtime: &str,
    os: &str,
    row_efforts: &[String],
    acp: &AcpInput,
) -> Vec<String> {
    if let Some(offered) = acp_offered(os, runtime, acp) {
        if offered.is_empty() {
            return Vec::new();
        }
        let kept: Vec<String> = row_efforts
            .iter()
            .filter(|effort| offered.iter().any(|level| level == *effort))
            .cloned()
            .collect();
        if kept.is_empty() {
            return offered;
        }
        return kept;
    }
    row_efforts.to_vec()
}

#[cfg(test)]
mod tests {
    #[test]
    fn quote_repair_model_and_agent_words() {
        let command = super::set_model_repair("seat;name", Some("model $(x)"), Some("-effort"));
        assert!(command.contains("'seat;name'"), "{command}");
        assert!(command.contains("--model 'model $(x)'"), "{command}");
        assert!(command.contains("--effort=-effort"), "{command}");
    }

    use super::*;
    use std::collections::BTreeSet;

    /// Catalogue rows built from the records, not written by hand: the
    /// profile default first (with every level the shipped programs
    /// advertise, like the real Muse row), a spaced label with and
    /// without a wire id, an empty-efforts row, and the
    /// `runtime-default` row.
    fn rows_for(runtime: &str) -> Vec<CatalogRow> {
        let space = runtime.rsplit('.').next().unwrap_or(runtime).to_owned();
        let mut rows = Vec::new();
        if let Some(default) = aliases::launch_default_model(runtime)
            && rows.iter().all(|row: &CatalogRow| row.model != default)
        {
            rows.push(CatalogRow {
                model: default.to_owned(),
                cli_id: Some(default.to_owned()),
                efforts: [
                    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                namespace: space.clone(),
            });
        }
        rows.push(CatalogRow {
            model: "spaced label".to_owned(),
            cli_id: Some("spaced-label".to_owned()),
            efforts: vec!["low".to_owned()],
            namespace: space.clone(),
        });
        rows.push(CatalogRow {
            model: "bare spaced".to_owned(),
            cli_id: None,
            efforts: vec!["low".to_owned()],
            namespace: space.clone(),
        });
        rows.push(CatalogRow {
            model: "effortless".to_owned(),
            cli_id: Some("effortless".to_owned()),
            efforts: Vec::new(),
            namespace: space.clone(),
        });
        rows.push(CatalogRow {
            model: "runtime-default".to_owned(),
            cli_id: None,
            efforts: Vec::new(),
            namespace: space,
        });
        rows
    }

    /// Models queried per runtime, from the records plus fixed probes.
    fn models_for(runtime: &str) -> Vec<Option<String>> {
        let mut models: Vec<Option<String>> = vec![None];
        let mut seen = BTreeSet::new();
        for id in [aliases::launch_default_model(runtime)]
            .into_iter()
            .flatten()
        {
            if seen.insert(id) {
                models.push(Some(id.to_owned()));
            }
        }
        for probe in [
            "spaced label",
            "spaced-label",
            "bare spaced",
            "effortless",
            "runtime-default",
            "withdrawn-model",
            "",
            "   ",
        ] {
            models.push(Some(probe.to_owned()));
        }
        models
    }

    /// Efforts queried per runtime, from the records plus fixed probes.
    fn efforts_for(runtime: &str) -> Vec<Option<String>> {
        let mut efforts: Vec<Option<String>> = vec![None];
        let mut seen = BTreeSet::new();
        let mut levels: Vec<String> = Vec::new();
        levels.extend(acp_manifest_facts::embedded_efforts(runtime).unwrap_or_default());
        levels.extend(aliases::launch_default_effort(runtime).map(str::to_owned));
        for level in levels {
            if seen.insert(level.clone()) {
                efforts.push(Some(level));
            }
        }
        for probe in ["bogus", ""] {
            efforts.push(Some(probe.to_owned()));
        }
        efforts
    }

    fn machine_grid() -> Vec<MachineFacts> {
        vec![
            MachineFacts::default(),
            MachineFacts {
                program_admitted: Some(true),
                signed_in: Some(true),
                full_network_verified: Some(true),
                admitted_identity: Some(true),
            },
            MachineFacts {
                program_admitted: Some(false),
                ..Default::default()
            },
            MachineFacts {
                signed_in: Some(false),
                ..Default::default()
            },
            MachineFacts {
                full_network_verified: Some(false),
                ..Default::default()
            },
            MachineFacts {
                admitted_identity: Some(false),
                ..Default::default()
            },
        ]
    }

    /// Generated table: every runtime with a role file (plus runtimes
    /// without one) x every role x both systems x record models x
    /// record efforts x machine facts x networks. Each row asserts the
    /// invariants a launch needs, and spot rules pin the verdict where
    /// the records decide it outright.
    /// Takes over 10 s on a busy host: more than 50,000 rows, in a debug build.
    #[test]
    fn generated_start_table_holds_launch_invariants() {
        let mut runtimes = RuntimeRoleTable::shipped().runtime_ids();
        runtimes.extend(
            ["pi.pi", "cursor.cursor", "test.stub", "unverified.probe"]
                .into_iter()
                .map(str::to_owned),
        );
        let roles = [
            "leader",
            "worker",
            "engineer",
            "reviewer",
            "researcher",
            "dispatcher",
            "",
            "owner",
        ];
        let networks: [Option<&str>; 4] = [None, Some("none"), Some("allowlist"), Some("full")];
        let mut rows = 0u64;
        for runtime in &runtimes {
            let catalog = rows_for(runtime);
            for role in roles {
                for os in ["linux", "windows"] {
                    for model in models_for(runtime) {
                        let acp = crate::acp_live_facts::acp_input_for(
                            os,
                            runtime,
                            None,
                            &catalog,
                            model.as_deref(),
                        );
                        for effort in efforts_for(runtime) {
                            for machine in machine_grid() {
                                for network in networks {
                                    rows += 1;
                                    let query = StartQuery {
                                        runtime,
                                        role,
                                        os,
                                        model: model.as_deref(),
                                        effort: effort.as_deref(),
                                        network,
                                        machine: machine.clone(),
                                        catalog: &catalog,
                                        acp: acp.clone(),
                                        agent: Some("agent_probe"),
                                    };
                                    if generic_acp(os, runtime) {
                                        assert!(
                                            !matches!(query.acp, AcpInput::NotAcp),
                                            "{runtime} on {os}"
                                        );
                                    }
                                    check_row(&query, &catalog);
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(rows > 50_000, "the table must cover the matrix: {rows}");
    }

    fn check_row(q: &StartQuery, catalog: &[CatalogRow]) {
        let verdict = answer(q);
        let label = format!(
            "runtime={} role={} os={} model={:?} effort={:?} admitted={:?} signed_in={:?} verified={:?} identity={:?} network={:?}",
            q.runtime,
            q.role,
            q.os,
            q.model,
            q.effort,
            q.machine.program_admitted,
            q.machine.signed_in,
            q.machine.full_network_verified,
            q.machine.admitted_identity,
            q.network,
        );
        // A leader seat starts no runtime program: no runtime may be refused.
        if q.role == "leader" {
            assert!(
                matches!(&verdict, StartAnswer::Launch(launch) if launch.role == "leader" && launch.runtime == q.runtime),
                "{label}: {verdict:?}"
            );
            return;
        }
        // Spot rules: where the records decide the verdict outright.
        if !aliases::launch_supported(q.runtime, q.os) {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == "runtime_launch_unsupported"),
                "{label}: {verdict:?}"
            );
            return;
        }
        if RuntimeRoleTable::shipped().has_role_file(q.runtime)
            && !RuntimeRoleTable::shipped().allows(q.runtime, q.os, q.role, required_mode(q.role))
        {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == REASON_ROLE),
                "{label}: {verdict:?}"
            );
            return;
        }
        if q.machine.admitted_identity == Some(false) {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == "current_policy_agent_unconfirmed"),
                "{label}: {verdict:?}"
            );
            return;
        }
        if q.machine.program_admitted == Some(false) {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == "runtime_not_ready"),
                "{label}: {verdict:?}"
            );
            return;
        }
        if q.machine.signed_in == Some(false) {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == REASON_LOGIN),
                "{label}: {verdict:?}"
            );
            return;
        }
        if q.os == "windows" && q.network.is_some_and(|n| n != "full") {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == "network_enforcement_unavailable"),
                "{label}: {verdict:?}"
            );
            return;
        }
        if q.os == "linux"
            && q.network == Some("full")
            && q.machine.full_network_verified == Some(false)
        {
            assert!(
                matches!(&verdict, StartAnswer::Refused(r) if r.reason == "full_network_unverified"),
                "{label}: {verdict:?}"
            );
            return;
        }
        match verdict {
            StartAnswer::Launch(launch) => {
                assert_eq!(launch.runtime, q.runtime, "{label}");
                assert_eq!(launch.role, q.role, "{label}");
                // A launched model is a catalog row; its wire id is
                // blank-free, like the launch requires.
                if let Some(model) = &launch.model {
                    let space = preferred_namespace(catalog, q.runtime);
                    // Only a launch that says so passes a model no list holds.
                    assert!(
                        launch.not_checked.is_some()
                            || catalog
                                .iter()
                                .any(|row| row.namespace == space && row.model == *model),
                        "{label}: launched model is no catalog row"
                    );
                    if let Some(wire) = &launch.wire_id {
                        assert!(!wire.is_empty(), "{label}");
                        // The wire id is a single token only where the
                        // launch speaks it (generic ACP); native CLIs
                        // take the program's own id, never a label.
                        if acp_manifest_facts::uses_generic_acp_on(q.os, q.runtime) {
                            assert!(
                                !wire.chars().any(char::is_whitespace),
                                "{label}: wire id carries whitespace"
                            );
                        }
                    }
                }
                if generic_acp(q.os, q.runtime)
                    && let AcpInput::Facts(facts) = &q.acp
                {
                    assert!(
                        !facts.effort_required || launch.effort.is_some(),
                        "{label}: required ACP effort missing"
                    );
                    if facts.models_none {
                        assert!(launch.wire_id.is_none(), "{label}: ACP forbids a model");
                    }
                }
                // A launched effort is one the launch takes: the ACP
                // offered set or the resolved row. No list to judge
                // against means no constraint; anything else must be
                // offered — the launch never fills a shipped level the
                // live list does not offer.
                if let Some(effort) = &launch.effort {
                    let offered = acp_offered(q.os, q.runtime, &q.acp);
                    let row_efforts = launch.model.as_deref().and_then(|model| {
                        catalog
                            .iter()
                            .find(|row| row.model == model)
                            .map(|row| row.efforts.clone())
                    });
                    let allowed = offered.or(row_efforts);
                    assert!(
                        allowed.is_none_or(|set| set.iter().any(|level| level == effort)),
                        "{label}: launched effort is not offered"
                    );
                }
            }
            StartAnswer::Refused(refusal) => {
                assert!(
                    [
                        "effort_not_in_model",
                        "effort_not_supported",
                        "effort_required",
                        "model_not_in_catalog",
                        "model_ambiguous",
                        "model_unknown",
                        "runtime_model_id_unconfirmed",
                        "dispatch_no_model",
                    ]
                    .contains(&refusal.reason),
                    "{label}: unexpected reason {}",
                    refusal.reason
                );
                assert!(!refusal.message.is_empty(), "{label}");
                assert!(refusal.message.contains('/'), "{label}: not bilingual");
                if let Some(repair) = &refusal.repair {
                    assert!(!repair.is_empty(), "{label}");
                }
            }
        }
    }

    /// Anchored rows: expectations verified against the launch code by
    /// hand, so the generated table cannot drift with the function.
    #[test]
    fn anchored_rows_match_the_launch() {
        let muse_rows = rows_for("meta.muse");
        let all_machine = MachineFacts {
            program_admitted: Some(true),
            signed_in: Some(true),
            full_network_verified: Some(true),
            admitted_identity: Some(true),
        };
        let ask = |runtime: &str,
                   role: &str,
                   os: &str,
                   model: Option<&str>,
                   effort: Option<&str>,
                   catalog: &[CatalogRow]|
         -> StartAnswer {
            answer(&StartQuery {
                runtime,
                role,
                os,
                model,
                effort,
                network: None,
                machine: all_machine.clone(),
                catalog,
                acp: crate::acp_live_facts::acp_input_for(os, runtime, None, catalog, model),
                agent: Some("agent_1"),
            })
        };
        // The Muse launch serves every level the catalogue row
        // offers: no runtime is fixed to one effort.
        for level in [
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ] {
            assert!(
                matches!(
                    ask(
                        "meta.muse",
                        "worker",
                        "linux",
                        Some("muse-spark-1.3"),
                        Some(level),
                        &muse_rows
                    ),
                    StartAnswer::Launch(_)
                ),
                "muse level {level} launches"
            );
        }
        // An unoffered level is refused with one sentence that lists
        // what the row takes, and a repair the leader may run.
        assert!(
            matches!(
                ask("meta.muse", "worker", "linux", Some("muse-spark-1.3"), Some("bogus"), &muse_rows),
                StartAnswer::Refused(r) if r.reason == "effort_not_in_model"
                    && r.message.starts_with("effort is not supported by muse-spark-1.3; valid efforts: none, minimal, low, medium, high, xhigh, max, ultra")
                    && r.repair.as_deref() == Some("wefton agent set-model agent_1 --effort none --actor 'agent:<leader>|human:<name>'")
            ),
            "muse unoffered level"
        );
        // The model is judged first: a blank model never reaches the
        // effort, and the repair names the first row, never the blank.
        assert!(matches!(
            ask("meta.muse", "worker", "linux", Some("   "), Some("low"), &muse_rows),
            StartAnswer::Refused(r) if r.reason == "model_not_in_catalog" && r.repair.as_deref() == Some("wefton agent set-model agent_1 --model muse-spark-1.3 --actor 'agent:<leader>|human:<name>'")
        ));
        // An unnamed effort stays unnamed: the vendor's default decides.
        assert!(matches!(
            ask("meta.muse", "worker", "linux", Some("muse-spark-1.3"), None, &muse_rows),
            StartAnswer::Launch(launch) if launch.effort.is_none()
        ));
        // A row that offers no level takes no choice at all.
        assert!(
            matches!(
                ask("meta.muse", "worker", "linux", Some("effortless"), Some("low"), &muse_rows),
                StartAnswer::Refused(r) if r.reason == "effort_not_in_model"
                    && r.message.starts_with("model effortless on meta.muse takes no effort choice in this mode; run without --effort")
            ),
            "effortless row"
        );
        // The agy launch serves every level its rows offer too.
        let agy_rows = rows_for("google.agy");
        for level in [
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ] {
            assert!(
                matches!(
                    ask(
                        "google.agy",
                        "worker",
                        "linux",
                        Some("antigravity-default"),
                        Some(level),
                        &agy_rows
                    ),
                    StartAnswer::Launch(_)
                ),
                "agy level {level} launches"
            );
        }
        assert!(matches!(
            ask("google.agy", "worker", "linux", Some("antigravity-default"), Some("bogus"), &agy_rows),
            StartAnswer::Refused(r) if r.reason == "effort_not_in_model"
        ));
        // Grok's manifest lists no level: only a stored probe level is
        // served, and the row's other names are refused.
        let grok_rows = rows_for("xai.grok");
        assert!(matches!(
            ask("xai.grok", "worker", "linux", Some("spaced label"), Some("medium"), &grok_rows),
            StartAnswer::Refused(r) if r.reason == "effort_not_supported"
        ));
        assert!(matches!(
            ask("xai.grok", "worker", "linux", Some("spaced label"), None, &grok_rows),
            StartAnswer::Launch(launch) if launch.effort.is_none()
        ));
        // A withdrawn model names the repair.
        assert!(matches!(
            ask("xai.grok", "worker", "linux", Some("withdrawn-model"), None, &grok_rows),
            StartAnswer::Refused(r) if r.reason == "model_unknown" && r.repair.as_deref() == Some("wefton agent set-model agent_1 --model 'spaced label' --actor 'agent:<leader>|human:<name>'")
        ));
        // A leader seat starts no runtime program: no runtime is needed and
        // none may be refused for it; check_role still gates started turns.
        assert!(matches!(
            ask("meta.muse", "leader", "linux", None, None, &muse_rows),
            StartAnswer::Launch(launch) if launch.role == "leader" && launch.runtime == "meta.muse"
        ));
        assert!(matches!(
            ask("none", "leader", "linux", None, None, &[]),
            StartAnswer::Launch(launch) if launch.role == "leader" && launch.runtime == "none"
        ));
        assert!(matches!(
            ask("", "leader", "linux", None, None, &[]),
            StartAnswer::Launch(launch) if launch.role == "leader"
        ));
        assert!(matches!(
            check_role("meta.muse", "leader", "linux"),
            Err(r) if r.reason == REASON_ROLE && r.message.contains("openai.codex")
        ));
        // The dispatcher runs on Muse now.
        assert!(matches!(
            ask(
                "meta.muse",
                "dispatcher",
                "linux",
                Some("muse-spark-1.3"),
                Some("high"),
                &muse_rows
            ),
            StartAnswer::Launch(_)
        ));
        // Not known is not no: no role file, no list.
        assert!(matches!(
            ask("test.stub", "worker", "linux", Some("any"), Some("high"), &[]),
            StartAnswer::Launch(launch) if launch.not_checked.is_some() && launch.model.as_deref() == Some("any")
        ));
        // A list that is out of date says no to nothing it merely lacks.
        let query = StartQuery {
            runtime: "xai.grok",
            role: "worker",
            os: "linux",
            model: Some("withdrawn-model"),
            effort: None,
            network: None,
            machine: all_machine.clone(),
            catalog: &grok_rows,
            acp: crate::acp_live_facts::acp_input_for(
                "linux",
                "xai.grok",
                None,
                &grok_rows,
                Some("withdrawn-model"),
            ),
            agent: None,
        };
        assert!(matches!(
            answer_dated(&query, &|| false),
            StartAnswer::Refused(_)
        ));
        assert!(matches!(
            answer_dated(&query, &|| true),
            StartAnswer::Launch(launch) if launch.not_checked.is_some()
        ));
    }

    /// One wording place: the stored sentence says gone, the freshly
    /// typed never-offered sentence says unknown, and rewording a
    /// consumed gone-claim (with or without a repair tail) lands on
    /// the unknown sentence byte for byte. Any other sentence passes
    /// through untouched.
    #[test]
    fn typed_never_offered_reword_matches_the_unknown_sentence() {
        use super::{ModelOrigin, reword_typed_unknown, unresolved_model_message};
        let gone = unresolved_model_message(
            "openai.codex",
            "gpt-9-typo",
            ModelOrigin::Stored,
            false,
            "gpt-6-luna",
        );
        assert!(
            gone.contains("is gone from the openai.codex list"),
            "a stored name says gone whatever the record holds: {gone}"
        );
        let unknown = unresolved_model_message(
            "openai.codex",
            "gpt-9-typo",
            ModelOrigin::Typed,
            false,
            "gpt-6-luna",
        );
        assert!(
            unknown.contains("is unknown; check the spelling")
                && unknown.contains("gpt-6-luna")
                && !unknown.contains("is gone from the"),
            "a fresh typo says unknown and keeps the offered list: {unknown}"
        );
        for original in [
            gone.clone(),
            format!("{gone}. Repair: wefton agent set-model seat-1 --model x / 修正：y"),
        ] {
            let expected = match original.split_once(". Repair: ") {
                Some((_, tail)) => format!("{unknown}. Repair: {tail}"),
                None => unknown.clone(),
            };
            assert_eq!(
                reword_typed_unknown(&original, "openai.codex", ModelOrigin::Typed, false),
                expected,
                "the reword lands on the unknown sentence: {original}"
            );
            assert_eq!(
                reword_typed_unknown(&original, "openai.codex", ModelOrigin::Stored, false),
                original,
                "a stored name keeps its sentence: {original}"
            );
            assert_eq!(
                reword_typed_unknown(&original, "openai.codex", ModelOrigin::Typed, true),
                original,
                "a once-offered typed name keeps its sentence: {original}"
            );
        }
        let other = "model name matches multiple catalog entries / 模型名稱對應到多筆目錄項目";
        assert_eq!(
            reword_typed_unknown(other, "openai.codex", ModelOrigin::Typed, false),
            other,
            "another reason's sentence passes through"
        );
    }

    /// A withdrawn model refuses with one sentence for the leader: the
    /// id is gone, the ids the list offers now (at most 8, longest
    /// equal beginning first), and the repair command. The command
    /// works as printed: its `--model` value resolves against the
    /// same list.
    #[test]
    fn withdrawn_model_refusal_names_gone_id_offered_ids_and_working_repair() {
        let space = "copilot".to_string();
        let row = |model: &str, cli_id: Option<&str>| CatalogRow {
            model: model.to_owned(),
            cli_id: cli_id.map(str::to_owned),
            efforts: vec!["high".to_owned()],
            namespace: space.clone(),
        };
        // More rows than the sentence carries, so the cap pins too.
        let catalog = vec![
            row("zebra one", Some("zebra-1")),
            row("old-model-next", Some("old-model-next")),
            row("old-model", Some("old-model")),
            row("old-model-x", Some("old-model-x")),
            row("old-other", Some("old-other")),
            row("bare label", None),
            row("old-model-y", Some("old-model-y")),
            row("old-model-z", Some("old-model-z")),
            row("old-model-w", Some("old-model-w")),
            row("old-model-v", Some("old-model-v")),
            row("alpha", Some("alpha")),
        ];
        let refs: Vec<&CatalogRow> = catalog.iter().collect();
        let offered = offered_ids(&refs, "old-model-gone");
        assert_eq!(
            offered,
            vec![
                "old-model-next",
                "old-model-x",
                "old-model-y",
                "old-model-z",
                "old-model-w",
                "old-model-v",
                "old-model",
                "old-other",
            ],
            "longest equal beginning first, catalog order on ties, at most 8"
        );
        let query = StartQuery {
            runtime: "github.copilot",
            role: "worker",
            os: "linux",
            model: Some("old-model-gone"),
            effort: None,
            network: None,
            machine: MachineFacts::default(),
            catalog: &catalog,
            acp: crate::acp_live_facts::acp_input_for(
                "linux",
                "github.copilot",
                None,
                &catalog,
                Some("old-model-gone"),
            ),
            agent: Some("seat-9"),
        };
        let StartAnswer::Refused(refusal) = answer(&query) else {
            panic!("a withdrawn model must refuse");
        };
        assert_eq!(refusal.reason, "model_unknown");
        assert!(
            refusal.message.contains(
                "model old-model-gone is gone from the github.copilot list; offered now: old-model-next, old-model-x, old-model-y, old-model-z, old-model-w, old-model-v, old-model, old-other"
            ),
            "one sentence names the gone id and the offered ids: {}",
            refusal.message
        );
        let repair = refusal.repair.expect("a withdrawn model names its repair");
        assert!(
            repair.starts_with("wefton agent set-model seat-9 --model "),
            "the repair names the seat: {repair}"
        );
        // The command works as printed: its --model value resolves.
        let value = repair
            .split_once("--model ")
            .map(|(_, rest)| rest)
            .expect("repair carries --model");
        let value = if let Some(quoted) = value.strip_prefix('\'') {
            quoted.split('\'').next().unwrap_or_default()
        } else {
            value.split(' ').next().unwrap_or_default()
        };
        assert!(
            match_model(&refs, value, false).is_ok(),
            "repair --model {value:?} resolves against the same list: {repair}"
        );
    }

    #[test]
    fn both_repair_sets_the_first_row_with_the_asked_effort() {
        // Native rows rule their own levels, so the fixture decides.
        let space = "codex".to_string();
        let row = |model: &str, efforts: &[&str]| CatalogRow {
            model: model.to_owned(),
            cli_id: Some(model.to_owned()),
            efforts: efforts.iter().map(|level| level.to_string()).collect(),
            namespace: space.clone(),
        };
        let catalog = vec![
            row("plain-mini", &["low"]),
            row("big-two", &["low", "high"]),
        ];
        // The asked level the row offers stays in the command.
        assert_eq!(
            model_effort_repair_command(&catalog, "openai.codex", "linux", "seat-1", "low")
                .as_deref(),
            Some(
                "wefton agent set-model seat-1 --model plain-mini --effort low --actor 'agent:<leader>|human:<name>'"
            )
        );
        // One the row does not offer becomes the row's first level, so
        // the command never fails on the effort.
        assert_eq!(
            model_effort_repair_command(&catalog, "openai.codex", "linux", "seat-1", "ultra")
                .as_deref(),
            Some(
                "wefton agent set-model seat-1 --model plain-mini --effort low --actor 'agent:<leader>|human:<name>'"
            )
        );
        // A row that offers no level sets the model alone.
        let catalog = vec![row("solo", &[]), row("big-two", &["low", "high"])];
        assert_eq!(
            model_effort_repair_command(&catalog, "openai.codex", "linux", "seat-1", "low")
                .as_deref(),
            Some(
                "wefton agent set-model seat-1 --model solo --actor 'agent:<leader>|human:<name>'"
            )
        );
        // No row for the runtime suggests nothing.
        assert_eq!(
            model_effort_repair_command(&[], "openai.codex", "linux", "seat-1", "low"),
            None
        );
    }

    /// A row that offers no level takes
    /// no choice at all — including the silent one. An unnamed effort
    /// must not fill a level the row does not offer: either the row
    /// refuses, or it launches with no effort. FAILS: launches with
    /// the silently filled shipped fallback.
    #[test]
    fn brk_effortless_row_with_unnamed_effort_takes_no_choice() {
        for runtime in ["meta.muse", "google.agy"] {
            let rows = rows_for(runtime);
            assert!(
                rows.iter().any(|row| row.efforts.is_empty()),
                "{runtime}: fixture has an effortless row"
            );
            let query = StartQuery {
                runtime,
                role: "worker",
                os: "linux",
                model: Some("effortless"),
                effort: None,
                network: None,
                machine: MachineFacts::default(),
                catalog: &rows,
                acp: AcpInput::NotAcp,
                agent: Some("agent_1"),
            };
            match answer(&query) {
                StartAnswer::Launch(launch) => assert!(
                    launch.effort.is_none(),
                    "{runtime}: effortless row launched with silently filled effort {launch:?}"
                ),
                StartAnswer::Refused(_) => {}
            }
        }
    }
}

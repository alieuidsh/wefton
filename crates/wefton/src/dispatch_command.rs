use crate::n01_commands::imp::{
    Flags, agents_of, canonical_actor, canonical_actor_of, choice_inputs_of, failure, inputs_of,
    io_failure, models_of, usage, with_services,
};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_contracts::review_choice::StoredAnswer;
use wefton_dispatcher_rules::dependency::{Part, assess as assess_dependency};
use wefton_dispatcher_rules::difficulty::{Tier, check_overdue, size_note};
use wefton_dispatcher_rules::route::{
    CatalogModel, ReviewHeldAsk, RouteOutcome, is_agy_claude, is_placeholder, reviewer_for, route,
    usable,
};
use wefton_dispatcher_rules::telemetry::{
    AttemptKind, AttemptRecord, first_pass_scoped, optimiser_table,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const USAGE_PLAN: &str = "usage: wefton dispatch plan --project <id> --actor <principal> (--goal <text> | --task <task-id>) [--file <path>]... [--tier T0|T1|T2|T3] [--est-lines <n>] [--part <id|title|file1,file2|dep1,dep2>]... [--inflight-file <path>]... [--no-cross-vendor] [--json] / 用法：wefton dispatch plan --project <id> --actor <principal> (--goal <文字> | --task <任務編號>) [--file <路徑>]... [--tier T0|T1|T2|T3] [--est-lines <n>] [--part <規格>]... [--inflight-file <路徑>]... [--no-cross-vendor] [--json]";
const USAGE_LAUNCH: &str = "usage: wefton dispatch launch --project <id> --actor <principal> --plan <plan-id> [--role worker|reviewer] [--name <name>] [--effort <effort>] [--json] / 用法：wefton dispatch launch --project <id> --actor <principal> --plan <plan-id> [--role worker|reviewer] [--name <名稱>] [--effort <effort>] [--json]";
const USAGE_SHOW: &str = "usage: wefton dispatch show --plan <plan-id> [--json] / 用法：wefton dispatch show --plan <plan-id> [--json]";
const USAGE_ALL: &str = "usage: wefton dispatch [plan | launch | show | record | telemetry | check] [options] / 用法：wefton dispatch [plan | launch | show | record | telemetry | check] [選項]";

pub fn dispatch(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    match argv.get(1).map(String::as_str) {
        Some("check") => check(argv, context, out),
        Some("plan") => plan(argv, context, out),
        Some("launch") => launch(argv, context, out),
        Some("show") => show(argv, context, out),
        Some("record") => record(argv, context, out),
        Some("telemetry") => telemetry(argv, context, out),
        _ => Err(usage(USAGE_ALL)),
    }
}

fn telemetry_path(context: &GlobalContext) -> std::path::PathBuf {
    context.data_dir.join("dispatcher").join("telemetry.jsonl")
}

fn plans_path(context: &GlobalContext) -> std::path::PathBuf {
    context.data_dir.join("dispatcher").join("plans.jsonl")
}

fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
    )
    .unwrap_or(u64::MAX)
}

fn slot_failure(service: &str) -> WeftonError {
    failure(
        ErrorCode::IntegrityFailure,
        &format!("the {service} slot holds another service / {service} 服務槽內容不符"),
        "slot_mismatch",
    )
}

fn review_of(
    handles: &wefton_feature_ports::compose::ServiceHandles,
) -> Result<std::sync::Arc<dyn wefton_feature_ports::review::ReviewService>, WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    match bound_service(handles, ServiceSlot::Review)? {
        BoundService::Review(review) => Ok(review),
        _ => Err(slot_failure("review")),
    }
}

/// One planned part (slice) with its own lifecycle state. Only
/// `queued_conflict` parts are held back at launch; every other part
/// can be dispatched while its conflicting siblings stay queued.
#[derive(Debug, Clone)]
struct PlanPart {
    id: String,
    title: String,
    files: Vec<String>,
    depends_on: Vec<String>,
    /// planned state: runnable | queued_conflict | launched
    state: String,
    task_id: Option<String>,
    agent_id: Option<String>,
}

impl PlanPart {
    fn definition(&self) -> Part {
        Part {
            id: self.id.clone(),
            title: self.title.clone(),
            files: self.files.clone(),
            depends_on: self.depends_on.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct PersistedPlan {
    plan_id: String,
    project_id: String,
    goal: String,
    brief_sha256: Option<String>,
    brief_origin: String,
    brief_task_id: Option<String>,
    tier: String,
    status: String,
    review_history: Vec<serde_json::Value>,
    review_runs: Vec<reviews::ReviewRun>,
    reviewer_name: Option<String>,
    launch_name: Option<String>,
    worker_runtime: String,
    worker_model: String,
    worker_effort: Option<String>,
    reviewer_runtime: String,
    reviewer_model: String,
    reviewer_effort: Option<String>,
    slices: Vec<String>,
    parts: Vec<PlanPart>,
    dependency: String,
    conflicts: Vec<String>,
    worker_agent_id: Option<String>,
    reviewer_agent_id: Option<String>,
    task_id: Option<String>,
    verdict: Option<String>,
    reason: String,
    worker_reason: String,
    reviewer_reason: String,
    cross_vendor: Option<bool>,
    reviewer_same_vendor_fallback: Option<bool>,
    needs_reassessment: Option<bool>,
}

/// Part ids in planned (dependency) order: slice order first, then
/// any part the slice list does not name, in stored order.
fn ordered_parts(plan: &PersistedPlan) -> Vec<&PlanPart> {
    let mut out: Vec<&PlanPart> = Vec::new();
    for id in &plan.slices {
        if let Some(part) = plan.parts.iter().find(|part| &part.id == id) {
            out.push(part);
        }
    }
    for part in &plan.parts {
        if !out.iter().any(|seen| seen.id == part.id) {
            out.push(part);
        }
    }
    out
}

fn plan_json(plan: &PersistedPlan) -> serde_json::Value {
    let ordered = ordered_parts(plan);
    serde_json::json!({
        "plan_id": plan.plan_id, "project_id": plan.project_id, "goal": plan.goal,
        "brief_sha256":plan.brief_sha256,"brief_origin":plan.brief_origin,"brief_task_id":plan.brief_task_id,
        "review_history":plan.review_history, "reviewer_name":plan.reviewer_name,
        "review_runs":plan.review_runs,
        "launch_name":plan.launch_name,
        "tier": plan.tier, "status": plan.status,
        "worker": {"runtime": plan.worker_runtime, "model": plan.worker_model, "effort": plan.worker_effort,"reason":plan.worker_reason},
        "reviewer": {"runtime": plan.reviewer_runtime, "model": plan.reviewer_model, "effort": plan.reviewer_effort,"reason":plan.reviewer_reason},
        "slices": plan.slices,
        "dependency": plan.dependency,
        "conflicts": plan.conflicts,
        "runnable_parts": ordered.iter().filter(|p| p.state == "runnable").map(|p| p.id.clone()).collect::<Vec<_>>(),
        "queued_parts": ordered.iter().filter(|p| p.state == "queued_conflict").map(|p| p.id.clone()).collect::<Vec<_>>(),
        "parts": ordered.iter().map(|p| serde_json::json!({
            "id": p.id, "title": p.title, "files": p.files, "depends_on": p.depends_on,
            "state": p.state, "task_id": p.task_id, "agent_id": p.agent_id,
        })).collect::<Vec<_>>(),
        "task_id": plan.task_id,
        "updated_at_ms": now_ms(),
        "worker_agent_id": plan.worker_agent_id,
        "reviewer_agent_id": plan.reviewer_agent_id,
        "agent_id": plan.worker_agent_id,
        "verdict": plan.verdict,
        "reason": plan.reason,
        "cross_vendor":plan.cross_vendor,
        "reviewer_same_vendor_fallback":plan.reviewer_same_vendor_fallback,
        "needs_reassessment":plan.needs_reassessment,
    })
}

fn read_plans(context: &GlobalContext) -> Result<Vec<PersistedPlan>, WeftonError> {
    let mut by_id = std::collections::BTreeMap::new();
    for value in journal::read_plans(&context.data_dir)?.rows {
        let slices: Vec<String> = value["slices"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| r.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        // Plans written before per-part state existed carry only the
        // slice list: rebuild runnable parts from it.
        let parts: Vec<PlanPart> = match value["parts"].as_array() {
            Some(rows) => rows
                .iter()
                .map(|row| PlanPart {
                    id: row["id"].as_str().unwrap_or("").into(),
                    title: row["title"].as_str().unwrap_or("").into(),
                    files: row["files"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|r| r.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    depends_on: row["depends_on"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|r| r.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    state: row["state"].as_str().unwrap_or("runnable").into(),
                    task_id: row["task_id"].as_str().map(str::to_owned),
                    agent_id: row["agent_id"].as_str().map(str::to_owned),
                })
                .collect(),
            None => slices
                .iter()
                .map(|id| PlanPart {
                    id: id.clone(),
                    title: String::new(),
                    files: Vec::new(),
                    depends_on: Vec::new(),
                    state: "runnable".into(),
                    task_id: None,
                    agent_id: None,
                })
                .collect(),
        };
        let worker_agent_id = value["worker_agent_id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| value["agent_id"].as_str().map(str::to_owned));
        let plan = PersistedPlan {
            plan_id: value["plan_id"].as_str().unwrap_or("").into(),
            project_id: value["project_id"].as_str().unwrap_or("").into(),
            goal: value["goal"].as_str().unwrap_or("").into(),
            brief_sha256: value["brief_sha256"].as_str().map(str::to_owned),
            brief_origin: value["brief_origin"].as_str().unwrap_or("legacy").into(),
            brief_task_id: value["brief_task_id"].as_str().map(str::to_owned),
            tier: value["tier"].as_str().unwrap_or("").into(),
            status: value["status"].as_str().unwrap_or("planned").into(),
            review_history: value["review_history"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            review_runs: match value.get("review_runs") {
                Some(runs) => serde_json::from_value(runs.clone())
                    .map_err(|error| io_failure(error.into()))?,
                None => Vec::new(),
            },
            reviewer_name: value["reviewer_name"].as_str().map(str::to_owned),
            launch_name: value["launch_name"].as_str().map(str::to_owned),
            worker_runtime: value["worker"]["runtime"].as_str().unwrap_or("").into(),
            worker_model: value["worker"]["model"].as_str().unwrap_or("").into(),
            worker_effort: value["worker"]["effort"].as_str().map(str::to_owned),
            reviewer_runtime: value["reviewer"]["runtime"].as_str().unwrap_or("").into(),
            reviewer_model: value["reviewer"]["model"].as_str().unwrap_or("").into(),
            reviewer_effort: value["reviewer"]["effort"].as_str().map(str::to_owned),
            slices,
            parts,
            dependency: value["dependency"].as_str().unwrap_or("").into(),
            conflicts: value["conflicts"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|r| r.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            worker_agent_id,
            reviewer_agent_id: value["reviewer_agent_id"].as_str().map(str::to_owned),
            task_id: value["task_id"].as_str().map(str::to_owned),
            verdict: value["verdict"].as_str().map(str::to_owned),
            cross_vendor: value["cross_vendor"].as_bool(),
            reviewer_same_vendor_fallback: value["reviewer_same_vendor_fallback"].as_bool(),
            needs_reassessment: value["needs_reassessment"].as_bool(),
            worker_reason: value["worker"]["reason"]
                .as_str()
                .or_else(|| value["reason"].as_str())
                .unwrap_or_default()
                .into(),
            reviewer_reason: value["reviewer"]["reason"]
                .as_str()
                .unwrap_or_default()
                .into(),
            reason: value["reason"].as_str().unwrap_or("").into(),
        };
        by_id.insert(plan.plan_id.clone(), plan);
    }
    Ok(by_id.into_values().collect())
}

fn save_plan(context: &GlobalContext, plan: &PersistedPlan) -> Result<(), WeftonError> {
    journal::append_plan(context, &plan_json(plan))
}

/// Render a held review leg for a person: why no other vendor
/// serves, wrapped with what the choice asks (the question and its two
/// commands, the seat command, or the hold with its reason).
fn held_reviewer_reason(
    project_id: &str,
    actor: &str,
    reason_en: &str,
    reason_zh: &str,
    ask: &ReviewHeldAsk,
    answer: StoredAnswer,
) -> String {
    let login = "wefton login <name>";
    match ask {
        ReviewHeldAsk::Held => wefton_feature_ports::launch_judge::same_vendor_held(
            reason_en, reason_zh, project_id, actor,
        ),
        ReviewHeldAsk::Question => {
            use wefton_feature_ports::launch_judge::{
                same_vendor_answer_command, same_vendor_question,
            };
            let question = same_vendor_question(reason_en, reason_zh, project_id, actor, login);
            let refuse = same_vendor_answer_command(project_id, actor, false);
            format!(
                "{question}. To require another vendor run `{refuse}` / 若必須由另一家廠商審查，執行 `{refuse}`"
            )
        }
        ReviewHeldAsk::Seat { runtime } => {
            let vendor = runtime.split('.').next().unwrap_or(runtime.as_str());
            let command =
                wefton_contracts::review_choice::reviewer_seat_command(project_id, actor, runtime);
            let mut reason = format!(
                "review of this plan waits: {vendor} has no reviewer seat ({reason_en}); it starts by itself when one exists. Make one: `{command}` / 此計畫的審查等待中：{vendor} 沒有審查席位（{reason_zh}）；有席位後會自動開始。建立席位：`{command}`"
            );
            if answer == StoredAnswer::Unanswered {
                let hint =
                    wefton_feature_ports::launch_judge::same_vendor_answer_hint(project_id, actor);
                reason.push_str(&format!(". {hint}"));
            }
            reason
        }
    }
}

fn find_plan(context: &GlobalContext, plan_id: &str) -> Result<PersistedPlan, WeftonError> {
    read_plans(context)?
        .into_iter()
        .find(|plan| plan.plan_id == plan_id)
        .ok_or_else(|| {
            failure(
                ErrorCode::IntegrityFailure,
                &format!(
                    "no persisted dispatch plan {plan_id}; run dispatch plan first / 找不到已保存的派工計畫 {plan_id}；請先執行 dispatch plan"
                ),
                "dispatch_plan_not_found",
            )
        })
}

fn json_text(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn show(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse(argv.get(1..).unwrap_or_default(), &["plan"], &["json"])?;
    let plan_id = flags
        .value("plan")
        .ok_or_else(|| usage(USAGE_SHOW))?
        .to_string();
    let _lock = journal::lock(context)?;
    let stored = find_plan(context, &plan_id)?;
    let plan = refresh_completion(context, &stored)?;
    if flags.has("json") {
        writeln!(out, "{}", plan_json(&plan)).map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "dispatch plan {}: status {} tier {} worker {} {} effort={} reviewer {} {} effort={} agent {} task {} verdict {} / 派工計畫 {}：狀態 {} 層級 {} 工人 {} {} effort={} 審查員 {} {} effort={} 代理 {} 任務 {} 結果 {}",
            plan.plan_id,
            plan.status,
            plan.tier,
            plan.worker_runtime,
            plan.worker_model,
            plan.worker_effort.as_deref().unwrap_or("unset"),
            plan.reviewer_runtime,
            plan.reviewer_model,
            plan.reviewer_effort.as_deref().unwrap_or("unset"),
            plan.worker_agent_id.as_deref().unwrap_or("-"),
            plan.task_id.as_deref().unwrap_or("-"),
            plan.verdict.as_deref().unwrap_or("-"),
            plan.plan_id,
            plan.status,
            plan.tier,
            plan.worker_runtime,
            plan.worker_model,
            plan.worker_effort.as_deref().unwrap_or("unset"),
            plan.reviewer_runtime,
            plan.reviewer_model,
            plan.reviewer_effort.as_deref().unwrap_or("unset"),
            plan.worker_agent_id.as_deref().unwrap_or("-"),
            plan.task_id.as_deref().unwrap_or("-"),
            plan.verdict.as_deref().unwrap_or("-"),
        )
        .map_err(io_failure)?;
        writeln!(
            out,
            "worker / 工人 — {}\nreviewer / 審查員 — {}",
            plan.worker_reason, plan.reviewer_reason
        )
        .map_err(io_failure)?;
        if plan.reviewer_same_vendor_fallback == Some(true) {
            writeln!(
                out,
                "warning: the reviewer is the worker's own vendor; no other vendor could serve (see reviewer reason) / 警告：審查員與工人同廠商；其他廠商皆無法擔任（見審查員理由）"
            )
            .map_err(io_failure)?;
        }
        for part in &plan.parts {
            writeln!(
                out,
                "part {}: {} task {} agent {} / 部分 {}：{} 任務 {} 代理 {}",
                part.id,
                part.state,
                part.task_id.as_deref().unwrap_or("-"),
                part.agent_id.as_deref().unwrap_or("-"),
                part.id,
                part.state,
                part.task_id.as_deref().unwrap_or("-"),
                part.agent_id.as_deref().unwrap_or("-"),
            )
            .map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

#[path = "dispatch_command/catalog.rs"]
pub(crate) mod catalog;
#[cfg(test)]
use catalog::canon_runtime;
#[cfg(test)]
use catalog::hold_blocks;
use catalog::live_catalog;
use catalog::prove_launch_choice;
use catalog::revalidate_route;
#[path = "dispatch_command/planning.rs"]
mod planning;
use planning::plan;
#[path = "dispatch_command/launch.rs"]
mod launch;
use launch::launch;
#[path = "dispatch_command/reviews.rs"]
mod reviews;
use reviews::refresh_completion;
use reviews::task_review;
pub(crate) use reviews::{retry_dispatch_review, settle_dispatch_reviews};
#[path = "dispatch_command/telemetry.rs"]
mod telemetry;
use telemetry::check;
use telemetry::record;
use telemetry::telemetry;
#[path = "dispatch_command/journal.rs"]
mod journal;
#[path = "dispatch_command/retention.rs"]
pub(crate) mod retention;
#[cfg(test)]
#[path = "dispatch_command/tests.rs"]
mod tests;
#[cfg(test)]
std::thread_local! {
    static INTERRUPT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[path = "dispatch_command/workers.rs"]
mod workers;

fn spawn_id(row: &JsonValue) -> Result<String, WeftonError> {
    ["agent_id", "agentId", "id", "agent"]
        .iter()
        .find_map(|key| json_text(row, key))
        .ok_or_else(|| {
            failure(
                ErrorCode::IntegrityFailure,
                "spawn returned no agent id / 建立代理後沒有回傳編號",
                "dispatch_spawn_no_agent",
            )
        })
}

fn audit_dispatch(
    set: &wefton_cli::compose::ServiceSet,
    actor: &str,
    action: &str,
    project: &str,
    plan: &str,
    details: &[(&str, &str)],
) -> Result<(), WeftonError> {
    let fields = |pairs: &[(&str, &str)]| {
        JsonValue::Object(
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), JsonValue::String(value.to_string())))
                .collect(),
        )
    };
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &fields(&[("projectId", project), ("planId", plan)]),
        &JsonValue::Null,
        &fields(details),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    inputs_of(set)?
        .0
        .state
        .audit()
        .append(&event, &mut |_| {})?;
    Ok(())
}

fn hash_mismatch() -> WeftonError {
    failure(
        ErrorCode::IntegrityFailure,
        "the brief changed after it was written, nothing was started / 簡報在寫入後被變更，未啟動任何工作",
        "brief_hash_mismatch",
    )
}

fn original_unprovable(id: &str) -> WeftonError {
    failure(
        ErrorCode::IntegrityFailure,
        &format!("no provable original brief for {id}, held / {id} 無法證明原始簡報，已擱置"),
        "brief_original_unprovable",
    )
}

fn task_brief(
    set: &wefton_cli::compose::ServiceSet,
    project: &str,
    id: &str,
) -> Result<String, WeftonError> {
    Ok(task_brief_and_tier(set, project, id)?.0)
}

fn task_brief_and_tier(
    set: &wefton_cli::compose::ServiceSet,
    project: &str,
    id: &str,
) -> Result<(String, Option<String>), WeftonError> {
    let row = inputs_of(set)?
        .0
        .state
        .project_store(project)?
        .get("tasks", id)?
        .filter(|row| row.fields.get("projectId") == Some(&JsonValue::String(project.into())))
        .ok_or_else(|| {
            let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                .arg(id)
                .flag("project", project);
            failure(
                ErrorCode::NotFound,
                &format!(
                    "Task {id} not found in project {project}; check `{show}` / 在專案 {project} 中找不到任務 {id}；請檢查：`{show}`"
                ),
                "dispatch_task_not_found",
            )
        })?;
    let (Some(text), Some(JsonValue::String(hash))) = (
        wefton_contracts::dispatch_directives::task_brief(&row.fields),
        row.fields.get("briefSha256"),
    ) else {
        return Err(original_unprovable(id));
    };
    if &wefton_foundation::sha256_hex(text.as_bytes()) != hash {
        return Err(hash_mismatch());
    }
    let tier = match row.fields.get("tier") {
        Some(JsonValue::String(tier)) => Some(tier.clone()),
        _ => None,
    };
    Ok((text.to_owned(), tier))
}
